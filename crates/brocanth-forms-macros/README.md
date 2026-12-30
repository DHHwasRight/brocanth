# brocanth-forms-macros

The `#[derive(Form)]` macro. Do not depend on this crate: `brocanth-forms`
re-exports it, and the code it writes names `::brocanth_forms`.

It writes `brocanth_forms::Form` (the presentation hints and the submit
text) and `{Struct}Fields`, one accessor method per field, so a misspelt
field in a template is a compile error. See `docs/form-builder.md`.
