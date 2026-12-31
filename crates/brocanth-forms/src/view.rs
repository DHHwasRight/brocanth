//! The view: a form as plain values (FB4).
//!
//! Nothing here knows the struct a form came from. The derive fills a
//! [`View`] from `T::describe()`; the admin can fill one from its runtime
//! descriptor (FB12, §10 Q8), with its own names (§10 Q6). A component
//! library spreads [`FieldView::attrs`]; the crate's own components
//! (`views`, feature `rsx`) are one such library.

use brocanth::routing::Verb;

/// How a field is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Widget {
    /// `<input type="text">`.
    Text,
    /// `<input type="email">`.
    Email,
    /// `<input type="search">`.
    Search,
    /// `<input type="tel">`.
    Tel,
    /// `<input type="url">`.
    Url,
    /// `<input type="password">`: a secret. Its value is never drawn, in an
    /// edit form or in a refused one.
    Password,
    /// A whole number: `<input type="text" inputmode="numeric">`.
    ///
    /// Not `type="number"`: a browser clears a number input whose text does
    /// not parse, so `12a` would come back empty and FB5 would break. The
    /// GOV.UK design system draws numbers the same way.
    Number,
    /// A decimal number: `<input type="text" inputmode="decimal">`.
    Decimal,
    /// `<input type="date">`, or `type="text"` when the held text is not a
    /// `YYYY-MM-DD` date: a date input clears what it cannot read.
    Date,
    /// `<input type="time">`, or `type="text"` when the held text is not
    /// `HH:MM` or `HH:MM:SS`, for the same reason as [`Widget::Date`]. The
    /// derive does not pick it; the admin does, for a time column (FB64).
    Time,
    /// `<input type="datetime-local">`, or `type="text"` when the held text
    /// is not `YYYY-MM-DDTHH:MM`, with seconds or without. The admin picks
    /// it for a date-time column (FB64).
    DateTime,
    /// `<textarea>`. The value is the element's text, not an attribute.
    Textarea,
    /// One `<input type="checkbox" value="on">`: a `bool`. Never
    /// `required`: an unticked box sends nothing, which reads as `false`.
    Checkbox,
    /// `<select>` with one `<option>` per choice.
    Select,
    /// A `<fieldset>` of radios, one per choice.
    Radios,
    /// A `<fieldset>` of checkboxes with one name, one per choice: a list
    /// of choices. Nothing ticked reads as an empty list.
    Checkboxes,
    /// `<input type="hidden">`. Still input the person controls.
    Hidden,
    /// `<input type="file">`. The form becomes `multipart/form-data`.
    /// A browser cannot refill it (FB13); phase 5 keeps a refused upload.
    File,
    /// A nested struct (`#[nested]`): a `<fieldset>` with the label as its
    /// `<legend>`, and its fields inside ([`FieldView::fields`]), each named
    /// `{name}.{field}`. Also each row of [`Widget::Rows`].
    Nested,
    /// Repeated rows (`#[form(rows)]` on a `Vec` of structs): a
    /// `<fieldset>` of rows, each a [`Widget::Nested`] named `{name}.{n}`,
    /// with a remove button per row and an add button (FB8).
    Rows,
}

/// The element a widget is drawn with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    /// An `<input>` with a label before it.
    Input,
    /// A checkbox, with its label after it.
    Checkbox,
    /// A `<textarea>`.
    Textarea,
    /// A `<select>`.
    Select,
    /// A `<fieldset>` of radios or checkboxes.
    Group,
    /// A hidden input: no label, no help, no error.
    Hidden,
    /// A locked field (FB32): an `<output>` with the value as text and no
    /// name, so it posts nothing.
    Output,
    /// A locked field the subject may not read, or a locked hidden field:
    /// nothing is drawn.
    Withheld,
    /// A nested struct, or one row: a `<fieldset>` and `<legend>`, its
    /// fields inside.
    Nested,
    /// Repeated rows: a `<fieldset>` of rows, and the add button.
    Rows,
}

impl Widget {
    /// The element this widget is drawn with.
    pub const fn control(self) -> Control {
        match self {
            Widget::Checkbox => Control::Checkbox,
            Widget::Textarea => Control::Textarea,
            Widget::Select => Control::Select,
            Widget::Radios | Widget::Checkboxes => Control::Group,
            Widget::Hidden => Control::Hidden,
            Widget::Nested => Control::Nested,
            Widget::Rows => Control::Rows,
            _ => Control::Input,
        }
    }

    /// Whether the widget holds other fields: a nested struct or rows.
    pub const fn groups(self) -> bool {
        matches!(self, Widget::Nested | Widget::Rows)
    }

    /// Whether the widget holds a set of choices.
    pub const fn chooses(self) -> bool {
        matches!(self, Widget::Select | Widget::Radios | Widget::Checkboxes)
    }

    /// Whether the widget holds a secret, which is never drawn again.
    pub const fn secret(self) -> bool {
        matches!(self, Widget::Password)
    }

    /// Whether the widget may carry `required`. A checkbox and a group of
    /// checkboxes may not: unticked is a valid answer. A hidden field may
    /// not: a person cannot fill it.
    pub const fn may_require(self) -> bool {
        !matches!(
            self,
            Widget::Checkbox | Widget::Checkboxes | Widget::Hidden | Widget::Nested | Widget::Rows
        )
    }
}

/// One choice of a select, a radio group or a checkbox group.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChoiceView {
    /// The value on the wire.
    pub value: String,
    /// The text a person reads.
    pub label: String,
}

/// One `<option>`, radio or checkbox, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OptionView {
    /// The id of a radio or a checkbox: `{field id}-{n}`. Empty for an
    /// `<option>`, which needs none.
    pub id: String,
    /// The value on the wire.
    pub value: String,
    /// The text a person reads.
    pub label: String,
    /// Whether it is chosen: `selected` or `checked`.
    pub chosen: bool,
    input: Option<&'static str>,
    name: String,
    required: bool,
}

impl OptionView {
    /// The attributes of the `<option>` or of the `<input>`, as pairs a
    /// spread takes. A boolean attribute has the empty value.
    pub fn attrs(&self) -> Vec<(&'static str, String)> {
        let mut out = Vec::new();
        match self.input {
            None => {
                out.push(("value", self.value.clone()));
                if self.chosen {
                    out.push(("selected", String::new()));
                }
            }
            Some(kind) => {
                out.push(("type", kind.to_string()));
                out.push(("name", self.name.clone()));
                out.push(("id", self.id.clone()));
                out.push(("value", self.value.clone()));
                if self.chosen {
                    out.push(("checked", String::new()));
                }
                if self.required {
                    out.push(("required", String::new()));
                }
            }
        }
        out
    }
}

/// One field: everything a template needs to draw it, and nothing it has
/// to compute.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldView {
    /// The control's name: the struct's wire name (a dotted path once
    /// nested structs land), or whatever the builder gives (the admin's
    /// `{model}-{n}-{column}`).
    pub name: String,
    /// The control's id: `f-` and the name, a dot as `-`.
    pub id: String,
    /// The label.
    pub label: String,
    /// A line under the label.
    pub help: Option<String>,
    /// `placeholder`.
    pub placeholder: Option<String>,
    /// `autocomplete`.
    pub autocomplete: Option<String>,
    /// `accept`, on a file input.
    pub accept: Option<String>,
    /// How it is drawn.
    pub widget: Widget,
    /// What it holds: the submitted text as it arrived, or the given value
    /// as text. One item for a single control; one per ticked box for a
    /// checkbox group. Always empty for a secret.
    pub values: Vec<String>,
    /// The choices of a select or a group.
    pub choices: Vec<ChoiceView>,
    /// Whether the field must be filled. Never set on a widget that cannot
    /// carry it ([`Widget::may_require`]).
    pub required: bool,
    /// Fewest characters, from the zod facts.
    pub minlength: Option<usize>,
    /// Most characters, from the zod facts.
    pub maxlength: Option<usize>,
    /// Drawn `readonly`. Presentation only: the person still controls what
    /// the body says.
    pub readonly: bool,
    /// Locked by a [`Lock`](crate::Lock) (FB32): drawn as an `<output>`
    /// with no name, so it posts nothing. Not a security check: the write
    /// checks the mask.
    pub locked: bool,
    /// Locked, and the subject may not read the value: nothing is drawn,
    /// and [`FieldView::values`] is empty.
    pub withheld: bool,
    /// The messages, in the order the rules found them. On a nested struct
    /// or a row, its own rule's messages (shown under the legend); on rows,
    /// the count's (`#[list(min, max)]`).
    pub errors: Vec<String>,
    /// The fields of a nested struct or of a row, in declaration order;
    /// the rows of [`Widget::Rows`]. Empty for any other widget.
    pub fields: Vec<FieldView>,
    /// The most rows (`#[list(max)]`): the add button is not drawn at it.
    pub max: Option<usize>,
    /// The name of one row (`#[form(row = "Line")]`): each row's legend is
    /// `{row} {n}`, the add button `Add {row}`.
    pub row: String,
    /// A row drawn from the value (an edit row, FB56): it posts the marker
    /// `{name}._kept`, and the read never drops it as blank. Clearing it
    /// does not delete it; its remove button does.
    pub kept: bool,
    /// The small words this field draws itself: a locked box's answer and
    /// the add and remove buttons. English, or the request's (phase 7).
    pub words: Words,
}

/// The small words a field draws itself, in the request's locale (phase
/// 7): `forms.yes`, `forms.no`, `forms.add`, `forms.remove`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Words {
    /// What a locked checkbox shows when ticked: `Yes`.
    pub yes: String,
    /// What a locked checkbox shows when not ticked: `No`.
    pub no: String,
    /// The add button's verb, before the row's name: `Add`.
    pub add: String,
    /// The remove button's verb, before the row's legend: `Remove`.
    pub remove: String,
}

impl Default for Words {
    fn default() -> Self {
        Words {
            yes: "Yes".to_string(),
            no: "No".to_string(),
            add: "Add".to_string(),
            remove: "Remove".to_string(),
        }
    }
}

/// The id of the control called `name`: `f-` and the name, with each
/// character that is not a letter, a digit, `-` or `_` as `-`.
pub fn id_for(name: &str) -> String {
    let mut id = String::with_capacity(name.len() + 2);
    id.push_str("f-");
    for c in name.chars() {
        if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
            id.push(c);
        } else {
            id.push('-');
        }
    }
    id
}

impl FieldView {
    /// A field with this name, label and widget, and nothing else set.
    pub fn new(name: impl Into<String>, label: impl Into<String>, widget: Widget) -> FieldView {
        let name = name.into();
        FieldView {
            id: id_for(&name),
            name,
            label: label.into(),
            help: None,
            placeholder: None,
            autocomplete: None,
            accept: None,
            widget,
            values: Vec::new(),
            choices: Vec::new(),
            required: false,
            minlength: None,
            maxlength: None,
            readonly: false,
            locked: false,
            withheld: false,
            errors: Vec::new(),
            fields: Vec::new(),
            max: None,
            row: String::new(),
            kept: false,
            words: Words::default(),
        }
    }

    /// The field called `name` (a dotted path), this one or one inside.
    pub fn find(&self, name: &str) -> Option<&FieldView> {
        if self.name == name {
            return Some(self);
        }
        let inside = name
            .strip_prefix(self.name.as_str())
            .is_some_and(|rest| rest.starts_with('.'));
        if !inside {
            return None;
        }
        self.fields.iter().find_map(|f| f.find(name))
    }

    /// Whether this field, or one inside it, has a message.
    pub fn has_errors(&self) -> bool {
        self.is_invalid() || self.fields.iter().any(FieldView::has_errors)
    }

    /// Whether the add button is drawn: rows, not locked, under the cap.
    pub fn can_add(&self) -> bool {
        self.widget == Widget::Rows
            && !self.locked
            && self.max.is_none_or(|most| self.fields.len() < most)
    }

    /// The add button's text: `Add {row}`, the row's name in lower case.
    pub fn add_label(&self) -> String {
        format!("{} {}", self.words.add, self.row.to_lowercase())
    }

    /// The add button's attributes: a submit button that sends
    /// `_form=add:{name}` (FB8). The server appends a blank row and answers
    /// `Submitted::Changed`, drawn with 200; no rule runs.
    pub fn add_attrs(&self) -> Vec<(&'static str, String)> {
        vec![
            ("type", "submit".to_string()),
            ("name", "_form".to_string()),
            ("value", format!("add:{}", self.name)),
        ]
    }

    /// The remove button's text, on a row: `Remove {legend}`, so each
    /// button says which row it removes.
    pub fn remove_label(&self) -> String {
        format!("{} {}", self.words.remove, self.label.to_lowercase())
    }

    /// The remove button's attributes, on a row: a submit button that
    /// sends `_form=remove:{name}`. The server drops the row, moves the
    /// later ones up (FB34), and answers `Submitted::Changed`.
    pub fn remove_attrs(&self) -> Vec<(&'static str, String)> {
        vec![
            ("type", "submit".to_string()),
            ("name", "_form".to_string()),
            ("value", format!("remove:{}", self.name)),
        ]
    }

    /// Whether a row draws its remove button: a row of open rows.
    pub fn removable(&self) -> bool {
        self.widget == Widget::Nested && !self.locked
    }

    /// The name of a kept row's marker: `{name}._kept` (FB56).
    pub fn kept_name(&self) -> String {
        format!("{}._kept", self.name)
    }

    /// The element this field is drawn with: the widget's
    /// ([`Widget::control`]), or [`Control::Output`] and
    /// [`Control::Withheld`] for a locked field.
    pub fn control(&self) -> Control {
        if self.withheld || (self.locked && self.widget == Widget::Hidden) {
            Control::Withheld
        } else if self.widget.groups() {
            // A locked group still draws its legend: its fields are locked
            // one by one, and locked rows draw no button.
            self.widget.control()
        } else if self.locked {
            Control::Output
        } else {
            self.widget.control()
        }
    }

    /// The text a locked field shows in its `<output>`: the labels of the
    /// chosen options, `Yes` or `No` for a box, nothing for a secret, else
    /// the held text.
    pub fn shown(&self) -> String {
        let label = |value: &String| {
            self.choices
                .iter()
                .find(|c| &c.value == value)
                .map_or_else(|| value.clone(), |c| c.label.clone())
        };
        match self.widget {
            Widget::Password | Widget::File | Widget::Nested | Widget::Rows => String::new(),
            Widget::Checkbox if checked(self.value()) => self.words.yes.clone(),
            Widget::Checkbox => self.words.no.clone(),
            Widget::Select | Widget::Radios | Widget::Checkboxes => {
                self.values.iter().map(label).collect::<Vec<_>>().join(", ")
            }
            _ => self.value().to_string(),
        }
    }

    /// The held text of a single control, or the empty text.
    pub fn value(&self) -> &str {
        self.values.first().map_or("", String::as_str)
    }

    /// Whether the field has a message.
    pub fn is_invalid(&self) -> bool {
        !self.errors.is_empty()
    }

    /// The id of the help line: `{id}-help`.
    pub fn help_id(&self) -> String {
        format!("{}-help", self.id)
    }

    /// The id of the error element: `{id}-error`.
    pub fn error_id(&self) -> String {
        format!("{}-error", self.id)
    }

    /// The id a link to this field targets: the control, or the first
    /// radio or checkbox of a group (the GOV.UK pattern).
    pub fn target_id(&self) -> String {
        match self.control() {
            Control::Group if !self.choices.is_empty() => format!("{}-0", self.id),
            // A nested struct's own message links to its first control.
            Control::Nested => self
                .fields
                .iter()
                .find(|f| f.control() != Control::Withheld)
                .map_or_else(|| self.id.clone(), FieldView::target_id),
            _ => self.id.clone(),
        }
    }

    /// `aria-describedby`: the help id and the error id, when there is one.
    pub fn described_by(&self) -> Option<String> {
        let mut ids = Vec::new();
        if self.help.is_some() {
            ids.push(self.help_id());
        }
        if self.is_invalid() {
            ids.push(self.error_id());
        }
        (!ids.is_empty()).then(|| ids.join(" "))
    }

    /// The `type` of an `<input>` widget.
    pub fn input_type(&self) -> &'static str {
        match self.widget {
            Widget::Email => "email",
            Widget::Search => "search",
            Widget::Tel => "tel",
            Widget::Url => "url",
            Widget::Password => "password",
            Widget::Date if self.value().is_empty() || iso_date(self.value()) => "date",
            Widget::Time if self.value().is_empty() || iso_time(self.value()) => "time",
            Widget::DateTime if self.value().is_empty() || iso_local(self.value()) => {
                "datetime-local"
            }
            Widget::Checkbox => "checkbox",
            Widget::Hidden => "hidden",
            Widget::File => "file",
            _ => "text",
        }
    }

    /// Every attribute of the control, as pairs a spread takes
    /// (`<input { ...field.attrs() } />`). A boolean attribute has the
    /// empty value.
    ///
    /// - an `<input>`: `type`, `name`, `id`, `value` (not for a password or
    ///   a file), `inputmode`, the constraints, `placeholder`,
    ///   `autocomplete`, `accept`, `readonly`, the `aria-` pair;
    /// - a `<textarea>`: the same without `type` and `value` (its text is
    ///   [`FieldView::value`]);
    /// - a `<select>`: `name`, `id`, `required`, `autocomplete`, the `aria-`
    ///   pair; its options are [`FieldView::options`];
    /// - a checkbox: `type`, `name`, `id`, `value="on"`, `checked`, the
    ///   `aria-` pair, never `required`;
    /// - a group: the `<fieldset>`'s `id` and `aria-describedby`; each radio
    ///   or checkbox is in [`FieldView::options`];
    /// - a hidden input: `type`, `name`, `id`, `value`;
    /// - a locked field's `<output>`: `id` and `aria-describedby`, and no
    ///   name, so it posts nothing;
    /// - a withheld field: nothing.
    pub fn attrs(&self) -> Vec<(&'static str, String)> {
        let mut out: Vec<(&'static str, String)> = Vec::new();
        let control = self.control();
        match control {
            Control::Withheld => return out,
            Control::Output => {
                out.push(("id", self.id.clone()));
                if let Some(ids) = self.described_by() {
                    out.push(("aria-describedby", ids));
                }
                return out;
            }
            Control::Group | Control::Nested | Control::Rows => {
                out.push(("id", self.id.clone()));
                if let Some(ids) = self.described_by() {
                    out.push(("aria-describedby", ids));
                }
                return out;
            }
            Control::Hidden => {
                out.push(("type", "hidden".to_string()));
                out.push(("name", self.name.clone()));
                out.push(("id", self.id.clone()));
                out.push(("value", self.value().to_string()));
                return out;
            }
            Control::Input | Control::Checkbox => {
                out.push(("type", self.input_type().to_string()));
            }
            Control::Textarea | Control::Select => {}
        }
        out.push(("name", self.name.clone()));
        out.push(("id", self.id.clone()));
        match self.widget {
            Widget::Checkbox => {
                out.push(("value", "on".to_string()));
                if checked(self.value()) {
                    out.push(("checked", String::new()));
                }
            }
            Widget::Password | Widget::File | Widget::Textarea | Widget::Select => {}
            _ => out.push(("value", self.value().to_string())),
        }
        match self.widget {
            Widget::Number => out.push(("inputmode", "numeric".to_string())),
            Widget::Decimal => out.push(("inputmode", "decimal".to_string())),
            _ => {}
        }
        if self.required && self.widget.may_require() {
            out.push(("required", String::new()));
        }
        if matches!(
            self.widget,
            Widget::Text
                | Widget::Email
                | Widget::Search
                | Widget::Tel
                | Widget::Url
                | Widget::Password
                | Widget::Textarea
        ) {
            if let Some(n) = self.minlength {
                out.push(("minlength", n.to_string()));
            }
            if let Some(n) = self.maxlength {
                out.push(("maxlength", n.to_string()));
            }
        }
        if control != Control::Select && control != Control::Checkbox {
            if let Some(p) = &self.placeholder {
                out.push(("placeholder", p.clone()));
            }
        }
        if let Some(a) = &self.autocomplete {
            out.push(("autocomplete", a.clone()));
        }
        if self.widget == Widget::File {
            if let Some(a) = &self.accept {
                out.push(("accept", a.clone()));
            }
        }
        if self.readonly && matches!(control, Control::Input | Control::Textarea) {
            out.push(("readonly", String::new()));
        }
        if self.is_invalid() {
            out.push(("aria-invalid", "true".to_string()));
        }
        if let Some(ids) = self.described_by() {
            out.push(("aria-describedby", ids));
        }
        out
    }

    /// The options of a select, or the radios and checkboxes of a group.
    ///
    /// A select gets a leading empty option when the field is optional or
    /// when no choice holds the value (a blank form, or a value outside the
    /// set that came back refused): the browser would otherwise show the
    /// first choice as chosen, and the person would send it unread.
    pub fn options(&self) -> Vec<OptionView> {
        let held = |value: &str| self.values.iter().any(|v| v == value);
        match self.widget {
            Widget::Select => {
                let any = self.choices.iter().any(|c| held(&c.value));
                let mut out = Vec::new();
                if !self.required || !any {
                    out.push(OptionView {
                        id: String::new(),
                        value: String::new(),
                        label: String::new(),
                        chosen: !any,
                        input: None,
                        name: self.name.clone(),
                        required: false,
                    });
                }
                out.extend(self.choices.iter().map(|c| OptionView {
                    id: String::new(),
                    value: c.value.clone(),
                    label: c.label.clone(),
                    chosen: held(&c.value),
                    input: None,
                    name: self.name.clone(),
                    required: false,
                }));
                out
            }
            Widget::Radios | Widget::Checkboxes => {
                let kind = if self.widget == Widget::Radios {
                    "radio"
                } else {
                    "checkbox"
                };
                self.choices
                    .iter()
                    .enumerate()
                    .map(|(i, c)| OptionView {
                        id: format!("{}-{i}", self.id),
                        value: c.value.clone(),
                        label: c.label.clone(),
                        chosen: held(&c.value),
                        input: Some(kind),
                        name: self.name.clone(),
                        required: self.required && self.widget == Widget::Radios,
                    })
                    .collect()
            }
            _ => Vec::new(),
        }
    }
}

/// Whether a checkbox's held text means ticked, as zod reads it.
fn checked(value: &str) -> bool {
    matches!(value.trim(), "on" | "true" | "yes" | "1")
}

/// `YYYY-MM-DD`, the only text a date input keeps.
fn iso_date(text: &str) -> bool {
    let b = text.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
}

/// `HH:MM` or `HH:MM:SS`, the texts a time input keeps.
fn iso_time(text: &str) -> bool {
    let b = text.as_bytes();
    let digits = |at: &[usize]| at.iter().all(|&i| b[i].is_ascii_digit());
    match b.len() {
        5 => b[2] == b':' && digits(&[0, 1, 3, 4]),
        8 => b[2] == b':' && b[5] == b':' && digits(&[0, 1, 3, 4, 6, 7]),
        _ => false,
    }
}

/// `YYYY-MM-DDTHH:MM`, with seconds or without: the texts a
/// `datetime-local` input keeps. Not an RFC 3339 instant with its offset.
fn iso_local(text: &str) -> bool {
    match text.split_once('T') {
        Some((day, time)) => iso_date(day) && iso_time(time),
        None => false,
    }
}

/// The summary lines of a field and of the fields inside it, depth first.
/// A field inside a group is named after its group (`Address, City`,
/// `Line 2, Quantity`), so the messages of two rows read apart.
fn summarize(field: &FieldView, outer: &str, separator: &str, out: &mut Vec<SummaryItem>) {
    let label = if outer.is_empty() {
        field.label.clone()
    } else {
        format!("{outer}, {}", field.label)
    };
    for message in &field.errors {
        out.push(SummaryItem {
            text: format!("{label}{separator}{message}"),
            // A withheld field is not drawn: no target to link to.
            href: (field.control() != Control::Withheld).then(|| format!("#{}", field.target_id())),
        });
    }
    // A row's legend already names the row (`Line 2`): the rows field's
    // own label is not said again in front of it.
    let inner = if field.widget == Widget::Rows {
        outer
    } else {
        &label
    };
    for child in &field.fields {
        summarize(child, inner, separator, out);
    }
}

/// One line of the error summary: the text, and the link to the field when
/// the message belongs to one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SummaryItem {
    /// `Label: message`, or a form-level message alone.
    pub text: String,
    /// `#{field id}`, or `None` for a message about the whole form.
    pub href: Option<String>,
}

/// A whole form, with no type attached: the fields, the messages that
/// belong to the form, and the chrome.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct View {
    /// The fields, in the order they are drawn.
    pub fields: Vec<FieldView>,
    /// The messages that belong to no field: a whole-struct rule, a model
    /// error on a column the form does not draw, an unknown field.
    pub errors: Vec<String>,
    /// The submit button's text.
    pub submit: String,
    /// `action`. Empty posts to the page's own URL.
    pub action: String,
    /// The verb. A verb other than GET and POST posts, with the override
    /// field (FB9).
    pub verb: Verb,
    /// The CSRF field, `(name, masked token)`, when the request has one.
    pub csrf: Option<(String, String)>,
    /// The name of the method override field. `_method` by default.
    pub method_field: String,
    /// Whether `<Form>` adds `dp-post` (FB15).
    pub enhance: bool,
    /// The error summary's heading.
    pub summary_title: String,
    /// What [`View::title`] puts before the page title of a refused form:
    /// `Error: `, or the request's `forms.error_prefix`.
    pub error_prefix: String,
    /// What the summary puts between a label and its message: `: `, or the
    /// request's `forms.separator` (` : ` in French).
    pub separator: String,
}

impl View {
    /// A form with these fields, posting to its own URL.
    pub fn new(fields: Vec<FieldView>, submit: impl Into<String>) -> View {
        View {
            fields,
            errors: Vec::new(),
            submit: submit.into(),
            action: String::new(),
            verb: Verb::Post,
            csrf: None,
            method_field: "_method".to_string(),
            enhance: false,
            summary_title: "There is a problem".to_string(),
            error_prefix: "Error: ".to_string(),
            separator: ": ".to_string(),
        }
    }

    /// The field called `name`, a dotted path: `handle`, `address.city`,
    /// `lines.0.qty`.
    pub fn field(&self, name: &str) -> Option<&FieldView> {
        self.fields.iter().find_map(|f| f.find(name))
    }

    /// Whether any message is set, on a field, inside one, or on the form.
    pub fn has_errors(&self) -> bool {
        !self.errors.is_empty() || self.fields.iter().any(FieldView::has_errors)
    }

    /// Whether a field is a file: the form is then `multipart/form-data`.
    pub fn multipart(&self) -> bool {
        fn file(fields: &[FieldView]) -> bool {
            fields
                .iter()
                .any(|f| f.widget == Widget::File || file(&f.fields))
        }
        file(&self.fields)
    }

    /// Whether the form draws open rows. `<Form>` then draws a default
    /// submit button first, hidden, so Enter in a field submits the form
    /// and does not press the first row's remove button (FB57).
    pub fn has_rows(&self) -> bool {
        fn rows(fields: &[FieldView]) -> bool {
            fields
                .iter()
                .any(|f| (f.widget == Widget::Rows && !f.locked) || rows(&f.fields))
        }
        rows(&self.fields)
    }

    /// The page title, with `Error: ` in front when the form has a message
    /// (GOV.UK: the title is the first thing a screen reader reads).
    pub fn title(&self, title: &str) -> String {
        if self.has_errors() {
            format!("{}{title}", self.error_prefix)
        } else {
            title.to_string()
        }
    }

    /// The summary: the form's own messages first, then one line per field
    /// message, in field order, each linking to its field.
    pub fn summary(&self) -> Vec<SummaryItem> {
        let mut out: Vec<SummaryItem> = self
            .errors
            .iter()
            .map(|e| SummaryItem {
                text: e.clone(),
                href: None,
            })
            .collect();
        for field in &self.fields {
            summarize(field, "", &self.separator, &mut out);
        }
        out
    }

    /// The id of the summary's heading.
    pub fn summary_title_id(&self) -> &'static str {
        "form-error-summary-title"
    }

    /// The `<form>` tag's attributes: `method`, `action`, `enctype` for a
    /// file, `novalidate` always (§10 Q7: the server's messages are the one
    /// voice; the constraint attributes stay as hints), `dp-post` when
    /// enhanced.
    pub fn form_attrs(&self) -> Vec<(&'static str, String)> {
        let get = self.verb == Verb::Get;
        let mut out = vec![
            ("method", if get { "get" } else { "post" }.to_string()),
            ("action", self.action.clone()),
        ];
        if self.multipart() {
            out.push(("enctype", "multipart/form-data".to_string()));
        }
        out.push(("novalidate", String::new()));
        if self.enhance && !get {
            out.push(("dp-post", self.action.clone()));
        }
        out.push(("data-form", String::new()));
        out
    }

    /// The hidden fields the form carries and the author never types: the
    /// CSRF token on a form that posts, and the method override.
    pub fn chrome(&self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        if self.verb != Verb::Get {
            if let Some((name, token)) = &self.csrf {
                out.push((name.clone(), token.clone()));
            }
        }
        let verb = match self.verb {
            Verb::Put => Some("put"),
            Verb::Patch => Some("patch"),
            Verb::Delete => Some("delete"),
            _ => None,
        };
        if let Some(verb) = verb {
            out.push((self.method_field.clone(), verb.to_string()));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attr<'a>(attrs: &'a [(&'static str, String)], name: &str) -> Option<&'a str> {
        attrs
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, v)| v.as_str())
    }

    #[test]
    fn an_id_has_no_dot() {
        assert_eq!(id_for("address.city"), "f-address-city");
        assert_eq!(id_for("post-0-title"), "f-post-0-title");
    }

    #[test]
    fn a_textarea_has_no_value_attribute() {
        let mut field = FieldView::new("bio", "Bio", Widget::Textarea);
        field.values = vec!["hello".into()];
        let attrs = field.attrs();
        assert_eq!(attr(&attrs, "value"), None);
        assert_eq!(attr(&attrs, "type"), None);
        assert_eq!(field.value(), "hello");
    }

    #[test]
    fn a_date_that_does_not_parse_is_drawn_as_text() {
        let mut field = FieldView::new("born", "Born", Widget::Date);
        assert_eq!(field.input_type(), "date");
        field.values = vec!["2026-12-30".into()];
        assert_eq!(field.input_type(), "date");
        field.values = vec!["30/12/2026".into()];
        assert_eq!(field.input_type(), "text");
        assert_eq!(attr(&field.attrs(), "value"), Some("30/12/2026"));
    }

    #[test]
    fn a_time_or_a_moment_that_the_input_cannot_keep_is_drawn_as_text() {
        let mut field = FieldView::new("at", "At", Widget::Time);
        assert_eq!(field.input_type(), "time");
        field.values = vec!["14:30:05".into()];
        assert_eq!(field.input_type(), "time");
        field.values = vec!["2pm".into()];
        assert_eq!(field.input_type(), "text");
        let mut field = FieldView::new("at", "At", Widget::DateTime);
        assert_eq!(field.input_type(), "datetime-local");
        field.values = vec!["2026-12-30T14:30".into()];
        assert_eq!(field.input_type(), "datetime-local");
        field.values = vec!["2026-12-30T14:30:00Z".into()];
        assert_eq!(field.input_type(), "text", "an offset clears the input");
    }

    #[test]
    fn a_checkbox_is_never_required() {
        let mut field = FieldView::new("news", "News", Widget::Checkbox);
        field.required = true;
        let attrs = field.attrs();
        assert_eq!(attr(&attrs, "required"), None);
        assert_eq!(attr(&attrs, "checked"), None);
        field.values = vec!["on".into()];
        assert_eq!(attr(&field.attrs(), "checked"), Some(""));
    }

    #[test]
    fn a_select_with_a_value_outside_its_choices_chooses_the_empty_option() {
        let mut field = FieldView::new("plan", "Plan", Widget::Select);
        field.required = true;
        field.choices = vec![
            ChoiceView {
                value: "free".into(),
                label: "Free".into(),
            },
            ChoiceView {
                value: "pro".into(),
                label: "Pro".into(),
            },
        ];
        field.values = vec!["gold".into()];
        let options = field.options();
        assert_eq!(options.len(), 3);
        assert!(options[0].chosen && options[0].value.is_empty());
        assert!(!options[1].chosen && !options[2].chosen);
        field.values = vec!["pro".into()];
        let options = field.options();
        assert_eq!(
            options.len(),
            2,
            "a required select with a value has no empty option"
        );
        assert_eq!(attr(&options[1].attrs(), "selected"), Some(""));
    }

    #[test]
    fn a_post_form_says_novalidate_and_a_patch_carries_the_override() {
        let mut view = View::new(Vec::new(), "Save");
        view.verb = Verb::Patch;
        view.csrf = Some(("_csrf_token".into(), "abc".into()));
        let attrs = view.form_attrs();
        assert_eq!(attr(&attrs, "method"), Some("post"));
        assert_eq!(attr(&attrs, "novalidate"), Some(""));
        assert_eq!(
            view.chrome(),
            vec![
                ("_csrf_token".to_string(), "abc".to_string()),
                ("_method".to_string(), "patch".to_string())
            ]
        );
        view.verb = Verb::Get;
        assert!(view.chrome().is_empty(), "a GET form never leaks the token");
    }
}
