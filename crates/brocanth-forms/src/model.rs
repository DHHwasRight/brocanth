//! Model forms (FB11, FB22, `docs/form-builder.md` §4.9): feature `model`.
//!
//! `#[form(model = post::Entity)]` on a struct that derives `zod::Entry`
//! and `Form` writes two inherent methods:
//!
//! - `PostForm::from_model(&post::Model) -> PostForm`: each field from the
//!   column of the same name, for an edit form;
//! - `PostForm::apply(self, &mut post::ActiveModel, &lock)`: sets each
//!   field's column, and no other. A key the body adds (`is_admin=1`) has
//!   no field, so it never reaches a column: the struct is the list of
//!   what a form may write, the defence against mass assignment. A locked
//!   field (FB32) is not set either.
//!
//! The derive checks at compile time that each field is a column of the
//! model (`model.<field>`: rustc lists the model's fields when one is
//! missing) and that its type converts to the column's both ways (`Into`).
//!
//! The model's `#[validates]` rules run on the write, as before. A rule
//! the form and the model both need is written twice (FB22). A refused
//! write comes back beside its field through `refused_after`, with the raw
//! input:
//!
//! ```ignore
//! Err(e) if e.is_invalid() => {
//!     let errors = e.errors().expect("invalid");
//!     let form = ctx.refused_after::<PostForm>(brocanth_forms::model::messages(errors))?
//!         .lock(&lock);
//!     page(ctx, &form, 422)
//! }
//! ```

/// SeaORM, as `brocanth-model` re-exports it: the derive's code names it
/// here, so a project names one crate.
pub use brocanth_model::sea_orm;

use crate::message::Said;

/// A model's `Errors` as the `(column, message)` pairs `refused_after`
/// takes. A column the form draws gets its message beside the field; any
/// other goes to the summary as `Column: message` (FB22).
pub fn pairs(errors: &brocanth_model::Errors) -> impl Iterator<Item = (&str, &str)> {
    errors
        .iter()
        .map(|e| (e.field.as_str(), e.message.as_str()))
}

/// [`pairs`], with each rule's code and number kept, so the request's
/// catalog can translate the message (`forms.error.<code>`, FB14).
///
/// Only a rule's default message is translated (`Entry::is_default`): a
/// message the model's author wrote is drawn as written. The number is
/// the rule's length, never the length found (FB40).
pub fn messages(errors: &brocanth_model::Errors) -> impl Iterator<Item = (&str, Said<'_>)> {
    errors.iter().map(|e| {
        let said = if e.is_default() {
            Said::Rule {
                code: &e.code,
                count: e.count,
                english: &e.message,
            }
        } else {
            Said::Words(&e.message)
        };
        (e.field.as_str(), said)
    })
}
