//! A misspelt field in a template is a compile error, not an empty
//! `<input>` (FB3): the accessor is a method the derive wrote. A hint the
//! derive does not know, and a reserved name, are compile errors too. So
//! is a model form's field that is not a column of the model (FB11): rustc
//! lists the model's fields.
//!
//! A field whose type does not convert to its column's fails the build
//! too (`Into`, both ways), but rustc's message lists every `From` impl the
//! dependency graph has, so its text changes with a `cargo update`. No
//! case pins it (FB51).
//!
//! One test, so one trybuild build: they share `target/tests/trybuild`
//! (the nextest group `trybuild`).

#[test]
fn a_misspelt_accessor_and_a_bad_hint_do_not_compile() {
    let t = trybuild::TestCases::new();
    t.pass("tests/ui/pass_accessor.rs");
    t.compile_fail("tests/ui/fail_misspelt_accessor.rs");
    t.compile_fail("tests/ui/fail_reserved_name.rs");
    t.compile_fail("tests/ui/fail_unknown_widget.rs");
    t.compile_fail("tests/ui/fail_model_missing_column.rs");
}
