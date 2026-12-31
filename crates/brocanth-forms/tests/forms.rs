//! A struct drawn as a form: the widget table, the refused form that keeps
//! what was typed, the accessible links, the chrome and the round trip.

#![allow(missing_docs)]

use brocanth::routing::Verb;
use brocanth_forms::views::{AutoForm, ErrorSummary, Field, Form as FormTag};
use brocanth_forms::{read, read_locked, Form, FormView, Lock, View, Widget};
use brocanth_test::{Form as PageForm, Html};
use rsx::Template as _;
use zod::{Choice, Entry, Input};

#[derive(Choice, Clone, Copy, PartialEq, Debug)]
pub enum Plan {
    Free,
    #[label("Pro, billed monthly")]
    ProMonthly,
}

#[derive(Choice, Clone, Copy, PartialEq, Debug)]
pub enum Topic {
    News,
    Offers,
}

#[derive(Entry, Form, Clone, PartialEq, Debug)]
#[form(submit = "Create the account")]
pub struct Signup {
    #[text(min = 3, max = 16, slug)]
    #[label("Handle")]
    #[form(help = "Shown on your profile", autocomplete = "username")]
    pub handle: String,
    #[text(email)]
    #[label("Email")]
    pub email: String,
    #[int(min = 13, max = 130)]
    pub age: i64,
    #[real(min = 0.0, max = 10.0)]
    pub ratio: f64,
    #[text(digits, len = 5)]
    pub postcode: String,
    #[text(date)]
    pub born: Option<String>,
    #[form(widget = "textarea")]
    pub bio: Option<String>,
    pub plan: Plan,
    #[form(widget = "radios")]
    pub second: Option<Plan>,
    pub topics: Vec<Topic>,
    pub newsletter: bool,
    #[form(hidden)]
    pub source: Option<String>,
}

#[derive(Entry, Form, Clone, PartialEq, Debug)]
pub struct Login {
    pub email: String,
    #[text(min = 8)]
    #[form(secret, autocomplete = "current-password")]
    pub password: String,
}

#[derive(Entry, Form, Clone, PartialEq, Debug)]
#[entry(strict)]
pub struct Strict {
    pub title: String,
}

fn example() -> Signup {
    Signup {
        handle: "ada-lovelace".into(),
        email: "ada@example.com".into(),
        age: 36,
        ratio: 2.5,
        postcode: "75001".into(),
        born: Some("1815-12-10".into()),
        bio: Some("Line one\nLine \"two\" & <three>".into()),
        plan: Plan::ProMonthly,
        second: Some(Plan::Free),
        topics: vec![Topic::Offers],
        newsletter: true,
        source: Some("ad".into()),
    }
}

fn attr<'a>(attrs: &'a [(&'static str, String)], name: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, v)| v.as_str())
}

fn html(view: &View) -> String {
    AutoForm { form: view }.render_to_string().expect("renders")
}

const BAD: &str = "handle=A&email=ada%40example.com&age=12a&ratio=1&postcode=75001&plan=free";

#[test]
fn the_widget_table_row_by_row() {
    let form = Signup::blank();
    let rows: Vec<(&str, Widget, Option<&str>)> = vec![
        ("handle", Widget::Text, Some("text")),
        ("email", Widget::Email, Some("email")),
        ("age", Widget::Number, Some("text")),
        ("ratio", Widget::Decimal, Some("text")),
        ("postcode", Widget::Number, Some("text")),
        ("born", Widget::Date, Some("date")),
        ("bio", Widget::Textarea, None),
        ("plan", Widget::Select, None),
        ("second", Widget::Radios, None),
        ("topics", Widget::Checkboxes, None),
        ("newsletter", Widget::Checkbox, Some("checkbox")),
        ("source", Widget::Hidden, Some("hidden")),
    ];
    for (name, widget, kind) in rows {
        let field = form.field(name).expect(name);
        assert_eq!(field.widget, widget, "{name}");
        let attrs = field.attrs();
        if widget.control() != brocanth_forms::Control::Group {
            assert_eq!(attr(&attrs, "type"), kind, "{name}");
        }
    }
    let age = form.age().attrs();
    assert_eq!(attr(&age, "inputmode"), Some("numeric"));
    assert_eq!(attr(&age, "min"), None, "min is not valid on a text input");
    assert_eq!(attr(&form.ratio().attrs(), "inputmode"), Some("decimal"));
    assert_eq!(attr(&form.postcode().attrs(), "inputmode"), Some("numeric"));
    let handle = form.handle().attrs();
    assert_eq!(attr(&handle, "minlength"), Some("3"));
    assert_eq!(attr(&handle, "maxlength"), Some("16"));
    assert_eq!(attr(&handle, "required"), Some(""));
    assert_eq!(attr(&handle, "autocomplete"), Some("username"));
    assert_eq!(attr(&form.bio().attrs(), "required"), None, "an Option");
    assert_eq!(attr(&form.newsletter().attrs(), "required"), None, "a bool");
    assert_eq!(attr(&form.newsletter().attrs(), "value"), Some("on"));
    assert_eq!(attr(&form.source().attrs(), "required"), None, "hidden");
    assert_eq!(form.plan().choices.len(), 2);
    assert_eq!(form.plan().choices[1].label, "Pro, billed monthly");
    assert_eq!(
        form.topics().options()[1].attrs()[0],
        ("type", "checkbox".to_string())
    );
    assert_eq!(
        form.second().options()[0].attrs()[0],
        ("type", "radio".to_string())
    );
    assert_eq!(
        form.age().label,
        "Age",
        "a field with no label is humanized"
    );
    assert_eq!(form.view().submit, "Create the account");
}

#[test]
fn a_refused_form_keeps_12a_and_every_other_byte_typed() {
    let refused = read::<Signup>(Input::form(&format!("{BAD}&postcode=+013"))).unwrap_err();
    assert_eq!(refused.age().value(), "12a");
    assert!(refused.age().is_invalid());
    assert_eq!(refused.handle().value(), "A");
    assert_eq!(refused.email().value(), "ada@example.com");
    assert!(!refused.email().is_invalid());
    let markup = html(refused.view());
    assert!(markup.contains(r#"value="12a""#), "{markup}");
}

#[test]
fn attrs_link_the_label_the_help_and_the_error() {
    let refused = read::<Signup>(Input::form(BAD)).unwrap_err();
    let handle = refused.handle();
    let attrs = handle.attrs();
    assert_eq!(attr(&attrs, "id"), Some("f-handle"));
    assert_eq!(attr(&attrs, "aria-invalid"), Some("true"));
    assert_eq!(
        attr(&attrs, "aria-describedby"),
        Some("f-handle-help f-handle-error")
    );
    let markup = Field { field: handle }.render_to_string().unwrap();
    assert!(
        markup.contains(r#"<label for="f-handle">Handle</label>"#),
        "{markup}"
    );
    assert!(
        markup.contains(r#"<p id="f-handle-help" data-field-help>"#),
        "{markup}"
    );
    assert!(
        markup.contains(r#"<div id="f-handle-error" data-field-error>"#),
        "{markup}"
    );
    assert!(
        !markup.contains("role="),
        "only the summary has a role: {markup}"
    );
    assert!(!markup.contains("class="), "no class: {markup}");
}

#[test]
fn the_summary_links_each_field_and_carries_the_only_alert() {
    let refused = read::<Signup>(Input::form(BAD)).unwrap_err();
    let summary = refused.view().summary();
    assert!(summary
        .iter()
        .any(|i| i.href.as_deref() == Some("#f-handle") && i.text.starts_with("Handle: ")));
    assert!(summary.iter().any(|i| i.href.as_deref() == Some("#f-age")));
    let markup = html(refused.view());
    assert_eq!(markup.matches("role=\"alert\"").count(), 1, "{markup}");
    assert!(
        markup.contains(r#"<div data-error-summary role="alert" tabindex="-1""#),
        "{markup}"
    );
    let page = Html::new(markup.clone());
    for item in &summary {
        let href = item.href.as_deref().unwrap();
        assert!(page.has_link_to(href), "{href} in {markup}");
        let id = &href[1..];
        assert!(
            markup.contains(&format!(r#"id="{id}""#)),
            "{id} is a real id"
        );
    }
    let blank = html(Signup::blank().view());
    assert!(
        !blank.contains("data-error-summary"),
        "no summary on a blank form"
    );
}

#[test]
fn a_group_error_links_to_its_first_box() {
    let refused = read::<Signup>(Input::form(&format!("{BAD}&topics=spam"))).unwrap_err();
    assert!(refused.topics().is_invalid(), "topics.0 belongs to topics");
    assert!(refused
        .view()
        .summary()
        .iter()
        .any(|i| i.href.as_deref() == Some("#f-topics-0")));
}

#[test]
fn a_bool_and_a_checkbox_group_unticked_read_as_false_and_empty() {
    let mut value = example();
    value.newsletter = false;
    value.topics = vec![];
    brocanth_forms::testing::round_trip(&value);
}

#[test]
fn a_struct_with_every_widget_survives_a_round_trip_through_its_own_form() {
    brocanth_forms::testing::round_trip(&example());
}

#[test]
fn a_secret_is_never_drawn_again() {
    let edit = Login::edit(&Login {
        email: "ada@example.com".into(),
        password: "correct horse".into(),
    });
    assert_eq!(edit.password().value(), "");
    let refused = read::<Login>(Input::form("email=a&password=short")).unwrap_err();
    assert_eq!(refused.password().value(), "");
    let markup = html(refused.view());
    assert!(!markup.contains(r#"value="short""#), "{markup}");
    assert_eq!(attr(&refused.password().attrs(), "type"), Some("password"));
    assert_eq!(attr(&refused.password().attrs(), "value"), None);
}

#[test]
#[should_panic(expected = "round_trip cannot cover a secret")]
fn round_trip_says_it_cannot_cover_a_secret() {
    brocanth_forms::testing::round_trip(&Login {
        email: "ada@example.com".into(),
        password: "correct horse".into(),
    });
}

#[test]
fn an_unknown_key_is_dropped_and_never_reaches_the_value() {
    let body =
        "handle=ada&email=ada%40example.com&age=36&ratio=1&postcode=75001&plan=free&is_admin=1";
    let read = read::<Signup>(Input::form(body)).expect("an unknown key is ignored");
    assert_eq!(read.handle, "ada");
    // A strict form refuses it, in the summary, and still reads the chrome.
    let refused = brocanth_forms::read::<Strict>(Input::form(
        "title=x&is_admin=1&_csrf_token=abc&_method=patch&_form=add",
    ))
    .unwrap_err();
    assert_eq!(
        refused.view().errors,
        vec!["Is admin: Not a field of this form".to_string()]
    );
    assert_eq!(refused.title().value(), "x");
    let ok = brocanth_forms::read::<Strict>(Input::form("title=x&_csrf_token=abc&_method=patch"));
    assert_eq!(ok.unwrap().title, "x");
}

#[test]
fn a_select_with_a_forged_value_comes_back_with_nothing_chosen() {
    let refused = read::<Signup>(Input::form(&BAD.replace("plan=free", "plan=gold"))).unwrap_err();
    let options = refused.plan().options();
    assert!(options[0].chosen && options[0].value.is_empty());
    assert!(options[1..].iter().all(|o| !o.chosen));
}

#[test]
fn refused_after_takes_the_raw_input_and_sends_an_unknown_column_to_the_summary() {
    let body = "handle=ada&email=ada%40example.com&age=+013&ratio=1&postcode=75001&plan=free";
    let input = Input::form(body);
    let value = read::<Signup>(input.clone()).expect("the parse accepts it");
    assert_eq!(value.age, 13);
    let form = Signup::refused_after(
        &input,
        [("email", "is already taken"), ("account_id", "is gone")],
    );
    assert_eq!(
        form.age().value(),
        " 013",
        "FB5: what was typed, not the parse"
    );
    assert_eq!(form.email().errors, vec!["is already taken".to_string()]);
    assert_eq!(form.view().errors, vec!["Account id: is gone".to_string()]);
}

#[test]
fn the_form_tag_writes_novalidate_the_token_and_the_override() {
    let form: FormView<Signup> = Signup::edit(&example())
        .at("/accounts/1")
        .verb(Verb::Patch)
        .csrf("_csrf_token", "masked")
        .enhance(true);
    let markup = FormTag {
        form: form.view(),
        children: rsx::from_fn(|_| Ok(())),
    }
    .render_to_string()
    .unwrap();
    assert!(markup.starts_with(r#"<form method="post" action="/accounts/1" novalidate="" dp-post="/accounts/1" data-form="">"#), "{markup}");
    assert!(markup.contains(r#"<input type="hidden" name="_csrf_token" value="masked""#));
    assert!(markup.contains(r#"<input type="hidden" name="_method" value="patch""#));
    let page = PageForm::from_page(&Html::new(html(form.view())), "/", "/accounts/1");
    assert_eq!(page.method_override(), Some("patch"));
}

#[test]
fn the_error_title_hook_and_a_root_message() {
    let blank = Signup::blank();
    assert_eq!(blank.view().title("Sign up"), "Sign up");
    let refused = read::<Signup>(Input::form(BAD)).unwrap_err();
    assert_eq!(refused.view().title("Sign up"), "Error: Sign up");
    let summary = ErrorSummary {
        form: refused.view(),
    }
    .render_to_string()
    .unwrap();
    assert!(summary.contains("<h2 id=\"form-error-summary-title\">There is a problem</h2>"));
}

#[test]
fn the_admin_builds_the_same_view_with_its_own_names() {
    use brocanth_forms::FieldView;
    let mut title = FieldView::new("post-0-title", "Title", Widget::Text);
    title.values = vec!["Hello".into()];
    title.errors = vec!["is too long".into()];
    let view = View::new(vec![title], "Save");
    let markup = html(&view);
    assert!(
        markup.contains(r#"name="post-0-title" id="f-post-0-title" value="Hello""#),
        "{markup}"
    );
    assert_eq!(view.summary()[0].href.as_deref(), Some("#f-post-0-title"));
}

/// A request with a CSRF token, as a generated `Ctx` is.
struct Request;

impl brocanth_forms::Chrome for Request {
    fn form_csrf(&self) -> Option<(String, String)> {
        Some(("_csrf_token".into(), "masked".into()))
    }
}

#[test]
fn a_form_in_a_request_carries_its_token_and_a_refused_one_too() {
    let token = Some(("_csrf_token".to_string(), "masked".to_string()));
    let blank = Signup::blank_in(&Request);
    assert!(html(blank.view()).contains(r#"name="_csrf_token" value="masked""#));
    assert_eq!(Signup::edit_in(&Request, &example()).view().csrf, token);
    let refused = brocanth_forms::read_in::<Signup>(&Request, Input::form(BAD)).unwrap_err();
    assert!(html(refused.view()).contains(r#"name="_csrf_token" value="masked""#));
    let after = brocanth_forms::refused_after_in::<Signup>(
        &Request,
        &Input::form(BAD),
        [("handle", "is taken")],
    );
    assert_eq!(after.view().csrf, token);
    assert_eq!(
        Signup::blank_in(&()).view().csrf,
        None,
        "no request, no token"
    );
}

#[test]
fn messages_are_english_from_the_code_and_never_say_what_was_found() {
    let refused = read::<Signup>(Input::form(BAD)).unwrap_err();
    assert_eq!(
        refused.handle().errors,
        [
            "Enter at least 3 characters",
            "Enter a slug: lowercase, digits, inner hyphens"
        ]
    );
    assert_eq!(refused.age().errors, ["Enter a whole number"]);
    let old = read::<Signup>(Input::form(&BAD.replace("age=12a", "age=200"))).unwrap_err();
    assert_eq!(old.age().errors, ["Enter 130 or less"]);
    let missing = read::<Signup>(Input::form("handle=ada")).unwrap_err();
    assert_eq!(missing.email().errors, ["Enter a value"]);
    assert_eq!(missing.plan().errors, ["Choose an option"]);
    let email = read::<Signup>(Input::form(&BAD.replace("ada%40example.com", "ada"))).unwrap_err();
    assert_eq!(email.email().errors, ["Enter an email address"]);
    // A secret: no text, and no length either (FB33).
    let login = read::<Login>(Input::form("email=a%40b.co&password=hunter2")).unwrap_err();
    assert_eq!(login.password().value(), "", "never drawn again");
    assert_eq!(login.password().errors, ["Enter at least 8 characters"]);
    let markup = html(login.view());
    assert!(!markup.contains("hunter2"), "{markup}");
    assert!(!markup.contains("found"), "{markup}");
}

#[test]
fn the_summary_takes_the_focus_on_a_page_that_loads_whole() {
    let refused = read::<Signup>(Input::form(BAD)).unwrap_err();
    let summary = ErrorSummary {
        form: refused.view(),
    }
    .render_to_string()
    .unwrap();
    assert!(summary.contains("autofocus"), "{summary}");
    let blank = html(Signup::blank().view());
    assert!(
        !blank.contains("autofocus"),
        "a first visit never jumps: {blank}"
    );
}

// -- the lock (FB32); tests/model.rs has it over a table, under a policy --

/// The good body of `example()`, without the fields `skip` names.
fn good_body(skip: &[&str]) -> String {
    [
        ("handle", "ada-lovelace"),
        ("email", "ada%40example.com"),
        ("age", "36"),
        ("ratio", "2.5"),
        ("postcode", "75001"),
        ("plan", "pro_monthly"),
    ]
    .iter()
    .filter(|(name, _)| !skip.contains(name))
    .map(|(name, value)| format!("{name}={value}"))
    .collect::<Vec<_>>()
    .join("&")
}

#[test]
fn a_locked_field_is_an_output_with_no_name_and_reads_from_the_lock() {
    let current = example();
    let lock = Lock::from_fn(
        |column| !matches!(column, "handle" | "newsletter"),
        &current,
    );
    let form = Signup::edit(&current).lock(&lock);
    let page = Html::new(html(form.view()));
    assert!(
        page.field("handle").is_none(),
        "no control, so nothing posts"
    );
    assert!(page.field("newsletter").is_none());
    let outputs: Vec<String> = page.tags("output").iter().map(|o| o.text()).collect();
    assert_eq!(outputs, ["ada-lovelace", "Yes"]);
    assert_eq!(
        form.handle().attrs(),
        [
            ("id", "f-handle".to_string()),
            ("aria-describedby", "f-handle-help".to_string())
        ]
    );

    // The body has no handle and no box: the handle is not missing, and the
    // ticked box does not read as false.
    let read = read_locked::<Signup>(Input::form(&good_body(&["handle"])), &lock)
        .expect("the locked fields read from the lock");
    assert_eq!(read.handle, "ada-lovelace");
    assert!(read.newsletter, "a locked bool keeps its value");
}

#[test]
fn a_locked_name_in_the_body_is_a_refusal_that_keeps_the_input() {
    let current = example();
    let lock = Lock::from_fn(|column| column != "handle", &current);
    let body = format!("{}&handle=grace", good_body(&["handle", "age"]));
    let refused =
        read_locked::<Signup>(Input::form(&format!("{body}&age=12a")), &lock).expect_err("refused");
    assert_eq!(refused.handle().errors, ["Can no longer be changed"]);
    assert_eq!(
        refused.handle().value(),
        "ada-lovelace",
        "the current value"
    );
    assert_eq!(refused.age().value(), "12a", "the rest as typed");
    assert_eq!(refused.age().errors, ["Enter a whole number"]);
    let summary = refused.view().summary();
    assert_eq!(summary[0].text, "Handle: Can no longer be changed");
    assert_eq!(summary[0].href.as_deref(), Some("#f-handle"));
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum OtherColumn {
    Id,
}

impl brocanth_policy::Column for OtherColumn {
    const ALL: &'static [Self] = &[Self::Id];
    fn name(&self) -> &'static str {
        "id"
    }
}

#[test]
#[should_panic(expected = "the mask's columns are id")]
fn a_lock_from_the_mask_of_another_table_panics() {
    let _ = Lock::new(
        &brocanth_policy::FieldMask::<OtherColumn>::all(),
        &example(),
    );
}

// -- phase 7: the words of the request's locale (FB14, FB40, §16) --------

/// A French catalog with some keys: a key it lacks keeps the English text,
/// as a project's catalog does when a translation misses one.
struct French;

impl brocanth_forms::Chrome for French {
    fn form_csrf(&self) -> Option<(String, String)> {
        None
    }

    fn form_text(&self, key: &str) -> Option<String> {
        let text = match key {
            "forms.summary_title" => "Il y a un problème",
            "forms.error_prefix" => "Erreur : ",
            "forms.separator" => " : ",
            "forms.yes" => "Oui",
            "forms.error.wrong_type.whole" => "Saisissez un nombre entier",
            "forms.error.locked" => "Ne peut plus être modifié",
            "forms.error.taken" => "est déjà utilisé",
            "forms.signup.submit" => "Créer le compte",
            "forms.signup.handle.label" => "Pseudo",
            "forms.signup.handle.help" => "Affiché sur votre profil",
            "forms.signup.plan.choices.free" => "Gratuite",
            _ => return None,
        };
        Some(text.to_string())
    }

    fn form_number(&self, key: &str, number: i64) -> Option<String> {
        match key {
            "forms.error.too_small.text" => Some(format!("Saisissez au moins {number} caractères")),
            "forms.error.too_short" => {
                Some(format!("est trop court (au moins {number} caractères)"))
            }
            _ => None,
        }
    }
}

#[test]
fn a_french_request_gets_french_labels_messages_and_title() {
    let refused = brocanth_forms::read_in::<Signup>(&French, Input::form(BAD)).unwrap_err();
    assert_eq!(refused.handle().label, "Pseudo");
    assert_eq!(
        refused.handle().help.as_deref(),
        Some("Affiché sur votre profil")
    );
    assert_eq!(
        refused.handle().errors[0],
        "Saisissez au moins 3 caractères"
    );
    assert_eq!(refused.age().errors, ["Saisissez un nombre entier"]);
    assert_eq!(refused.view().title("Inscription"), "Erreur : Inscription");
    assert_eq!(refused.view().summary_title, "Il y a un problème");
    assert_eq!(refused.view().submit, "Créer le compte");
    assert_eq!(
        refused.view().summary()[0].text,
        "Pseudo : Saisissez au moins 3 caractères"
    );
    let plan = refused.plan().options();
    assert!(plan.iter().any(|o| o.label == "Gratuite"));
    let markup = html(refused.view());
    assert!(markup.contains("Il y a un problème</h2>"), "{markup}");
    // The GET draws the same words.
    let blank = Signup::blank_in(&French);
    assert_eq!(blank.handle().label, "Pseudo");
    assert_eq!(blank.view().submit, "Créer le compte");
}

#[test]
fn a_key_the_catalog_lacks_falls_back_to_english() {
    let refused = brocanth_forms::read_in::<Signup>(&French, Input::form(BAD)).unwrap_err();
    // No `forms.error.bad_shape.slug`, no label for `age`, no `too_big`.
    assert_eq!(
        refused.handle().errors[1],
        "Enter a slug: lowercase, digits, inner hyphens"
    );
    assert_eq!(refused.age().label, "Age", "the struct's own label");
    let old =
        brocanth_forms::read_in::<Signup>(&French, Input::form(&BAD.replace("age=12a", "age=200")))
            .unwrap_err();
    assert_eq!(old.age().errors, ["Enter 130 or less"]);
    // With no request at all, every word is English, as before.
    let english = read::<Signup>(Input::form(BAD)).unwrap_err();
    assert_eq!(english.handle().label, "Handle");
    assert_eq!(english.view().title("Sign up"), "Error: Sign up");
}

#[test]
fn a_french_message_never_says_the_secret_or_its_length() {
    let login =
        brocanth_forms::read_in::<Login>(&French, Input::form("email=a%40b.co&password=hunter2"))
            .unwrap_err();
    assert_eq!(login.password().value(), "", "never drawn again");
    assert_eq!(login.password().errors, ["Saisissez au moins 8 caractères"]);
    let markup = html(login.view());
    assert!(!markup.contains("hunter2"), "{markup}");
    assert!(
        !markup.contains('7'),
        "the length found is never said: {markup}"
    );
}

#[test]
fn a_locked_field_speaks_french() {
    let current = example();
    let lock = Lock::from_fn(
        |column| !matches!(column, "handle" | "newsletter"),
        &current,
    );
    let form = Signup::edit_in(&French, &current).lock(&lock);
    let page = Html::new(html(form.view()));
    let outputs: Vec<String> = page.tags("output").iter().map(|o| o.text()).collect();
    assert_eq!(outputs, ["ada-lovelace", "Oui"]);
    let body = format!("{}&handle=grace", good_body(&["handle"]));
    let refused = brocanth_forms::read_locked_in::<Signup>(&French, Input::form(&body), &lock)
        .expect_err("refused");
    assert_eq!(refused.handle().errors, ["Ne peut plus être modifié"]);
}

#[test]
fn a_model_rule_is_translated_and_the_authors_words_are_not() {
    let mut errors = brocanth_model::Errors::new();
    errors.add_counted(
        "handle",
        "too_short",
        3,
        "is too short (minimum is 3 characters)",
    );
    errors.add("email", "taken", "has already been taken");
    errors.add("age", "invalid", "must be a grown-up");
    errors.add("colour", "taken", "has already been taken");
    let input = Input::form(BAD);
    let form = brocanth_forms::refused_after_in::<Signup>(
        &French,
        &input,
        brocanth_forms::model::messages(&errors),
    );
    assert_eq!(
        form.handle().errors,
        ["est trop court (au moins 3 caractères)"]
    );
    assert_eq!(form.email().errors, ["est déjà utilisé"]);
    assert_eq!(
        form.age().errors,
        ["must be a grown-up"],
        "the author's words"
    );
    assert_eq!(form.view().errors, ["Colour : est déjà utilisé"]);
    // In English, with no request, the model's own text.
    let english = Signup::refused_after(&input, brocanth_forms::model::messages(&errors));
    assert_eq!(english.email().errors, ["has already been taken"]);
    assert_eq!(
        english.handle().errors,
        ["is too short (minimum is 3 characters)"]
    );
}
