//! A misspelt field in a template is a compile error, not an empty
//! `<input>` (FB3): the accessor is a method the derive wrote. A hint the
//! derive does not know, and a reserved name, are compile errors too.

#[test]
fn a_misspelt_accessor_and_a_bad_hint_do_not_compile() {
    let t = trybuild::TestCases::new();
    t.pass("tests/ui/pass_accessor.rs");
    t.compile_fail("tests/ui/fail_misspelt_accessor.rs");
    t.compile_fail("tests/ui/fail_reserved_name.rs");
    t.compile_fail("tests/ui/fail_unknown_widget.rs");
}
