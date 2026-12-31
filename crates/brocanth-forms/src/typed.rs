//! The typed side: a struct that derives `zod::Entry` and `Form` gives its
//! own view (FB2, FB3, FB5), with nested structs and rows (phase 3).

use std::fmt;
use std::marker::PhantomData;
use std::ops::{Deref, DerefMut};

use brocanth::routing::Verb;
use zod::{Entry, Faults, Give, Input, Node, Value};

use crate::lock::Lock;
use crate::message::{self, Said};
use crate::view::{ChoiceView, FieldView, View, Widget, Words};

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
    /// A nested struct (`#[nested]`) or rows (`#[form(rows)]`): the hints
    /// of the struct inside.
    pub group: Option<Group>,
}

/// A field that holds other fields: a nested struct, or rows of one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Group {
    /// Rows (`#[form(rows)]` on a `Vec` of structs), or one nested struct
    /// (`#[nested]`).
    pub rows: bool,
    /// The hints of the struct inside.
    pub hints: &'static [Hint],
    /// The blank rows drawn after the rows of a new, edit or refused form
    /// (`#[form(rows, extra = n)]`, 1 by default), never past `#[list(max)]`.
    pub extra: usize,
    /// The name of one row (`#[form(rows, row = "Line")]`, `Row` by
    /// default): the legend `Line 2`, the buttons `Add line`, `Remove line 2`.
    pub row: &'static str,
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

    /// `{Struct}Part<'a>`: the same accessors over a nested struct's or a
    /// row's [`FieldView`], so `form.address().city()` and
    /// `line.qty()` are methods too.
    type Part<'a>: Copy;

    /// The submit button's text.
    const SUBMIT: &'static str;

    /// The hints, one per field, in declaration order.
    const HINTS: &'static [Hint];

    /// The hints, one per field, in declaration order.
    fn hints() -> &'static [Hint] {
        Self::HINTS
    }

    /// The accessors over `field`, a nested struct or a row of this type.
    fn part(field: &FieldView) -> Self::Part<'_>;

    /// The empty form: every field empty, every box unticked, no message,
    /// and each rows field's `extra` blank rows.
    fn blank() -> FormView<Self> {
        FormView::<Self>::build(&(), Value::Null, Fill::BLANK)
    }

    /// The form of a value the program holds, through `zod::Give`. A secret
    /// is never drawn. Each row it holds is kept (FB56): clearing it does
    /// not delete it.
    fn edit(value: &Self) -> FormView<Self> {
        FormView::<Self>::build(&(), value.give(), Fill::EDIT)
    }

    /// The form a refused submission draws again: the submitted text as it
    /// arrived (FB5), and the messages from the faults.
    ///
    /// A fault goes on the field its path names: `address.city`,
    /// `lines.1.qty`; a path into a value (`topics.1`) stays on its field.
    /// A nested struct's or a row's own rule goes under its legend. A
    /// fault at the root, or on a name the form does not draw (an unknown
    /// field of a strict struct), goes to the summary.
    ///
    /// `input` is the body as [`submitted`] read it: the dotted names
    /// already nested (`brocanth_input::Entrance::form_input`) and the
    /// blank rows dropped, so a row's text and its faults carry one index
    /// (FB34).
    fn refused(input: &Input, faults: &Faults) -> FormView<Self> {
        refused_with::<Self>(&(), input, faults)
    }

    /// [`blank`](Form::blank), with the chrome of the request: the CSRF
    /// field when the project checks it, and the words of its locale
    /// ([`Chrome::form_text`]).
    fn blank_in(request: &impl Chrome) -> FormView<Self> {
        FormView::<Self>::build(request, Value::Null, Fill::BLANK).in_request(request)
    }

    /// [`edit`](Form::edit), with the chrome and the words of the request.
    fn edit_in(request: &impl Chrome, value: &Self) -> FormView<Self> {
        FormView::<Self>::build(request, value.give(), Fill::EDIT).in_request(request)
    }

    /// The form again after the write refused a value the parse accepted:
    /// a model `Errors`, a uniqueness check (§4.3).
    ///
    /// `input` is the RAW submitted input, not the parsed value: a parse
    /// normalises (` 013` reads as `13`), and FB5 keeps what was typed.
    /// Its blank rows are dropped as the read dropped them, so a dotted
    /// name (`lines.1.qty`) names the row the read named.
    /// `errors` is `(name, message)`: the name is a field's wire name, its
    /// name in the struct (a model form's column, FB22), or a dotted path.
    /// A name the form does not draw goes to the summary as
    /// `Name: message`. A message is words (`&str`), or a model rule's
    /// [`Said::Rule`], which `brocanth_forms::model::messages` gives and a
    /// catalog translates.
    fn refused_after<'a>(
        input: &Input,
        errors: impl IntoIterator<Item = (&'a str, impl Into<Said<'a>>)>,
    ) -> FormView<Self> {
        refused_after_with::<Self>(&(), input, errors)
    }
}

/// [`Form::refused`] with the words of `request`.
fn refused_with<T: Form>(request: &dyn Chrome, input: &Input, faults: &Faults) -> FormView<T> {
    let mut view = FormView::<T>::submitted(request, input, Fill::REFUSED);
    let form = message::form_key::<T>();
    let node = T::describe();
    let object = object_of::<T>(&node);
    for fault in faults {
        let path = fault.path.to_string();
        let steps: Vec<&str> = path.split('.').filter(|s| !s.is_empty()).collect();
        let field = zod_field(object, &steps);
        let at = format!("{form}.{}", key_path(&path));
        view.put(&path, message::message_in(request, &at, field, fault));
    }
    view
}

/// [`Form::refused_after`] with the words of `request`.
fn refused_after_with<'a, T: Form>(
    request: &dyn Chrome,
    input: &Input,
    errors: impl IntoIterator<Item = (&'a str, impl Into<Said<'a>>)>,
) -> FormView<T> {
    let (mut input, _) = chrome(input.clone());
    let node = T::describe();
    drop_blank::<T>(&mut input.value, object_of::<T>(&node));
    let mut view = FormView::<T>::submitted(request, &input, Fill::REFUSED);
    for (name, said) in errors {
        let path = T::hints()
            .iter()
            .find(|h| h.field == name)
            .or_else(|| T::hints().iter().find(|h| h.column == name))
            .map_or(name, |h| h.field);
        view.put(path, message::said_in(request, said.into()));
    }
    view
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

    /// The text of a key with no number in the request's locale:
    /// `forms.summary_title`, `forms.signup.handle.label`. `None` keeps
    /// the English text, or the struct's literal (FB14). A generated
    /// project with `i18n` reads its catalogs by name here
    /// (`Locales::message`); without it, every word is English.
    fn form_text(&self, key: &str) -> Option<String> {
        let _ = key;
        None
    }

    /// The text of a key that takes one number, in the request's locale:
    /// the keys of [`message::NUMBER_KEYS`]. `number` is the rule's limit,
    /// never what the person sent (FB40). `None` keeps the English text.
    fn form_number(&self, key: &str, number: i64) -> Option<String> {
        let _ = (key, number);
        None
    }
}

/// No request: no chrome. For a test and a static page.
impl Chrome for () {
    fn form_csrf(&self) -> Option<(String, String)> {
        None
    }
}

/// What a submitted body asks for (FB7, FB38).
pub enum Submitted<T: Form> {
    /// Every rule passed. Write, then answer 303.
    Good(T),
    /// A rule failed. Draw the page again from this view, with 422: it
    /// holds the text as it was typed, each field's messages and the error
    /// summary. Never rebuild it from the row or from a parse.
    Refused(FormView<T>),
    /// An add or remove button of a rows field was pressed (`_form`). No
    /// rule ran: draw the page again from this view, with 200. It holds
    /// the text as it was typed, with the row added or removed.
    Changed(FormView<T>),
}

impl<T: Form + fmt::Debug> fmt::Debug for Submitted<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Submitted::Good(value) => f.debug_tuple("Good").field(value).finish(),
            Submitted::Refused(form) => f.debug_tuple("Refused").field(form).finish(),
            Submitted::Changed(form) => f.debug_tuple("Changed").field(form).finish(),
        }
    }
}

impl<T: Form> Submitted<T> {
    fn in_request(self, request: &impl Chrome) -> Self {
        match self {
            Submitted::Good(value) => Submitted::Good(value),
            Submitted::Refused(form) => Submitted::Refused(form.in_request(request)),
            Submitted::Changed(form) => Submitted::Changed(form.in_request(request)),
        }
    }

    /// The value, or the form to draw again (refused or changed).
    fn result(self) -> Result<T, FormView<T>> {
        match self {
            Submitted::Good(value) => Ok(value),
            Submitted::Refused(form) | Submitted::Changed(form) => Err(form),
        }
    }
}

/// Read a submitted form: the value, the form refused, or the form with a
/// row added or removed.
///
/// `input` is the body as `brocanth_input::Entrance::form_input` reads it:
/// a dotted name (`address.city`, `lines.0.qty`) already a path (§4.4).
///
/// - A name that starts with `_` is the form's chrome (`_method`, `_form`,
///   the CSRF token) and is removed before zod reads the body, so a
///   `#[entry(strict)]` form still reads a body with a token in it. Any
///   other name the struct does not declare is dropped by zod's read, or
///   refused when the struct is `strict`.
/// - `_form=add:lines` or `_form=remove:lines.2` is a button of a rows
///   field: the row is added or removed and the form comes back
///   [`Submitted::Changed`], with no rule run. A `_form` that names no
///   rows field of the struct is ignored (FB58).
/// - A blank row, one whose every field holds what the row's blank form
///   draws, is dropped before zod reads the body, unless it is kept (an
///   edit row, FB56). The later rows move up, and the refused form draws
///   each row's text and its messages under the one new index (FB34).
pub fn submitted<T: Form>(input: Input) -> Submitted<T> {
    take(&(), input, None)
}

/// [`submitted`] inside a request: a form drawn again carries the
/// request's chrome (the CSRF field), so it posts again, and its words
/// are in the request's locale. What the generated `ctx.form::<T>()`
/// calls.
pub fn submitted_in<T: Form>(request: &impl Chrome, input: Input) -> Submitted<T> {
    take(request, input, None).in_request(request)
}

/// [`submitted`] under a [`Lock`] (FB32, §4.10): what the generated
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
///   Not a 403: the person must not lose the rest of the form;
/// - a locked rows field draws no button, and a `_form` that names it is
///   ignored.
///
/// The lock is not the enforcement: the write still checks the mask.
pub fn submitted_locked<T: Form>(input: Input, lock: &Lock<T>) -> Submitted<T> {
    take(&(), input, Some(lock))
}

/// [`submitted_locked`] inside a request.
pub fn submitted_locked_in<T: Form>(
    request: &impl Chrome,
    input: Input,
    lock: &Lock<T>,
) -> Submitted<T> {
    take(request, input, Some(lock)).in_request(request)
}

/// [`submitted`] as a `Result`: the value, or the form to draw again. A
/// form with an add or remove button pressed comes back as `Err` too; a
/// page with rows reads through [`submitted`], which tells the two apart.
pub fn read<T: Form>(input: Input) -> Result<T, FormView<T>> {
    submitted::<T>(input).result()
}

/// [`read`] inside a request: a refused form carries the request's chrome.
pub fn read_in<T: Form>(request: &impl Chrome, input: Input) -> Result<T, FormView<T>> {
    submitted_in::<T>(request, input).result()
}

/// [`Form::refused_after`] inside a request: the raw input, the write's
/// `(name, message)` pairs, and the request's chrome and words.
pub fn refused_after_in<'a, T: Form>(
    request: &impl Chrome,
    input: &Input,
    errors: impl IntoIterator<Item = (&'a str, impl Into<Said<'a>>)>,
) -> FormView<T> {
    refused_after_with::<T>(request, input, errors).in_request(request)
}

/// [`submitted_locked`] as a `Result`, as [`read`] is.
pub fn read_locked<T: Form>(input: Input, lock: &Lock<T>) -> Result<T, FormView<T>> {
    submitted_locked::<T>(input, lock).result()
}

/// [`read_locked`] inside a request.
pub fn read_locked_in<T: Form>(
    request: &impl Chrome,
    input: Input,
    lock: &Lock<T>,
) -> Result<T, FormView<T>> {
    submitted_locked_in::<T>(request, input, lock).result()
}

/// The read: chrome, the add or remove button, the lock, the blank rows,
/// then zod.
fn take<T: Form>(request: &dyn Chrome, input: Input, lock: Option<&Lock<T>>) -> Submitted<T> {
    let (mut input, button) = chrome(input);
    let node = T::describe();
    let object = object_of::<T>(&node);
    if let Some(button) = button.as_deref().and_then(Button::parse) {
        if press::<T>(&mut input.value, object, &button, lock) {
            let view = FormView::<T>::submitted(request, &input, Fill::CHANGED);
            return Submitted::Changed(match lock {
                Some(lock) => view.lock(lock),
                None => view,
            });
        }
    }
    let mut named: Vec<String> = Vec::new();
    if let (Some(lock), Value::Map(fields)) = (lock, &mut input.value) {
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
    drop_blank::<T>(&mut input.value, object);
    let mut read = input.clone();
    strip(&mut read.value);
    let parsed = T::parse(read);
    let Some(lock) = lock else {
        return match parsed {
            Ok(value) => Submitted::Good(value),
            Err(faults) => Submitted::Refused(refused_with::<T>(request, &input, &faults)),
        };
    };
    if named.is_empty() {
        return match parsed {
            Ok(value) => Submitted::Good(value),
            Err(faults) => {
                Submitted::Refused(refused_with::<T>(request, &input, &faults).lock(lock))
            }
        };
    }
    let mut view = match parsed {
        Ok(_) => FormView::<T>::submitted(request, &input, Fill::REFUSED),
        Err(faults) => refused_with::<T>(request, &input, &faults),
    };
    for name in &named {
        view.put(name, message::locked_in(request));
    }
    Submitted::Refused(view.lock(lock))
}

/// The body without its chrome (every top name that starts with `_`), and
/// the `_form` button's value when one was pressed.
fn chrome(mut input: Input) -> (Input, Option<String>) {
    let mut button = None;
    if let Value::Map(fields) = &mut input.value {
        fields.retain(|(name, value)| {
            if name == "_form" {
                if let Value::Text(text) = value {
                    button = Some(text.clone());
                }
            }
            !name.starts_with('_')
        });
    }
    (input, button)
}

/// Every name that starts with `_`, at every depth, removed: the markers
/// of kept rows (`lines.0._kept`). A field never starts with `_` (the
/// derive refuses one), so nothing zod reads is lost.
fn strip(value: &mut Value) {
    match value {
        Value::Map(fields) => {
            fields.retain(|(name, _)| !name.starts_with('_'));
            for (_, inner) in fields {
                strip(inner);
            }
        }
        Value::List(items) => items.iter_mut().for_each(strip),
        _ => {}
    }
}

/// An add or a remove button (FB8): `add:lines`, `remove:lines.2`.
enum Button<'b> {
    Add(&'b str),
    Remove(&'b str, usize),
}

impl<'b> Button<'b> {
    fn parse(value: &'b str) -> Option<Button<'b>> {
        if let Some(path) = value.strip_prefix("add:") {
            return Some(Button::Add(path));
        }
        let (path, at) = value.strip_prefix("remove:")?.rsplit_once('.')?;
        Some(Button::Remove(path, at.parse().ok()?))
    }

    fn path(&self) -> &'b str {
        match self {
            Button::Add(path) | Button::Remove(path, _) => path,
        }
    }
}

/// Press the button on `value`: add a blank row, or remove one. `false`
/// when it names no open rows field of `T`: the body then reads as a
/// submit.
fn press<T: Form>(
    value: &mut Value,
    object: &zod::Object,
    button: &Button<'_>,
    lock: Option<&Lock<T>>,
) -> bool {
    let steps: Vec<&str> = button.path().split('.').collect();
    if lock.is_some_and(|lock| lock.locks(steps[0])) {
        return false;
    }
    let Some(max) = rows_at(object, T::hints(), &steps) else {
        return false;
    };
    let Some(held) = value_at(value, &steps) else {
        return false;
    };
    let mut rows = match std::mem::replace(held, Value::Null) {
        Value::List(rows) => rows,
        Value::Null => Vec::new(),
        one => vec![one],
    };
    match *button {
        Button::Add(_) if rows.len() < max => rows.push(Value::Map(Vec::new())),
        Button::Remove(_, at) if at < rows.len() => {
            rows.remove(at);
        }
        _ => {}
    }
    *held = Value::List(rows);
    true
}

/// The cap of the rows field at `steps` (`lines`, `order.lines`,
/// `lines.0.parts`), or `None` when the path names no rows field.
fn rows_at(object: &zod::Object, hints: &[Hint], steps: &[&str]) -> Option<usize> {
    let (first, rest) = steps.split_first()?;
    let field = object.fields.iter().find(|f| f.name == *first)?;
    let group = hints.iter().find(|h| h.field == *first)?.group?;
    let bare = field.node.bare();
    if !group.rows {
        return rows_at(bare.object()?, group.hints, rest);
    }
    let Node::List { item, max, .. } = bare else {
        return None;
    };
    match rest.split_first() {
        None => Some(*max),
        Some((at, inner)) => {
            at.parse::<usize>().ok()?;
            rows_at(item.bare().object()?, group.hints, inner)
        }
    }
}

/// The value at `steps`, made a place when the last key is missing (a
/// rows field with no row sent).
fn value_at<'v>(value: &'v mut Value, steps: &[&str]) -> Option<&'v mut Value> {
    let Some((first, rest)) = steps.split_first() else {
        return Some(value);
    };
    match value {
        Value::Map(fields) => {
            let at = match fields.iter().position(|(k, _)| k == first) {
                Some(at) => at,
                None if rest.is_empty() => {
                    fields.push((first.to_string(), Value::Null));
                    fields.len() - 1
                }
                None => return None,
            };
            value_at(&mut fields[at].1, rest)
        }
        Value::List(items) => {
            let at: usize = first.parse().ok()?;
            value_at(items.get_mut(at)?, rest)
        }
        _ => None,
    }
}

/// Drop each blank row that is not kept, at every depth (§4.6).
fn drop_blank<T: Form>(value: &mut Value, object: &zod::Object) {
    drop_blank_in(value, object, T::hints(), std::any::type_name::<T>());
}

fn drop_blank_in(value: &mut Value, object: &zod::Object, hints: &[Hint], form: &str) {
    let Value::Map(fields) = value else {
        return;
    };
    for field in &object.fields {
        let Some(group) = hints
            .iter()
            .find(|h| h.field == field.name)
            .and_then(|h| h.group)
        else {
            continue;
        };
        let Some((_, held)) = fields.iter_mut().find(|(k, _)| k == field.name) else {
            continue;
        };
        let bare = field.node.bare();
        if !group.rows {
            if let Some(inner) = bare.object() {
                drop_blank_in(held, inner, group.hints, form);
            }
            continue;
        }
        let Node::List { item, .. } = bare else {
            continue;
        };
        let Some(inner) = item.bare().object() else {
            continue;
        };
        let Value::List(rows) = held else {
            continue;
        };
        // The row's own blank form: what an extra row draws, so a row that
        // comes back as it was drawn is a row nobody filled.
        let blank = fields_of(inner, group.hints, "", Value::Null, Fill::CHANGED, form);
        rows.retain_mut(|row| {
            drop_blank_in(row, inner, group.hints, form);
            kept(row) || !blank_row(row, &blank)
        });
    }
}

/// Whether a row carries the marker of a kept row (FB56).
fn kept(row: &Value) -> bool {
    matches!(row, Value::Map(fields)
        if fields.iter().any(|(k, v)| k == "_kept" && *v != Value::Null))
}

/// Whether `row` holds, field by field, what the blank row draws.
fn blank_row(row: &Value, blank: &[FieldView]) -> bool {
    let Value::Map(_) = row else {
        // A row that is not a map is no row a form drew: zod refuses it.
        return false;
    };
    let mut row = row.clone();
    blank.iter().all(|field| {
        let key = field.name.rsplit('.').next().unwrap_or_default();
        let held = row.take(key);
        match field.widget {
            Widget::Nested => held == Value::Null || blank_row(&held, &field.fields),
            // Its blank rows are already dropped: blank when none is left.
            Widget::Rows => {
                matches!(&held, Value::Null) || matches!(&held, Value::List(r) if r.is_empty())
            }
            _ => filled(texts(held)) == filled(field.values.clone()),
        }
    })
}

/// The texts a person typed: an empty text is no text.
fn filled(texts: Vec<String>) -> Vec<String> {
    texts.into_iter().filter(|t| !t.is_empty()).collect()
}

/// The object a form struct describes.
fn object_of<T>(node: &Node) -> &zod::Object {
    node.object().unwrap_or_else(|| {
        panic!(
            "`{}` describes no fields\nhelp: a form is a struct that derives zod::Entry",
            std::any::type_name::<T>()
        )
    })
}

/// The zod field a fault's path names, for its message: the leaf of a
/// nested struct or a row; the field itself for a path into its value
/// (`topics.1`); none for a row's own fault (`lines.1`) or a name the
/// struct does not declare.
fn zod_field<'n>(object: &'n zod::Object, steps: &[&str]) -> Option<&'n zod::Field> {
    let (first, rest) = steps.split_first()?;
    let field = object.fields.iter().find(|f| f.name == *first)?;
    if rest.is_empty() {
        return Some(field);
    }
    let bare = field.node.bare();
    if let Some(inner) = bare.object() {
        return zod_field(inner, rest);
    }
    if let Node::List { item, .. } = bare {
        if let Some(inner) = item.bare().object() {
            return zod_field(inner, &rest[1..]);
        }
    }
    Some(field)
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
    /// when the subject may not read it. A locked nested struct or rows
    /// field locks each field inside it, and its rows draw no button. The
    /// other fields keep what they hold.
    #[must_use]
    pub fn lock(mut self, lock: &Lock<T>) -> Self {
        let mut current = lock.current().clone();
        let node = T::describe();
        let object = object_of::<T>(&node);
        let form = std::any::type_name::<T>();
        let key = message::form_key::<T>();
        for field in &mut self.fields.view_mut().fields {
            if !lock.locks(&field.name) {
                continue;
            }
            let held = current.take(&field.name);
            let withheld = lock.withholds(&field.name);
            if field.widget.groups() {
                let zod = object.fields.iter().find(|f| f.name == field.name);
                let hint = T::hints().iter().find(|h| h.field == field.name);
                if let (Some(zod), Some(hint), Some(group)) =
                    (zod, hint, hint.and_then(|h| h.group))
                {
                    let errors = std::mem::take(&mut field.errors);
                    let shown = if withheld { Value::Null } else { held };
                    let drawn = grouped(
                        zod,
                        hint,
                        group,
                        field.name.clone(),
                        shown,
                        Fill::LOCKED,
                        form,
                    );
                    // The group is drawn again from the current value: it
                    // keeps the words the request gave the one it replaces.
                    let old = std::mem::replace(field, drawn);
                    let carried = Carried::of(&old, &key);
                    translate(std::slice::from_mut(field), &carried, &key, &old.words);
                    field.errors = errors;
                }
                lock_all(field, withheld);
                continue;
            }
            field.locked = true;
            field.withheld = withheld;
            field.values = if field.withheld || field.widget.secret() {
                Vec::new()
            } else {
                texts(held)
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

    /// The view of `value`, a map by wire name, in the words of `request`
    /// (English for `&()`).
    fn build(request: &dyn Chrome, value: Value, fill: Fill) -> FormView<T> {
        let node = T::describe();
        let mut fields = fields_of(
            object_of::<T>(&node),
            T::hints(),
            "",
            value,
            fill,
            std::any::type_name::<T>(),
        );
        let form = message::form_key::<T>();
        let defaults = Words::default();
        let words = Words {
            yes: message::text(request, "forms.yes", &defaults.yes),
            no: message::text(request, "forms.no", &defaults.no),
            add: message::text(request, "forms.add", &defaults.add),
            remove: message::text(request, "forms.remove", &defaults.remove),
        };
        translate(&mut fields, request, &form, &words);
        let submit = message::text(request, &format!("forms.{form}.submit"), T::SUBMIT);
        let mut view = View::new(fields, submit);
        view.summary_title = message::text(request, "forms.summary_title", &view.summary_title);
        view.error_prefix = message::text(request, "forms.error_prefix", &view.error_prefix);
        view.separator = message::text(request, "forms.separator", &view.separator);
        FormView {
            fields: T::Fields::from_view(view),
            kind: PhantomData,
        }
    }

    /// The view holding the submitted text, as it arrived.
    fn submitted(request: &dyn Chrome, input: &Input, fill: Fill) -> FormView<T> {
        FormView::build(request, input.value.clone(), fill)
    }

    /// A message on the field `path` names, or in the summary as
    /// `Path: message`.
    fn put(&mut self, path: &str, message: String) {
        let view = self.fields.view_mut();
        let steps: Vec<&str> = path.split('.').filter(|s| !s.is_empty()).collect();
        if steps.is_empty() {
            view.errors.push(message);
            return;
        }
        match place(&mut view.fields, &steps) {
            Some(field) => field.errors.push(message),
            None => view
                .errors
                .push(format!("{}{}{message}", humanize(path), view.separator)),
        }
    }
}

/// The field `steps` names among `fields`: a nested field, a row, a field
/// of a row; a path into a value (`topics.1`) stops at its field.
fn place<'v>(fields: &'v mut [FieldView], steps: &[&str]) -> Option<&'v mut FieldView> {
    let (first, rest) = steps.split_first()?;
    let field = fields
        .iter_mut()
        .find(|f| f.name.rsplit('.').next() == Some(*first))?;
    if rest.is_empty() {
        return Some(field);
    }
    match field.widget {
        Widget::Nested => place(&mut field.fields, rest),
        Widget::Rows => {
            let (at, inner) = rest.split_first()?;
            let row = field.fields.get_mut(at.parse::<usize>().ok()?)?;
            if inner.is_empty() {
                Some(row)
            } else {
                place(&mut row.fields, inner)
            }
        }
        _ => Some(field),
    }
}

/// A field's name as a catalog key: its path with the row indexes left
/// out. `lines.1.qty` is `lines.qty`; its label is
/// `forms.<form>.lines.qty.label`.
fn key_path(name: &str) -> String {
    name.split('.')
        .filter(|s| !s.is_empty() && !s.bytes().all(|b| b.is_ascii_digit()))
        .collect::<Vec<_>>()
        .join(".")
}

/// Whether a field is one row of a rows field: its legend is `{row} {n}`.
fn is_row(field: &FieldView) -> bool {
    field.widget == Widget::Nested
        && field
            .name
            .rsplit('.')
            .next()
            .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
}

/// The words of `fields` and of every field inside them in the request's
/// locale: label, help, placeholder, choices, a row's name and legend,
/// and the small words. A key the catalog lacks keeps the literal.
fn translate(fields: &mut [FieldView], request: &dyn Chrome, form: &str, words: &Words) {
    for field in fields {
        let path = key_path(&field.name);
        let key = |part: &str| format!("forms.{form}.{path}.{part}");
        field.words = words.clone();
        if !is_row(field) {
            field.label = message::text(request, &key("label"), &field.label);
        }
        field.help = field
            .help
            .take()
            .map(|help| message::text(request, &key("help"), &help));
        field.placeholder = field
            .placeholder
            .take()
            .map(|p| message::text(request, &key("placeholder"), &p));
        for choice in &mut field.choices {
            let at = key(&format!("choices.{}", choice.value));
            choice.label = message::text(request, &at, &choice.label);
        }
        if field.widget == Widget::Rows {
            field.row = message::text(request, &key("row"), &field.row);
            for (at, row) in field.fields.iter_mut().enumerate() {
                row.label = format!("{} {}", field.row, at + 1);
            }
        }
        translate(&mut field.fields, request, form, words);
    }
}

/// The words a view already holds, answered as a catalog: a locked group
/// drawn again from the current value keeps the words of the request.
struct Carried(Vec<(String, String)>);

impl Carried {
    fn of(field: &FieldView, form: &str) -> Carried {
        fn walk(field: &FieldView, form: &str, out: &mut Vec<(String, String)>) {
            let key = |part: &str| format!("forms.{form}.{}.{part}", key_path(&field.name));
            if !is_row(field) {
                out.push((key("label"), field.label.clone()));
            }
            if let Some(help) = &field.help {
                out.push((key("help"), help.clone()));
            }
            if let Some(p) = &field.placeholder {
                out.push((key("placeholder"), p.clone()));
            }
            for choice in &field.choices {
                out.push((
                    key(&format!("choices.{}", choice.value)),
                    choice.label.clone(),
                ));
            }
            if field.widget == Widget::Rows {
                out.push((key("row"), field.row.clone()));
            }
            for inner in &field.fields {
                walk(inner, form, out);
            }
        }
        let mut out = Vec::new();
        walk(field, form, &mut out);
        Carried(out)
    }
}

impl Chrome for Carried {
    fn form_csrf(&self) -> Option<(String, String)> {
        None
    }

    fn form_text(&self, key: &str) -> Option<String> {
        self.0
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, text)| text.clone())
    }
}

/// Lock a group and every field inside it.
fn lock_all(field: &mut FieldView, withheld: bool) {
    field.locked = true;
    field.withheld = withheld;
    if field.widget.secret() || withheld {
        field.values.clear();
    }
    for inner in &mut field.fields {
        lock_all(inner, withheld);
    }
}

/// How a view is filled.
#[derive(Clone, Copy)]
struct Fill {
    /// Each rows field draws its `extra` blank rows after its rows.
    extra: bool,
    /// Each row from the value is kept (an edit form).
    kept: bool,
}

impl Fill {
    /// A new form: blank rows, nothing kept.
    const BLANK: Fill = Fill {
        extra: true,
        kept: false,
    };
    /// An edit form: its rows kept, and blank rows after them.
    const EDIT: Fill = Fill {
        extra: true,
        kept: true,
    };
    /// A refused form: rows kept as they said, and blank rows again.
    const REFUSED: Fill = Fill {
        extra: true,
        kept: false,
    };
    /// A form with a row added or removed: the rows as they were sent,
    /// and no more blank ones (each press would add `extra` more).
    const CHANGED: Fill = Fill {
        extra: false,
        kept: false,
    };
    /// A locked group: the current rows, no blank one.
    const LOCKED: Fill = Fill {
        extra: false,
        kept: true,
    };
}

/// The fields of `object` holding `value` (a map by wire name), each named
/// after `prefix`.
fn fields_of(
    object: &zod::Object,
    hints: &[Hint],
    prefix: &str,
    mut value: Value,
    fill: Fill,
    form: &str,
) -> Vec<FieldView> {
    object
        .fields
        .iter()
        .map(|field| {
            let hint = hints.iter().find(|h| h.field == field.name);
            let name = if prefix.is_empty() {
                field.name.to_string()
            } else {
                format!("{prefix}.{}", field.name)
            };
            let held = value.take(field.name);
            match hint.and_then(|h| h.group.map(|g| (h, g))) {
                Some((hint, group)) => grouped(field, hint, group, name, held, fill, form),
                None => {
                    let mut view = one(field, hint, name, form);
                    if !view.widget.secret() && view.widget != Widget::File {
                        view.values = texts(held);
                    }
                    view
                }
            }
        })
        .collect()
}

/// A nested struct's or a rows field's view.
fn grouped(
    field: &zod::Field,
    hint: &Hint,
    group: Group,
    name: String,
    held: Value,
    fill: Fill,
    form: &str,
) -> FieldView {
    let bare = field.node.bare();
    let mut view = if group.rows {
        let Node::List { item, max, .. } = bare else {
            panic!(
                "`{form}`: the field `{}` has `#[form(rows)]` and is not a list\n\
                 help: rows are a `Vec` of a struct that derives zod::Entry and Form",
                field.name
            )
        };
        let Some(object) = item.bare().object() else {
            panic!(
                "`{form}`: the rows of `{}` are not structs\n\
                 help: rows are a `Vec` of a struct that derives zod::Entry and Form; \
                 a list of an enum is a group of checkboxes, with no `rows`",
                field.name
            )
        };
        let mut rows = FieldView::new(name, label_of(field), Widget::Rows);
        rows.max = (*max != usize::MAX).then_some(*max);
        rows.row = group.row.to_string();
        let items = match held {
            Value::List(items) => items,
            Value::Null => Vec::new(),
            one => vec![one],
        };
        for mut item in items {
            let marked = !matches!(item.take("_kept"), Value::Null);
            push_row(
                &mut rows,
                object,
                group,
                item,
                fill,
                fill.kept || marked,
                form,
            );
        }
        if fill.extra {
            for _ in 0..group.extra {
                if !rows.can_add() {
                    break;
                }
                push_row(&mut rows, object, group, Value::Null, fill, false, form);
            }
        }
        rows
    } else {
        let Some(object) = bare.object() else {
            panic!(
                "`{form}`: the field `{}` has `#[nested]` and is not a struct\n\
                 help: `#[nested]` is for a field whose type derives zod::Entry and Form",
                field.name
            )
        };
        let mut nested = FieldView::new(name, label_of(field), Widget::Nested);
        nested.fields = fields_of(object, group.hints, &nested.name, held, fill, form);
        nested
    };
    view.help = hint.help.map(str::to_string);
    view
}

/// One more row of `rows`, holding `item`.
fn push_row(
    rows: &mut FieldView,
    object: &zod::Object,
    group: Group,
    item: Value,
    fill: Fill,
    kept: bool,
    form: &str,
) {
    let at = rows.fields.len();
    let mut row = FieldView::new(
        format!("{}.{at}", rows.name),
        format!("{} {}", group.row, at + 1),
        Widget::Nested,
    );
    row.kept = kept;
    row.fields = fields_of(object, group.hints, &row.name, item, fill, form);
    rows.fields.push(row);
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
        // A map is a nested struct, which `fields_of` draws field by field.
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

fn label_of(field: &zod::Field) -> String {
    field
        .label
        .map_or_else(|| humanize(field.name), str::to_string)
}

fn one(field: &zod::Field, hint: Option<&Hint>, name: String, form: &str) -> FieldView {
    let bare = field.node.bare();
    let (picked, choices) = widget_of(bare, field.name, form);
    let widget = match hint.and_then(|h| h.widget) {
        Some(chosen) => {
            fits(chosen, picked, field.name, form);
            chosen
        }
        None => picked,
    };
    let mut view = FieldView::new(name, label_of(field), widget);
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
            Node::Object(_) => panic!(
                "`{form}`: the field `{name}` is a list of structs with no `rows` hint\n\
                 help: write `#[form(rows)]` on it: each item is drawn as a row"
            ),
            _ => panic!(
                "`{form}`: the field `{name}` is a list of values that are not choices\n\
                 help: a list of an enum that derives zod::Choice is a group of \
                 checkboxes; a list of structs is rows, with `#[form(rows)]`"
            ),
        },
        _ => panic!(
            "`{form}`: the field `{name}` is a nested struct with no `#[nested]`\n\
             help: write `#[nested]` on it, and derive `brocanth_forms::Form` on its type"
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

/// The rows of a `Vec` field with `#[form(rows)]`, typed: what the
/// accessor `form.lines()` returns.
///
/// ```ignore
/// for line in form.lines().rows() {
///     <Row field={line.view()}>
///         <Field field={line.qty()} />
///     </Row>
/// }
/// <AddRow field={form.lines().view()} />
/// ```
pub struct Rows<'a, T: Form> {
    field: &'a FieldView,
    kind: PhantomData<fn() -> T>,
}

impl<T: Form> Clone for Rows<'_, T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T: Form> Copy for Rows<'_, T> {}

impl<T: Form> fmt::Debug for Rows<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Rows").field(&self.field.name).finish()
    }
}

impl<'a, T: Form> Rows<'a, T> {
    /// The rows of `field`, a [`Widget::Rows`] view. The derive calls it.
    pub fn new(field: &'a FieldView) -> Self {
        Rows {
            field,
            kind: PhantomData,
        }
    }

    /// The rows field itself: its legend, its messages, the add button.
    pub fn view(&self) -> &'a FieldView {
        self.field
    }

    /// Each row, with `T`'s accessors.
    pub fn rows(&self) -> Vec<T::Part<'a>> {
        self.field.fields.iter().map(|row| T::part(row)).collect()
    }

    /// The row at `at`.
    pub fn get(&self, at: usize) -> Option<T::Part<'a>> {
        self.field.fields.get(at).map(|row| T::part(row))
    }

    /// How many rows are drawn, the blank ones included.
    pub fn len(&self) -> usize {
        self.field.fields.len()
    }

    /// Whether no row is drawn.
    pub fn is_empty(&self) -> bool {
        self.field.fields.is_empty()
    }
}
