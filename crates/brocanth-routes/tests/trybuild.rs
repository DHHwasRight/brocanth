//! What does not compile, asserted against the compiler's own output.
//!
//! A localized helper takes the locale first (U3 in `docs/i18n-urls.md`),
//! so a link that forgets it is `error[E0061]` at the call, not a 307 in
//! production. `pages!(.., localized)` emits its helpers with the same core
//! generator, so this case covers both macros.

#[test]
fn a_link_that_forgets_the_locale_does_not_compile() {
    let t = trybuild::TestCases::new();
    t.compile_fail("tests/ui/forgot_locale.rs");
    // With a parameter, the parameter lands where the locale goes: the
    // trait's own message says so.
    t.compile_fail("tests/ui/forgot_locale_with_a_parameter.rs");
}

/// `with` takes the struct its route declared (`docs/tanstack.md`, T94):
/// a link built from another page's search params is `error[E0308]`, not
/// a URL with keys the page does not read. `pages!` emits `with` with the
/// same core generator, so this case covers both macros.
#[test]
fn a_link_with_another_pages_search_params_does_not_compile() {
    let t = trybuild::TestCases::new();
    t.compile_fail("tests/ui/search_params_of_another_page.rs");
}
