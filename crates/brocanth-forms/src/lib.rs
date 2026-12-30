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
//! - [`read`]: a body read into `T`, or the form to draw again with 422.
//!   [`read_in`], `Form::blank_in` and `Form::edit_in` add the request's
//!   chrome through [`Chrome`], which a generated `Ctx` implements.
//! - [`message`]: the one place a fault becomes words (English now; the
//!   i18n catalog in phase 7).
//! - `scaffold` (feature `scaffold`, off): the `forms` module of
//!   `brocanth create`, with `ctx.form::<T>()`.
//! - `views` (feature `rsx`): plain components, no class, `data-` hooks.
//! - `testing::round_trip` (feature `testing`).
//! - [`FieldErrors`], re-exported from `brocanth-input`, where it stays.
//!
//! # What it is not
//!
//! **A locked or hidden field is not a security check.** `hidden` and
//! `readonly` change the look; the person still controls the body. The
//! write checks what may change (§4.10).

#[cfg(feature = "runtime")]
pub mod message;
#[cfg(feature = "runtime")]
mod typed;
#[cfg(feature = "runtime")]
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
pub use typed::{
    humanize, read, read_in, refused_after_in, Chrome, FieldSet, Form, FormView, Hint,
};
#[cfg(feature = "runtime")]
pub use view::{id_for, ChoiceView, Control, FieldView, OptionView, SummaryItem, View, Widget};

/// The shipped components: plain semantic markup, no class, `data-` hooks.
///
/// Compiled into the binary by rsx at macro expansion. Each is a plain
/// component a project's own `.rsx` file calls:
///
/// - `AutoForm { form }`: the whole form.
/// - `Form { form, children }`: the `<form>` tag with its chrome.
/// - `ErrorSummary { form }`: the summary, the only `role="alert"`.
/// - `Fields { form }`, `Field { field }`: every field, or one.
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
