//! Typed forms: one struct gives the parse, the rules, the markup, the 422
//! re-render and the test (`docs/form-builder.md`).
//!
//! ```
//! use brocanth_forms::Form;
//! use zod::{Choice, Entry, Input};
//!
//! #[derive(Choice, Clone, Copy, PartialEq, Debug)]
//! pub enum Plan {
//!     Free,
//!     Pro,
//! }
//!
//! #[derive(Entry, Form, Debug)]
//! #[form(submit = "Create the account")]
//! pub struct Signup {
//!     #[text(min = 3, max = 16, slug)]
//!     #[label("Handle")]
//!     #[form(help = "Shown on your profile", autocomplete = "username")]
//!     pub handle: String,
//!     #[int(min = 13, max = 130)]
//!     pub age: i64,
//!     pub plan: Plan,
//!     pub newsletter: bool,
//! }
//!
//! let refused = brocanth_forms::read::<Signup>(Input::form("handle=A&age=12a&plan=pro"))
//!     .unwrap_err();
//! assert_eq!(refused.age().value(), "12a", "a refused form keeps what was typed");
//! assert!(refused.handle().is_invalid());
//! assert_eq!(refused.view().title("Sign up"), "Error: Sign up");
//! ```
//!
//! # What it is
//!
//! - [`Form`], `#[derive(Form)]`: the presentation hints of each field and
//!   one accessor per field. The rules, labels and messages stay zod's
//!   (FB2): the view reads `T::describe()`.
//! - [`FormView`] and [`View`]: the form as plain values. [`FieldView::attrs`]
//!   gives every attribute a control needs; a component library spreads
//!   them (FB4).
//! - [`submitted`]: a body read into [`Submitted`]: the value, the form to
//!   draw again with 422, or the form with a row added or removed, drawn
//!   with 200. [`read`] is the same as a `Result`. [`submitted_in`],
//!   `Form::blank_in` and `Form::edit_in` add the request's chrome through
//!   [`Chrome`], which a generated `Ctx` implements.
//! - Nested structs (`#[nested]`) and rows (`#[form(rows)]` on a `Vec` of
//!   structs): dotted names (`address.city`, `lines.0.qty`), a blank row
//!   dropped, add and remove buttons with no script (§4.4 to §4.6).
//! - [`message`]: the one place a fault becomes words, English or the
//!   request's catalog through [`Chrome::form_text`] and
//!   [`Chrome::form_number`] (phase 7).
//! - [`Lock`], [`read_locked`] and `FormView::lock`: the fields a policy's
//!   write mask refuses, drawn as an `<output>`, read from the current
//!   value and never written (FB32).
//! - `model` (feature `model`, off): `#[form(model = Entity)]`, a form over
//!   a model's columns with `from_model` and `apply` (FB11).
//! - `scaffold` (feature `scaffold`, off): the `forms` module of
//!   `brocanth create`, with `ctx.form::<T>()`.
//! - `views` (feature `rsx`): plain components, no class, `data-` hooks.
//! - feature `view` (under `runtime` and `rsx`): [`View`] and
//!   [`FieldView`] alone, with no zod and no derive. The admin builds its
//!   forms from its runtime descriptor on this side (FB12, FB63).
//! - `testing::round_trip` (feature `testing`).
//! - [`FieldErrors`], re-exported from `brocanth-input`, where it stays.
//!
//! # What it is not
//!
//! **A locked or hidden field is not a security check.** `hidden` and
//! `readonly` change the look; the person still controls the body. A
//! [`Lock`] hides a control and keeps the form from writing the field, but
//! the write still checks the mask against the columns it changes, with
//! the `Verified` witness the handler holds (§4.10).

#[cfg(feature = "runtime")]
mod lock;
#[cfg(feature = "runtime")]
pub mod message;
#[cfg(feature = "model")]
pub mod model;
#[cfg(feature = "runtime")]
mod typed;
#[cfg(feature = "view")]
mod view;

#[cfg(feature = "testing")]
pub mod testing;

#[cfg(feature = "scaffold")]
pub mod scaffold;

#[cfg(feature = "runtime")]
pub use brocanth_forms_macros::Form;
#[cfg(feature = "runtime")]
pub use brocanth_input::FieldErrors;
#[cfg(feature = "runtime")]
pub use lock::Lock;
#[cfg(feature = "runtime")]
pub use typed::{
    humanize, read, read_in, read_locked, read_locked_in, refused_after_in, submitted,
    submitted_in, submitted_locked, submitted_locked_in, Chrome, FieldSet, Form, FormView, Group,
    Hint, Rows, Submitted,
};
#[cfg(feature = "view")]
pub use view::{
    id_for, ChoiceView, Control, FieldView, OptionView, SummaryItem, View, Widget, Words,
};

/// The shipped components: plain semantic markup, no class, `data-` hooks.
///
/// Compiled into the binary by rsx at macro expansion. Each is a plain
/// component a project's own `.rsx` file calls:
///
/// - `AutoForm { form }`: the whole form.
/// - `Form { form, children }`: the `<form>` tag with its chrome.
/// - `ErrorSummary { form }`: the summary, the only `role="alert"`.
/// - `Fields { form }`, `Field { field }`: every field, or one. `Field`
///   draws a nested struct as a `<fieldset>` of its fields, and rows as a
///   `<fieldset>` of rows with their buttons.
/// - `Fieldset { field, children }`, `Row { field, children }`,
///   `AddRow { field }`: the parts of a nested struct or of rows, for a page
///   that lays the fields out itself.
/// - `Submit { form }`: the button.
///
/// Each takes `&View`; a `&FormView<T>` coerces to it.
// rsx writes a struct per component, with no doc comment on its fields.
#[cfg(feature = "rsx")]
#[allow(missing_docs, non_snake_case)]
pub mod views {
    rsx::load_dir!("src/views");
    pub use form::*;
}
