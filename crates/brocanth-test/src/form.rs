//! A form on a page, filled in and sent the way a browser sends it.
//!
//! # Why
//!
//! A test that posts a form by hand types three things the page already
//! knows: the action URL, the CSRF token, and the hidden fields. Each one
//! is a way for the test to pass while the page is broken: the form posts
//! to a path the test spelled right and the template spelled wrong, or the
//! page forgot the token and the test added it. [`Form`] reads all three
//! from the page, so a test of a form is a test of the form.
//!
//! ```ignore
//! let page = client.get("/account/signup");
//! let landed = client.send(
//!     page.form("Create the account")
//!         .fill("email", "ada@example.com")
//!         .fill("password", "correct horse battery")
//!         .submit()
//!         .following(),
//! );
//! landed.assert_ok();
//! ```
//!
//! # Decisions
//!
//! * **The form builds a [`TestRequest`], and the client sends it.** No new
//!   way to send: redirects ([`TestRequest::following`], 303 to a `GET`,
//!   307 and 308 keep the verb and the body), headers and the async path
//!   are the ones every other request has. A generated project that drives
//!   its application through `brocanth_server` reads the request back out
//!   ([`TestRequest::headers`], [`TestRequest::body_bytes`]).
//! * **One name finds a form**: its `id`, its `name`, its `action` (as
//!   written or resolved), or the text of one of its submit buttons, in
//!   that order. Two forms that match at the same step are an error that
//!   lists both, not a silent pick of the first.
//! * **The form keeps the page's cookies.** [`TestClient`] keeps no cookie
//!   jar between requests. A form from [`TestResponse::form`] carries the
//!   cookies that response's request sent and set, and its request sends
//!   them back, as the browser that drew the page would. That is what
//!   makes a CSRF double-submit check pass with the token read from the
//!   page.
//! * **Only what a person can do.** [`Form::fill`] refuses a hidden,
//!   read-only or disabled field, a checkbox or a list: a person cannot
//!   type into them. [`Form::set_hidden`] is the one way to change a
//!   hidden value, and it is named for what it is (a forged token, a
//!   tampered id).
//! * **`submit` presses the default button.** A browser's implicit
//!   submission (Enter in a field) clicks the first submit button, and that
//!   button's `name=value` is sent. [`Form::submit_with`] presses another.
//! * **Panics, with a `help:` line.** As every assertion in this crate: an
//!   unknown field, a disabled one and a missing form are mistakes in the
//!   test or in the page, and the message lists what is there.
//!   [`Form::try_from_page`] answers a missing form without a panic.
//!
//! # What this does not do
//!
//! It runs no script and no constraint validation (`required`, `pattern`,
//! `minlength`): the server must refuse a bad value anyway, and a test
//! that sends one is how that is tested. A field outside the form that
//! names it with `form="id"` is not read, and neither is a `<fieldset
//! disabled>`: disable the field itself, or extend this. The `text/plain`
//! encoding is sent as the specification writes it, and nothing reads it.

use std::fmt;

use brocanth::routing::Verb;

use crate::html::{decode, listing, scan, Element, Html};
use crate::request::{resolve, urlencode, CookieJar, TestRequest};

/// The form field the method override reads, by default.
const METHOD_FIELD: &str = "_method";

/// A form a page drew, ready to fill in.
#[derive(Debug, Clone)]
pub struct Form {
    /// The page the form came from: the base of a relative action.
    page: String,
    /// `action`, resolved against the page.
    action: String,
    method: Verb,
    enctype: Enctype,
    controls: Vec<Control>,
    buttons: Vec<Button>,
    cookies: CookieJar,
}

/// Why a form could not be found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormError {
    message: String,
}

impl fmt::Display for FormError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for FormError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Enctype {
    Urlencoded,
    Multipart,
    Plain,
}

impl Enctype {
    /// The `enctype` attribute as a browser reads it: an unknown value is
    /// the default.
    fn parse(raw: Option<&str>) -> Self {
        match raw.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
            Some("multipart/form-data") => Enctype::Multipart,
            Some("text/plain") => Enctype::Plain,
            _ => Enctype::Urlencoded,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Enctype::Urlencoded => "application/x-www-form-urlencoded",
            Enctype::Multipart => "multipart/form-data",
            Enctype::Plain => "text/plain",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Every input a person types into, and a textarea.
    Text,
    Hidden,
    Checkbox,
    Radio,
    Select,
    File,
}

impl Kind {
    fn label(self) -> &'static str {
        match self {
            Kind::Text => "text",
            Kind::Hidden => "hidden",
            Kind::Checkbox => "checkbox",
            Kind::Radio => "radio",
            Kind::Select => "select",
            Kind::File => "file",
        }
    }
}

/// One named field.
#[derive(Debug, Clone)]
struct Control {
    name: String,
    kind: Kind,
    disabled: bool,
    readonly: bool,
    /// What a text field holds, or what a checkbox or a radio sends.
    value: String,
    checked: bool,
    multiple: bool,
    options: Vec<Choice>,
    file: Option<Upload>,
}

/// One `<option>`.
#[derive(Debug, Clone)]
struct Choice {
    value: String,
    label: String,
    selected: bool,
    disabled: bool,
}

/// A file [`Form::attach`] put in a file field.
#[derive(Debug, Clone)]
struct Upload {
    filename: String,
    bytes: Vec<u8>,
    mime: String,
}

/// A submit button: `<button>`, `<input type="submit">` or `type="image"`.
#[derive(Debug, Clone)]
struct Button {
    name: Option<String>,
    value: String,
    label: String,
    disabled: bool,
    image: bool,
    formaction: Option<String>,
    formmethod: Option<String>,
    formenctype: Option<String>,
}

/// One part of what a form sends.
enum Part<'a> {
    Text(String, String),
    File(String, Option<&'a Upload>),
}

impl Form {
    /// The form on `page` that `which` names. `page` is the path the page
    /// was served at: an empty or relative `action` resolves against it.
    ///
    /// `which` is the form's `id`, its `name`, its `action`, or the text of
    /// one of its submit buttons, tried in that order.
    ///
    /// # Panics
    ///
    /// When no form matches, or two do, listing the forms on the page.
    #[must_use]
    pub fn from_page(html: &Html, page: &str, which: &str) -> Self {
        Self::try_from_page(html, page, which).unwrap_or_else(|e| panic!("{e}"))
    }

    /// [`Form::from_page`], for a test that expects no such form.
    ///
    /// # Errors
    ///
    /// When no form matches `which`, or more than one does at the same
    /// step. The message lists the forms on the page and ends with a
    /// `help:` line.
    pub fn try_from_page(html: &Html, page: &str, which: &str) -> Result<Self, FormError> {
        let forms = html.forms();
        let parsed: Vec<Form> = forms.iter().map(|f| Form::parse(f, page)).collect();

        type Test<'a> = Box<dyn Fn(&Element, &Form) -> bool + 'a>;
        let steps: [(&str, Test<'_>); 4] = [
            (
                "id",
                Box::new(|e: &Element, _: &Form| e.attr("id") == Some(which)),
            ),
            (
                "name",
                Box::new(|e: &Element, _: &Form| e.attr("name") == Some(which)),
            ),
            (
                "action",
                Box::new(|e: &Element, f: &Form| {
                    e.attr("action") == Some(which) || f.action == which
                }),
            ),
            (
                "button",
                Box::new(|_: &Element, f: &Form| f.buttons.iter().any(|b| b.label == which)),
            ),
        ];
        for (step, test) in &steps {
            let found: Vec<usize> = (0..forms.len())
                .filter(|&i| test(&forms[i], &parsed[i]))
                .collect();
            match found.as_slice() {
                [] => continue,
                [one] => return Ok(parsed[*one].clone()),
                many => {
                    return Err(FormError {
                        message: format!(
                            "{} forms on `{page}` match `{which}` by {step}.\n{}\n\
                             help: name the form by its `id` or its `action` instead",
                            many.len(),
                            listing(
                                "form",
                                many.iter()
                                    .map(|&i| summary(&forms[i], &parsed[i]))
                                    .collect()
                            ),
                        ),
                    })
                }
            }
        }
        Err(FormError {
            message: format!(
                "no form on `{page}` has the id, name, action or button `{which}`.\n{}\n\
                 help: name a form by its `id`, `name`, `action` or the text of its submit button",
                listing(
                    "form",
                    forms
                        .iter()
                        .zip(&parsed)
                        .map(|(e, f)| summary(e, f))
                        .collect()
                ),
            ),
        })
    }

    /// The form as the page wrote it.
    fn parse(form: &Element, page: &str) -> Self {
        let raw = form.attr("action").unwrap_or_default();
        let action = resolve_action(page, raw);
        let method = verb_of(form.attr("method"));
        let enctype = Enctype::parse(form.attr("enctype"));
        let mut controls = Vec::new();
        let mut buttons = Vec::new();
        let inner = form.inner_html().unwrap_or_default();
        let wanted = |tag: &str| {
            ["input", "select", "textarea", "button"]
                .iter()
                .any(|kind| tag.eq_ignore_ascii_case(kind))
        };
        for element in scan(inner, &wanted) {
            match element.name() {
                "button" => {
                    let kind = element
                        .attr("type")
                        .unwrap_or("submit")
                        .to_ascii_lowercase();
                    if kind == "submit" {
                        buttons.push(Button::of(&element, element.text()));
                    }
                }
                "input" => {
                    let kind = element.attr("type").unwrap_or("text").to_ascii_lowercase();
                    match kind.as_str() {
                        "submit" => {
                            let label = element.attr("value").unwrap_or("Submit").to_string();
                            buttons.push(Button::of(&element, label));
                        }
                        "image" => {
                            let label = element
                                .attr("alt")
                                .or(element.attr("value"))
                                .unwrap_or("Submit")
                                .to_string();
                            let mut button = Button::of(&element, label);
                            button.image = true;
                            buttons.push(button);
                        }
                        "reset" | "button" => {}
                        _ => {
                            if let Some(control) = Control::input(&element, &kind) {
                                controls.push(control);
                            }
                        }
                    }
                }
                "select" => {
                    if let Some(control) = Control::select(&element) {
                        controls.push(control);
                    }
                }
                "textarea" => {
                    if let Some(name) = element.attr("name") {
                        let mut value = decode(element.inner_html().unwrap_or_default());
                        // The HTML parser drops one newline right after
                        // `<textarea>`, so a template may put the value on
                        // its own line.
                        if let Some(rest) = value.strip_prefix("\r\n").or(value.strip_prefix('\n'))
                        {
                            value = rest.to_string();
                        }
                        controls.push(Control {
                            value,
                            ..Control::new(name, Kind::Text, &element)
                        });
                    }
                }
                _ => {}
            }
        }
        Form {
            page: page.to_string(),
            action,
            method,
            enctype,
            controls,
            buttons,
            cookies: CookieJar::default(),
        }
    }

    /// The same form, sending these cookies back.
    pub(crate) fn with_cookies(mut self, jar: CookieJar) -> Self {
        self.cookies = jar;
        self
    }

    // -----------------------------------------------------------------
    // Reading
    // -----------------------------------------------------------------

    /// Where the form posts: `action`, resolved against the page, as a path
    /// and a query.
    #[must_use]
    pub fn action(&self) -> &str {
        &self.action
    }

    /// The verb the browser sends: `GET` or `POST`, never another.
    #[must_use]
    pub fn method(&self) -> Verb {
        self.method
    }

    /// The verb a `_method` field asks the server to read the `POST` as,
    /// such as `"delete"`. `None` when the form has no such field.
    ///
    /// The field is sent like any hidden field; the application's method
    /// override turns the request into that verb.
    #[must_use]
    pub fn method_override(&self) -> Option<&str> {
        self.controls
            .iter()
            .find(|c| c.name == METHOD_FIELD && !c.disabled)
            .map(|c| c.value.as_str())
    }

    /// The content type the form is sent with.
    #[must_use]
    pub fn enctype(&self) -> &'static str {
        self.enctype.as_str()
    }

    /// What the form would send now, without a button: each `name=value`
    /// in page order. A file field sends its file name.
    ///
    /// The defaults a page drew are here before anything is filled in:
    /// hidden values, checked boxes, the selected option.
    #[must_use]
    pub fn values(&self) -> Vec<(String, String)> {
        self.parts()
            .into_iter()
            .map(|part| match part {
                Part::Text(name, value) => (name, value),
                Part::File(name, file) => {
                    (name, file.map(|f| f.filename.clone()).unwrap_or_default())
                }
            })
            .collect()
    }

    /// The first value the form would send for `name`.
    #[must_use]
    pub fn value(&self, name: &str) -> Option<String> {
        self.values()
            .into_iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value)
    }

    // -----------------------------------------------------------------
    // Filling in
    // -----------------------------------------------------------------

    /// Types `value` into the text field or textarea called `name`,
    /// replacing what it held.
    ///
    /// # Panics
    ///
    /// When no field has that name, or the field is not one a person types
    /// into: hidden, read-only, disabled, a checkbox, a radio, a list or a
    /// file. The message says what to call instead.
    #[must_use]
    pub fn fill(mut self, name: &str, value: &str) -> Self {
        let control = self.control_mut(name, "fill");
        match control.kind {
            Kind::Text => {}
            Kind::Hidden => panic!(
                "`{name}` is a hidden field, and a person cannot type into it.\n\
                 help: to send another value on purpose (a forged token, a tampered id), \
                 call `set_hidden(\"{name}\", ..)`"
            ),
            other => panic!(
                "`{name}` is a {} field, and `fill` types into text.\n\
                 help: {}",
                other.label(),
                how(other)
            ),
        }
        if control.readonly {
            panic!(
                "`{name}` is read-only, and a person cannot type into it.\n\
                 help: assert on `value(\"{name}\")` instead; the page decides what it holds"
            );
        }
        control.value = value.to_string();
        self
    }

    /// Changes what a hidden field sends. Not something a person can do:
    /// it is how a test sends a forged or tampered value.
    ///
    /// # Panics
    ///
    /// When no hidden field has that name.
    #[must_use]
    pub fn set_hidden(mut self, name: &str, value: &str) -> Self {
        let control = self.control_mut(name, "set_hidden");
        assert!(
            control.kind == Kind::Hidden,
            "`{name}` is a {} field, not a hidden one.\nhelp: {}",
            control.kind.label(),
            how(control.kind)
        );
        control.value = value.to_string();
        self
    }

    /// Ticks the checkbox called `name`.
    ///
    /// # Panics
    ///
    /// When there is no such checkbox, when it is disabled, or when several
    /// checkboxes share the name: pick one with [`Form::select`].
    #[must_use]
    pub fn check(self, name: &str) -> Self {
        self.tick(name, true)
    }

    /// Clears the checkbox called `name`. A cleared checkbox sends nothing.
    ///
    /// # Panics
    ///
    /// As [`Form::check`].
    #[must_use]
    pub fn uncheck(self, name: &str) -> Self {
        self.tick(name, false)
    }

    fn tick(mut self, name: &str, on: bool) -> Self {
        let verb = if on { "check" } else { "uncheck" };
        let boxes: Vec<usize> = self.indices(name);
        let index = self.one_control(name, verb, &boxes);
        let control = &mut self.controls[index];
        if control.kind != Kind::Checkbox {
            panic!(
                "`{name}` is a {} field, and `{verb}` is for a checkbox.\nhelp: {}",
                control.kind.label(),
                how(control.kind)
            );
        }
        if boxes.len() > 1 {
            let values: Vec<String> = boxes
                .iter()
                .map(|&i| self.controls[i].value.clone())
                .collect();
            panic!(
                "{} checkboxes are called `{name}`, so `{verb}` cannot tell which.\n{}\n\
                 help: call `select(\"{name}\", value)` or `unselect(\"{name}\", value)`",
                boxes.len(),
                listing("value", values)
            );
        }
        control.checked = on;
        self
    }

    /// Picks `value` in the choice called `name`: an option of a
    /// `<select>` (by its value or its text), a radio button of a group
    /// (by its value), or one checkbox of several that share the name.
    ///
    /// A single `<select>` and a radio group hold one choice, so the
    /// previous one is cleared. A `<select multiple>` and checkboxes add to
    /// what is chosen.
    ///
    /// # Panics
    ///
    /// When there is no such field, it is disabled, or no choice has that
    /// value, listing the choices that are there.
    #[must_use]
    pub fn select(self, name: &str, value: &str) -> Self {
        self.choose(name, value, true)
    }

    /// Clears `value` in a `<select multiple>` or in a group of checkboxes.
    ///
    /// # Panics
    ///
    /// As [`Form::select`].
    #[must_use]
    pub fn unselect(self, name: &str, value: &str) -> Self {
        self.choose(name, value, false)
    }

    fn choose(mut self, name: &str, value: &str, on: bool) -> Self {
        let verb = if on { "select" } else { "unselect" };
        let all = self.indices(name);
        let first = self.one_control(name, verb, &all);
        match self.controls[first].kind {
            Kind::Select => {
                let control = &mut self.controls[first];
                let Some(at) = control
                    .options
                    .iter()
                    .position(|o| o.value == value)
                    .or_else(|| control.options.iter().position(|o| o.label == value))
                else {
                    panic!(
                        "`{name}` has no option `{value}`.\n{}\n\
                         help: name an option by its `value` or by its text",
                        listing(
                            "option",
                            control
                                .options
                                .iter()
                                .map(|o| format!("{}  ({})", o.value, o.label))
                                .collect()
                        )
                    );
                };
                assert!(
                    !control.options[at].disabled,
                    "the option `{value}` of `{name}` is disabled, and a person cannot pick it.\n\
                     help: pick an option that is not disabled, or fix the page"
                );
                if !control.multiple {
                    assert!(
                        on,
                        "`{name}` is a single list, and one option is always chosen.\n\
                         help: `select` another option instead"
                    );
                    for option in &mut control.options {
                        option.selected = false;
                    }
                }
                control.options[at].selected = on;
            }
            kind @ (Kind::Radio | Kind::Checkbox) => {
                let Some(&at) = all.iter().find(|&&i| self.controls[i].value == value) else {
                    panic!(
                        "no {} called `{name}` has the value `{value}`.\n{}\n\
                         help: name one of the values above",
                        kind.label(),
                        listing(
                            "value",
                            all.iter()
                                .map(|&i| self.controls[i].value.clone())
                                .collect()
                        )
                    );
                };
                assert!(
                    !self.controls[at].disabled,
                    "the {} `{name}` = `{value}` is disabled, and a person cannot pick it.\n\
                     help: pick one that is not disabled, or fix the page",
                    kind.label()
                );
                if kind == Kind::Radio {
                    assert!(
                        on,
                        "`{name}` is a radio group, and a person cannot clear a radio.\n\
                         help: `select` another value instead"
                    );
                    for &i in &all {
                        if self.controls[i].kind == Kind::Radio {
                            self.controls[i].checked = false;
                        }
                    }
                }
                self.controls[at].checked = on;
            }
            other => panic!(
                "`{name}` is a {} field, and `{verb}` is for a list, a radio group or checkboxes.\n\
                 help: {}",
                other.label(),
                how(other)
            ),
        }
        self
    }

    /// Puts a file in the file field called `name`.
    ///
    /// # Panics
    ///
    /// When there is no such file field, or it is disabled.
    #[must_use]
    pub fn attach(
        mut self,
        name: &str,
        filename: &str,
        bytes: impl Into<Vec<u8>>,
        mime: &str,
    ) -> Self {
        let control = self.control_mut(name, "attach");
        assert!(
            control.kind == Kind::File,
            "`{name}` is a {} field, and `attach` is for `<input type=\"file\">`.\nhelp: {}",
            control.kind.label(),
            how(control.kind)
        );
        control.file = Some(Upload {
            filename: filename.to_string(),
            bytes: bytes.into(),
            mime: mime.to_string(),
        });
        self
    }

    // -----------------------------------------------------------------
    // Sending
    // -----------------------------------------------------------------

    /// The request a browser sends when a person presses Enter: the form's
    /// default button (its first submit button) is pressed, and its
    /// `name=value` is sent with the fields.
    ///
    /// Send it with [`TestClient::send`](crate::TestClient::send); add
    /// [`TestRequest::following`] to land where it redirects.
    ///
    /// # Panics
    ///
    /// When the default button is disabled: a browser then sends nothing.
    #[must_use]
    pub fn submit(&self) -> TestRequest {
        match self.buttons.first() {
            None => self.request(None),
            Some(button) => {
                assert!(
                    !button.disabled,
                    "the default button `{}` of the form posting to `{}` is disabled, \
                     so Enter sends nothing.\n\
                     help: press another button with `submit_with`, or fix the page",
                    button.label, self.action
                );
                self.request(Some(button))
            }
        }
    }

    /// The request a browser sends when a person presses this button: its
    /// text, its `value` or its `name`. The button's `name=value` is sent,
    /// and its `formaction`, `formmethod` and `formenctype` apply.
    ///
    /// # Panics
    ///
    /// When the form has no such button, or it is disabled, listing the
    /// buttons it has.
    #[must_use]
    pub fn submit_with(&self, button: &str) -> TestRequest {
        let Some(found) = self
            .buttons
            .iter()
            .find(|b| b.label == button)
            .or_else(|| self.buttons.iter().find(|b| b.value == button))
            .or_else(|| {
                self.buttons
                    .iter()
                    .find(|b| b.name.as_deref() == Some(button))
            })
        else {
            panic!(
                "the form posting to `{}` has no button `{button}`.\n{}\n\
                 help: name a submit button by its text, its `value` or its `name`",
                self.action,
                listing(
                    "button",
                    self.buttons
                        .iter()
                        .map(|b| match &b.name {
                            Some(name) =>
                                format!("{}  (name=\"{name}\" value=\"{}\")", b.label, b.value),
                            None => b.label.clone(),
                        })
                        .collect()
                )
            );
        };
        assert!(
            !found.disabled,
            "the button `{button}` is disabled, and a person cannot press it.\n\
             help: press another button, or fix the page"
        );
        self.request(Some(found))
    }

    /// The request, with `submitter` pressed.
    fn request(&self, submitter: Option<&Button>) -> TestRequest {
        let action = match submitter.and_then(|b| b.formaction.as_deref()) {
            Some(raw) => resolve_action(&self.page, raw),
            None => self.action.clone(),
        };
        let method = submitter
            .and_then(|b| b.formmethod.as_deref())
            .map_or(self.method, |m| verb_of(Some(m)));
        let enctype = submitter
            .and_then(|b| b.formenctype.as_deref())
            .map_or(self.enctype, |e| Enctype::parse(Some(e)));

        let mut parts = self.parts();
        if let Some(button) = submitter {
            if let Some(name) = &button.name {
                if button.image {
                    // A click on an image button sends where it was
                    // clicked. The test clicks the corner.
                    parts.push(Part::Text(format!("{name}.x"), "0".to_string()));
                    parts.push(Part::Text(format!("{name}.y"), "0".to_string()));
                } else {
                    parts.push(Part::Text(name.clone(), button.value.clone()));
                }
            }
        }

        let request = if method == Verb::Get {
            // A GET form replaces the action's query with the fields.
            let path = action.split('?').next().unwrap_or_default();
            let pairs = text_pairs(&parts);
            let query = urlencode(
                &pairs
                    .iter()
                    .map(|(k, v)| (k.as_str(), v.as_str()))
                    .collect::<Vec<_>>(),
            );
            TestRequest::get(if query.is_empty() {
                path.to_string()
            } else {
                format!("{path}?{query}")
            })
        } else {
            let (content_type, body) = encode(enctype, &parts);
            TestRequest::post(action).body(&content_type, body)
        };
        request.with_cookies(&self.cookies)
    }

    /// The form data set: every field a browser sends, in page order.
    fn parts(&self) -> Vec<Part<'_>> {
        let mut out = Vec::new();
        for control in &self.controls {
            if control.disabled {
                continue;
            }
            let name = control.name.clone();
            match control.kind {
                Kind::Text | Kind::Hidden => out.push(Part::Text(name, control.value.clone())),
                Kind::Checkbox | Kind::Radio => {
                    if control.checked {
                        out.push(Part::Text(name, control.value.clone()));
                    }
                }
                Kind::Select => {
                    for option in control.options.iter().filter(|o| o.selected && !o.disabled) {
                        out.push(Part::Text(name.clone(), option.value.clone()));
                    }
                }
                Kind::File => out.push(Part::File(name, control.file.as_ref())),
            }
        }
        out
    }

    fn indices(&self, name: &str) -> Vec<usize> {
        (0..self.controls.len())
            .filter(|&i| self.controls[i].name == name)
            .collect()
    }

    /// The first field called `name`, checked to be one a person can use.
    fn one_control(&self, name: &str, verb: &str, found: &[usize]) -> usize {
        let Some(&first) = found.first() else {
            panic!("{}", self.unknown(name, verb));
        };
        if found.iter().all(|&i| self.controls[i].disabled) {
            panic!(
                "`{name}` is disabled: a person cannot use it, and the browser does not send it.\n\
                 help: assert that it is absent from `values()`, or enable it in the page"
            );
        }
        first
    }

    fn control_mut(&mut self, name: &str, verb: &str) -> &mut Control {
        let found = self.indices(name);
        let first = self.one_control(name, verb, &found);
        // The first one a person can reach: a disabled twin is skipped.
        let at = found
            .into_iter()
            .find(|&i| !self.controls[i].disabled)
            .unwrap_or(first);
        &mut self.controls[at]
    }

    fn unknown(&self, name: &str, verb: &str) -> String {
        let mut seen: Vec<String> = Vec::new();
        for control in &self.controls {
            let line = format!(
                "{} ({}{})",
                control.name,
                control.kind.label(),
                if control.disabled { ", disabled" } else { "" }
            );
            if !seen.contains(&line) {
                seen.push(line);
            }
        }
        format!(
            "the form posting to `{}` has no field `{name}` to {verb}.\n{}\n\
             help: use one of the names above; a field outside the `<form>` is not sent with it",
            self.action,
            listing("field", seen)
        )
    }
}

impl Control {
    fn new(name: &str, kind: Kind, element: &Element) -> Self {
        Control {
            name: name.to_string(),
            kind,
            disabled: element.has_attr("disabled"),
            readonly: element.has_attr("readonly"),
            value: String::new(),
            checked: false,
            multiple: false,
            options: Vec::new(),
            file: None,
        }
    }

    fn input(element: &Element, kind: &str) -> Option<Self> {
        let name = element.attr("name").filter(|n| !n.is_empty())?;
        let kind = match kind {
            "hidden" => Kind::Hidden,
            "checkbox" => Kind::Checkbox,
            "radio" => Kind::Radio,
            "file" => Kind::File,
            _ => Kind::Text,
        };
        let value = match kind {
            // A checkbox or a radio with no value sends `on`.
            Kind::Checkbox | Kind::Radio => element.attr("value").unwrap_or("on"),
            _ => element.attr("value").unwrap_or_default(),
        };
        Some(Control {
            value: value.to_string(),
            checked: element.has_attr("checked"),
            ..Control::new(name, kind, element)
        })
    }

    fn select(element: &Element) -> Option<Self> {
        let name = element.attr("name").filter(|n| !n.is_empty())?;
        let multiple = element.has_attr("multiple");
        let mut options: Vec<Choice> = element
            .html()
            .tags("option")
            .iter()
            .map(|option| {
                let label = option.text();
                Choice {
                    value: option
                        .attr("value")
                        .map_or_else(|| label.clone(), str::to_string),
                    label,
                    selected: option.has_attr("selected"),
                    disabled: option.has_attr("disabled"),
                }
            })
            .collect();
        if !multiple {
            // One choice: the last one marked, or else the first that is
            // not disabled, as a browser shows it.
            match options.iter().rposition(|o| o.selected) {
                Some(last) => {
                    for (i, option) in options.iter_mut().enumerate() {
                        option.selected = i == last;
                    }
                }
                None => {
                    if let Some(first) = options.iter_mut().find(|o| !o.disabled) {
                        first.selected = true;
                    }
                }
            }
        }
        Some(Control {
            multiple,
            options,
            ..Control::new(name, Kind::Select, element)
        })
    }
}

impl Button {
    fn of(element: &Element, label: String) -> Self {
        Button {
            name: element
                .attr("name")
                .filter(|n| !n.is_empty())
                .map(str::to_string),
            value: element.attr("value").unwrap_or_default().to_string(),
            label,
            disabled: element.has_attr("disabled"),
            image: false,
            formaction: element.attr("formaction").map(str::to_string),
            formmethod: element.attr("formmethod").map(str::to_string),
            formenctype: element.attr("formenctype").map(str::to_string),
        }
    }
}

/// What to call for a field of this kind.
fn how(kind: Kind) -> &'static str {
    match kind {
        Kind::Text => "call `fill(name, value)`",
        Kind::Hidden => "call `set_hidden(name, value)` to send a forged value",
        Kind::Checkbox => "call `check(name)` or `uncheck(name)`",
        Kind::Radio => "call `select(name, value)` to pick a radio button",
        Kind::Select => "call `select(name, option)`",
        Kind::File => "call `attach(name, filename, bytes, mime)`",
    }
}

/// `GET` or `POST`, as a browser reads `method`: anything else is a `GET`.
/// `dialog` closes a dialog and sends nothing, which a test has no use for.
fn verb_of(raw: Option<&str>) -> Verb {
    match raw.map(str::trim) {
        Some(m) if m.eq_ignore_ascii_case("post") => Verb::Post,
        _ => Verb::Get,
    }
}

/// `action`, resolved against the page. An empty action is the page.
///
/// # Panics
///
/// When the action is on another site: this client serves one application.
fn resolve_action(page: &str, raw: &str) -> String {
    let raw = raw.trim();
    resolve(page, raw, None).unwrap_or_else(|| {
        panic!(
            "the form on `{page}` posts to `{raw}`, on another site.\n\
             help: a test client serves one application; assert on the action with \
             `Html::assert_form_posts_to` instead"
        )
    })
}

/// One line per form, for a failure message.
fn summary(element: &Element, form: &Form) -> String {
    let mut line = format!("{} {}", form.method, form.action);
    if let Some(id) = element.attr("id") {
        line.push_str(&format!("  id=\"{id}\""));
    }
    if let Some(name) = element.attr("name") {
        line.push_str(&format!("  name=\"{name}\""));
    }
    if !form.buttons.is_empty() {
        let labels: Vec<String> = form
            .buttons
            .iter()
            .map(|b| format!("\"{}\"", b.label))
            .collect();
        line.push_str(&format!("  buttons: {}", labels.join(", ")));
    }
    line
}

/// The parts as text pairs: a file sends its name, as a browser does for an
/// encoding that has no room for its bytes.
fn text_pairs(parts: &[Part<'_>]) -> Vec<(String, String)> {
    parts
        .iter()
        .map(|part| match part {
            Part::Text(name, value) => (name.clone(), value.clone()),
            Part::File(name, file) => (
                name.clone(),
                file.map(|f| f.filename.clone()).unwrap_or_default(),
            ),
        })
        .collect()
}

/// The body and its content type.
fn encode(enctype: Enctype, parts: &[Part<'_>]) -> (String, Vec<u8>) {
    match enctype {
        Enctype::Urlencoded => {
            let pairs = text_pairs(parts);
            let borrowed: Vec<(&str, &str)> = pairs
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect();
            (
                enctype.as_str().to_string(),
                urlencode(&borrowed).into_bytes(),
            )
        }
        Enctype::Plain => {
            let mut body = String::new();
            for (name, value) in text_pairs(parts) {
                body.push_str(&format!("{name}={value}\r\n"));
            }
            (enctype.as_str().to_string(), body.into_bytes())
        }
        Enctype::Multipart => {
            let boundary = boundary(parts);
            let mut body = Vec::new();
            for part in parts {
                body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
                match part {
                    Part::Text(name, value) => {
                        body.extend_from_slice(
                            format!(
                                "Content-Disposition: form-data; name=\"{}\"\r\n\r\n",
                                escape(name)
                            )
                            .as_bytes(),
                        );
                        body.extend_from_slice(value.as_bytes());
                    }
                    Part::File(name, file) => {
                        // An empty file field still sends a part, with no
                        // file name and no bytes, as a browser does.
                        let (filename, mime, bytes) = match file {
                            Some(f) => (f.filename.as_str(), f.mime.as_str(), f.bytes.as_slice()),
                            None => ("", "application/octet-stream", &[][..]),
                        };
                        body.extend_from_slice(
                            format!(
                                "Content-Disposition: form-data; name=\"{}\"; filename=\"{}\"\r\n\
                                 Content-Type: {mime}\r\n\r\n",
                                escape(name),
                                escape(filename)
                            )
                            .as_bytes(),
                        );
                        body.extend_from_slice(bytes);
                    }
                }
                body.extend_from_slice(b"\r\n");
            }
            body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
            (format!("multipart/form-data; boundary={boundary}"), body)
        }
    }
}

/// A boundary that no part holds.
fn boundary(parts: &[Part<'_>]) -> String {
    let holds = |needle: &str| {
        parts.iter().any(|part| match part {
            Part::Text(name, value) => name.contains(needle) || value.contains(needle),
            Part::File(name, file) => {
                name.contains(needle)
                    || file.is_some_and(|f| {
                        f.filename.contains(needle)
                            || f.bytes
                                .windows(needle.len())
                                .any(|w| w == needle.as_bytes())
                    })
            }
        })
    };
    let mut n = 0u32;
    loop {
        let candidate = format!("brocanth-test-boundary-{n}");
        if !holds(&candidate) {
            return candidate;
        }
        n += 1;
    }
}

/// A name in a `Content-Disposition`, as the HTML specification escapes it.
fn escape(name: &str) -> String {
    name.replace('"', "%22")
        .replace('\r', "%0D")
        .replace('\n', "%0A")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form(markup: &str, which: &str) -> Form {
        Form::from_page(&Html::new(markup), "/page", which)
    }

    #[test]
    fn an_empty_action_posts_to_the_page_and_a_relative_one_resolves() {
        assert_eq!(
            form("<form id=a><button>Go</button></form>", "a").action(),
            "/page"
        );
        assert_eq!(
            Form::from_page(
                &Html::new(r#"<form id=a action="edit"></form>"#),
                "/posts/7/",
                "a"
            )
            .action(),
            "/posts/7/edit"
        );
    }

    #[test]
    fn a_form_with_no_method_is_a_get_and_its_fields_replace_the_query() {
        let request = form(
            r#"<form action="/search?old=1"><input name="q" value="a b"><button>Search</button></form>"#,
            "Search",
        )
        .submit();
        assert_eq!(request.verb(), Verb::Get);
        assert_eq!(request.target(), "/search?q=a+b");
    }

    #[test]
    fn a_textarea_drops_the_newline_after_its_tag() {
        let f = form(
            "<form id=a><textarea name=bio>\nline &amp; more</textarea></form>",
            "a",
        );
        assert_eq!(f.value("bio").as_deref(), Some("line & more"));
    }

    #[test]
    fn a_multipart_boundary_is_not_in_the_content() {
        let f = form(
            r#"<form id=a method=post enctype="multipart/form-data"><input type=file name=f></form>"#,
            "a",
        )
        .attach("f", "a.txt", b"--brocanth-test-boundary-0".to_vec(), "text/plain");
        let request = f.submit();
        let body = String::from_utf8_lossy(request.body_bytes()).into_owned();
        assert!(body.contains("--brocanth-test-boundary-1\r\n"), "{body}");
    }
}
