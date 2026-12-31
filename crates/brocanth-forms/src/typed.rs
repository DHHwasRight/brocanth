//! The typed side: a struct that derives `zod::Entry` and `Form` gives its
//! own view (FB2, FB3, FB5).

use std::fmt;
use std::marker::PhantomData;
use std::ops::{Deref, DerefMut};

use brocanth::routing::Verb;
use zod::{Entry, Faults, Give, Input, Node, Value};

use crate::lock::Lock;
use crate::view::{ChoiceView, FieldView, View, Widget};

/// What `#[form(..)]` says about one field: presentation only. None of it
/// changes what the server accepts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hint {
    /// The field's wire name.
    pub field: &'static str,
    /// The field's name in the struct. In a model form it is the model's
    /// column, which a model `Errors` and a policy `FieldMask` name.
    pub column: &'static str,
    /// The widget, when the hint names one; otherwise the zod node picks.
    pub widget: Option<Widget>,
    /// A line under the label.
    pub help: Option<&'static str>,
    /// `placeholder`.
    pub placeholder: Option<&'static str>,
    /// `autocomplete`.
    pub autocomplete: Option<&'static str>,
    /// `accept`, on a file input.
    pub accept: Option<&'static str>,
    /// Drawn `readonly`.
    pub readonly: bool,
}

/// The accessors `#[derive(Form)]` writes, over a [`View`].
pub trait FieldSet: Deref<Target = View> + Clone + fmt::Debug {
    /// Wrap a view the builder filled, one field per struct field, in
    /// declaration order.
    fn from_view(view: View) -> Self;
    /// The view.
    fn view(&self) -> &View;
    /// The view, to change.
    fn view_mut(&mut self) -> &mut View;
    /// The view, owned.
    fn into_view(self) -> View;
}

/// A struct drawn as a form. `#[derive(Form)]` writes it, beside
/// `#[derive(zod::Entry)]`.
pub trait Form: Entry + Give {
    /// `{Struct}Fields`: one accessor per field.
    type Fields: FieldSet;

    /// The submit button's text.
    const SUBMIT: &'static str;

    /// The hints, one per field, in declaration order.
    fn hints() -> &'static [Hint];

    /// The empty form: every field empty, every box unticked, no message.
    /// For a form with defaults, `edit(&T::default())`.
    fn blank() -> FormView<Self> {
        FormView::<Self>::build(|_| Vec::new())
    }

    /// The form of a value the program holds, through `zod::Give`. A secret
    /// is never drawn.
    fn edit(value: &Self) -> FormView<Self> {
        let mut given = value.give();
        FormView::<Self>::build(|name| texts(given.take(name)))
    }

    /// The form a refused submission draws again: the submitted text as it
    /// arrived (FB5), and the messages from the faults.
    ///
    /// A fault is put on the field its path starts with (`topics.1` is on
    /// `topics`). A fault at the root, or on a name the form does not draw
    /// (an unknown field of a strict struct), goes to the summary.
    fn refused(input: &Input, faults: &Faults) -> FormView<Self> {
        let mut view = FormView::<Self>::submitted(input);
        let node = Self::describe();
        let fields = node
            .object()
            .map(|o| o.fields.as_slice())
            .unwrap_or_default();
        for fault in faults {
            let path = fault.path.to_string();
            let head = path.split('.').next().unwrap_or_default();
            let field = fields.iter().find(|f| !head.is_empty() && f.name == head);
            view.put(head, &path, crate::message::message(field, fault));
        }
        view
    }

    /// [`blank`](Form::blank), with the chrome of the request: the CSRF
    /// field when the project checks it.
    fn blank_in(request: &impl Chrome) -> FormView<Self> {
        Self::blank().in_request(request)
    }

    /// [`edit`](Form::edit), with the chrome of the request.
    fn edit_in(request: &impl Chrome, value: &Self) -> FormView<Self> {
        Self::edit(value).in_request(request)
    }

    /// The form again after the write refused a value the parse accepted:
    /// a model `Errors`, a uniqueness check (§4.3).
    ///
    /// `input` is the RAW submitted input, not the parsed value: a parse
    /// normalises (` 013` reads as `13`), and FB5 keeps what was typed.
    /// `errors` is `(name, message)`: the name is a field's wire name or
    /// its name in the struct (a model form's column, FB22). A name the
    /// form does not draw goes to the summary as `Name: message`.
    fn refused_after<'a>(
        input: &Input,
        errors: impl IntoIterator<Item = (&'a str, &'a str)>,
    ) -> FormView<Self> {
        let mut view = FormView::<Self>::submitted(input);
        for (name, message) in errors {
            let head = Self::hints()
                .iter()
                .find(|h| h.field == name)
                .or_else(|| Self::hints().iter().find(|h| h.column == name))
                .map_or(name, |h| h.field);
            view.put(head, name, message.to_string());
        }
        view
    }
}

/// What a request gives a form: the chrome the author never types (FB9).
///
/// A generated project implements it on its `Ctx` (the `forms` module), so
/// `Signup::blank_in(ctx)` and `ctx.form::<Signup>()` fill the CSRF field
/// from the request. A form built outside a request (a test, a static
/// page) uses `blank()` and has no token.
pub trait Chrome {
    /// The CSRF field: its name and the masked token
    /// (`CsrfToken::masked`). `None` when the project checks no CSRF token.
    fn form_csrf(&self) -> Option<(String, String)>;
}

/// No request: no chrome. For a test and a static page.
impl Chrome for () {
    fn form_csrf(&self) -> Option<(String, String)> {
        None
    }
}

/// Read a submitted form: the value, or the form to draw again.
///
/// A name that starts with `_` is the form's chrome (`_method`, `_form`,
/// the CSRF token) and is removed before zod reads the body, so a
/// `#[entry(strict)]` form still reads a body with a token in it. Any other
/// name the struct does not declare is dropped by zod's read, or refused
/// when the struct is `strict`; it never reaches the value, because the
/// struct has no field to hold it.
pub fn read<T: Form>(input: Input) -> Result<T, FormView<T>> {
    let input = without_chrome(input);
    match T::parse(input.clone()) {
        Ok(value) => Ok(value),
        Err(faults) => Err(T::refused(&input, &faults)),
    }
}

/// [`read`] inside a request: a refused form carries the request's chrome
/// (the CSRF field), so the re-render posts again. What the generated
/// `ctx.form::<T>()` calls.
pub fn read_in<T: Form>(request: &impl Chrome, input: Input) -> Result<T, FormView<T>> {
    read::<T>(input).map_err(|refused| refused.in_request(request))
}

/// [`Form::refused_after`] inside a request: the raw input, the write's
/// `(name, message)` pairs, and the request's chrome.
pub fn refused_after_in<'a, T: Form>(
    request: &impl Chrome,
    input: &Input,
    errors: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> FormView<T> {
    T::refused_after(input, errors).in_request(request)
}

/// [`read`] under a [`Lock`] (FB32, §4.10): what the generated
/// `ctx.form_locked::<T>(&lock)` calls.
///
/// A locked field has no control, so the body names it only when the mask
/// changed after the page was drawn, or when the body is forged:
///
/// - the read takes a locked field from the lock's current value, never
///   from the body: a required locked field does not fail, and a locked
///   `bool` does not read as `false`;
/// - a body that names a locked field is refused: the form comes back
///   with what was typed, and the field says it can no longer be changed.
///   Not a 403: the person must not lose the rest of the form.
///
/// The lock is not the enforcement: the write still checks the mask.
pub fn read_locked<T: Form>(input: Input, lock: &Lock<T>) -> Result<T, FormView<T>> {
    let mut input = without_chrome(input);
    let mut named: Vec<String> = Vec::new();
    if let Value::Map(fields) = &mut input.value {
        fields.retain(|(name, _)| {
            let locked = lock.locks(name);
            if locked && !named.contains(name) {
                named.push(name.clone());
            }
            !locked
        });
        let mut current = lock.current().clone();
        for name in lock.locked() {
            fields.push((name.to_string(), current.take(name)));
        }
    }
    let parsed = T::parse(input.clone());
    if named.is_empty() {
        return parsed.map_err(|faults| T::refused(&input, &faults).lock(lock));
    }
    let mut view = match parsed {
        Ok(_) => FormView::<T>::submitted(&input),
        Err(faults) => T::refused(&input, &faults),
    };
    for name in &named {
        view.put(name, name, crate::message::locked());
    }
    Err(view.lock(lock))
}

/// [`read_locked`] inside a request: a refused form carries the request's
/// chrome.
pub fn read_locked_in<T: Form>(
    request: &impl Chrome,
    input: Input,
    lock: &Lock<T>,
) -> Result<T, FormView<T>> {
    read_locked::<T>(input, lock).map_err(|refused| refused.in_request(request))
}

fn without_chrome(mut input: Input) -> Input {
    if let Value::Map(fields) = &mut input.value {
        fields.retain(|(name, _)| !name.starts_with('_'));
    }
    input
}

/// The form of a `T`: a [`View`] with one accessor per field.
///
/// It dereferences to `{T}Fields`, which dereferences to [`View`], so
/// `form.handle()` is the accessor and `form.fields`, `form.errors` are the
/// view's; a component that takes `&View` takes `&FormView<T>`.
pub struct FormView<T: Form> {
    fields: T::Fields,
    kind: PhantomData<fn() -> T>,
}

impl<T: Form> Clone for FormView<T> {
    fn clone(&self) -> Self {
        FormView {
            fields: self.fields.clone(),
            kind: PhantomData,
        }
    }
}

impl<T: Form> fmt::Debug for FormView<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("FormView").field(&self.fields).finish()
    }
}

impl<T: Form> Deref for FormView<T> {
    type Target = T::Fields;

    fn deref(&self) -> &T::Fields {
        &self.fields
    }
}

impl<T: Form> DerefMut for FormView<T> {
    fn deref_mut(&mut self) -> &mut T::Fields {
        &mut self.fields
    }
}

impl<T: Form> FormView<T> {
    /// Post to this URL. Without it, the form posts to its own page.
    #[must_use]
    pub fn at(mut self, action: impl Into<String>) -> Self {
        self.fields.view_mut().action = action.into();
        self
    }

    /// Send with this verb. PUT, PATCH and DELETE post with the method
    /// override field.
    #[must_use]
    pub fn verb(mut self, verb: Verb) -> Self {
        self.fields.view_mut().verb = verb;
        self
    }

    /// The CSRF field: its name and the masked token
    /// (`CsrfToken::masked`). The generated `Ctx` fills it in phase 2.
    #[must_use]
    pub fn csrf(mut self, name: impl Into<String>, token: impl Into<String>) -> Self {
        let name = name.into();
        debug_assert!(
            self.fields.view().field(&name).is_none(),
            "a field is called `{name}`, the CSRF field's name\n\
             help: rename the field; the token's name belongs to the form's chrome"
        );
        self.fields.view_mut().csrf = Some((name, token.into()));
        self
    }

    /// Add `dp-post`: with the script, a refused form swaps in place.
    #[must_use]
    pub fn enhance(mut self, on: bool) -> Self {
        self.fields.view_mut().enhance = on;
        self
    }

    /// Lock the fields the [`Lock`] locks (FB32): each is drawn as an
    /// `<output>` with the lock's current value and no name, or not at all
    /// when the subject may not read it. The other fields keep what they
    /// hold.
    #[must_use]
    pub fn lock(mut self, lock: &Lock<T>) -> Self {
        let mut current = lock.current().clone();
        for field in &mut self.fields.view_mut().fields {
            if !lock.locks(&field.name) {
                continue;
            }
            field.locked = true;
            field.withheld = lock.withholds(&field.name);
            field.values = if field.withheld || field.widget.secret() {
                Vec::new()
            } else {
                texts(current.take(&field.name))
            };
        }
        self
    }

    /// The chrome of the request. Not public: a public method here would
    /// hide a field accessor of the same name (FB36).
    fn in_request(self, request: &impl Chrome) -> Self {
        match request.form_csrf() {
            Some((name, token)) => self.csrf(name, token),
            None => self,
        }
    }

    /// The untyped view.
    pub fn view(&self) -> &View {
        self.fields.view()
    }

    /// The untyped view, owned.
    pub fn into_view(self) -> View {
        self.fields.into_view()
    }

    /// The view, every field holding what `values` gives for its wire name.
    fn build(mut values: impl FnMut(&str) -> Vec<String>) -> FormView<T> {
        let mut fields = blank_fields::<T>();
        for field in &mut fields {
            if !field.widget.secret() && field.widget != Widget::File {
                field.values = values(&field.name);
            }
        }
        FormView {
            fields: T::Fields::from_view(View::new(fields, T::SUBMIT)),
            kind: PhantomData,
        }
    }

    /// The view holding the submitted text, as it arrived.
    fn submitted(input: &Input) -> FormView<T> {
        let mut map = input.value.clone();
        FormView::build(|name| texts(map.take(name)))
    }

    /// A message on the field `head`, or in the summary as `path: message`.
    fn put(&mut self, head: &str, path: &str, message: String) {
        let view = self.fields.view_mut();
        match view
            .fields
            .iter_mut()
            .find(|f| !head.is_empty() && f.name == head)
        {
            Some(field) => field.errors.push(message),
            None if path.is_empty() => view.errors.push(message),
            None => view.errors.push(format!("{}: {message}", humanize(path))),
        }
    }
}

/// A value as the texts a control holds.
fn texts(value: Value) -> Vec<String> {
    match value {
        Value::Null => Vec::new(),
        Value::Bool(true) => vec!["on".to_string()],
        Value::Bool(false) => Vec::new(),
        Value::Int(n) => vec![n.to_string()],
        Value::Real(n) => vec![n.to_string()],
        Value::Text(s) => vec![s],
        Value::List(items) => items.into_iter().flat_map(texts).collect(),
        // A nested value has no single text; nested forms are phase 3.
        Value::Map(_) => Vec::new(),
    }
}

/// `first_name` as `First name`: the label of a field that has none.
pub fn humanize(name: &str) -> String {
    let spaced = name.replace(['_', '.', '-'], " ");
    let mut chars = spaced.trim().chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// One field per struct field, from `T::describe()` and the hints.
fn blank_fields<T: Form>() -> Vec<FieldView> {
    let node = T::describe();
    let object = node.object().unwrap_or_else(|| {
        panic!(
            "`{}` describes no fields\nhelp: a form is a struct that derives zod::Entry",
            std::any::type_name::<T>()
        )
    });
    let hints = T::hints();
    object
        .fields
        .iter()
        .map(|field| {
            let hint = hints.iter().find(|h| h.field == field.name);
            one::<T>(field, hint)
        })
        .collect()
}

fn one<T>(field: &zod::Field, hint: Option<&Hint>) -> FieldView {
    let bare = field.node.bare();
    let (picked, choices) = widget_of(bare, field.name, std::any::type_name::<T>());
    let widget = match hint.and_then(|h| h.widget) {
        Some(chosen) => {
            fits(chosen, picked, field.name, std::any::type_name::<T>());
            chosen
        }
        None => picked,
    };
    let label = field
        .label
        .map_or_else(|| humanize(field.name), str::to_string);
    let mut view = FieldView::new(field.name, label, widget);
    view.choices = choices;
    view.required = field.required && widget.may_require();
    if let Node::Text(facts) = bare {
        view.minlength = (facts.min > 0).then_some(facts.min);
        view.maxlength = (facts.max != usize::MAX).then_some(facts.max);
    }
    if let Some(hint) = hint {
        view.help = hint.help.map(str::to_string);
        view.placeholder = hint.placeholder.map(str::to_string);
        view.autocomplete = hint.autocomplete.map(str::to_string);
        view.accept = hint.accept.map(str::to_string);
        view.readonly = hint.readonly;
    }
    view
}

/// The widget table (§4.1), read off a node with its wrappers removed.
fn widget_of(node: &Node, name: &str, form: &str) -> (Widget, Vec<ChoiceView>) {
    let picks = |picks: &[zod::Pick]| {
        picks
            .iter()
            .map(|p| ChoiceView {
                value: p.value.to_string(),
                label: p.label.to_string(),
            })
            .collect()
    };
    match node {
        Node::Text(facts) => (
            match facts.shape {
                zod::TextShape::Email => Widget::Email,
                zod::TextShape::Digits => Widget::Number,
                zod::TextShape::DateIso => Widget::Date,
                _ => Widget::Text,
            },
            Vec::new(),
        ),
        Node::Int(_) => (Widget::Number, Vec::new()),
        Node::Real(_) => (Widget::Decimal, Vec::new()),
        Node::Bool => (Widget::Checkbox, Vec::new()),
        Node::OneOf(choices) => (Widget::Select, picks(choices)),
        Node::List { item, .. } => match item.bare() {
            Node::OneOf(choices) => (Widget::Checkboxes, picks(choices)),
            _ => panic!(
                "`{form}`: the field `{name}` is a list of values that are not choices\n\
                 help: repeated rows come in phase 3 (docs/form-builder.md §11); a list \
                 of an enum that derives zod::Choice is a group of checkboxes"
            ),
        },
        _ => panic!(
            "`{form}`: the field `{name}` is a nested struct\n\
             help: nested structs come in phase 3 (docs/form-builder.md §11)"
        ),
    }
}

/// Refuse a hint that names a widget the field's type cannot fill.
fn fits(chosen: Widget, picked: Widget, name: &str, form: &str) {
    let text_like = |w: Widget| {
        matches!(
            w,
            Widget::Text
                | Widget::Email
                | Widget::Search
                | Widget::Tel
                | Widget::Url
                | Widget::Password
                | Widget::Number
                | Widget::Decimal
                | Widget::Date
                | Widget::Textarea
        )
    };
    let ok = match chosen {
        Widget::Hidden => !matches!(picked, Widget::Checkboxes),
        Widget::Select | Widget::Radios => matches!(picked, Widget::Select),
        Widget::Checkboxes => picked == Widget::Checkboxes,
        Widget::Checkbox => picked == Widget::Checkbox,
        Widget::File => text_like(picked),
        w if text_like(w) => text_like(picked),
        _ => false,
    };
    assert!(
        ok,
        "`{form}`: the field `{name}` is drawn as {picked:?} by its type, and \
         `widget` asks for {chosen:?}\nhelp: a widget changes the look, not what the \
         field holds; pick one its type can fill"
    );
}
