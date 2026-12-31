//! The `forms` module, written into a project by the CLI's generator.
//!
//! Each shape is generated, checked against rustfmt, and compared with
//! `tests/golden/<name>.txt`. Bless with `BROCANTH_BLESS=1`; build and test
//! each project too with `BROCANTH_BUILD=1` (`mise run generated --
//! brocanth-forms`): the example page's own tests post a good form, a
//! refused one, a secret, an unknown key and the chrome.

use brocanth_forms::scaffold::Forms;
use brocanth_scaffold::{testing, Module};

const MODULES: &[&dyn Module] = &[&Forms];

fn shape(name: &str, picks: &[&'static str]) {
    let files = brocanth_cli::testing::generate("my-blog", picks, MODULES)
        .unwrap_or_else(|e| panic!("{e}"));
    testing::assert_formatted(&files);
    testing::golden(
        format!("{}/tests/golden/{name}.txt", env!("CARGO_MANIFEST_DIR")),
        &testing::snapshot(&files),
    );
    if testing::building() {
        let files = brocanth_cli::testing::generate_for_build("my-blog", picks, MODULES)
            .unwrap_or_else(|e| panic!("{e}"));
        testing::build(&files).unwrap_or_else(|e| panic!("{e}"));
    }
}

/// The least a form needs: a renderer and the entrance. No CSRF check, so
/// no token.
#[test]
fn a_form_with_rsx_and_input() {
    shape("forms", &["rsx", "input", "forms"]);
}

/// With the CSRF check and page titles: every form carries the token, a
/// post without it is a 403, and a refused page's title starts with
/// `Error: `.
#[test]
fn a_form_with_the_csrf_check_and_a_title() {
    shape(
        "forms-csrf-meta",
        &[
            "rsx",
            "input",
            "forms",
            "middleware",
            "middleware-csrf",
            "meta",
        ],
    );
}

/// With the model layer: `brocanth-forms` takes its `model` feature, so
/// `#[form(model = Entity)]` compiles in the project, and AGENTS.md says
/// how to write through a model form.
#[test]
fn a_form_with_the_model_layer() {
    shape("forms-model", &["rsx", "input", "forms", "db", "model"]);
}

/// With locale routing: the examples' tests open their pages under
/// `/en`, and a good form lands on `/en`, the locale's root, because the
/// i18n plugin rewrites the page's bare `location: /`.
#[test]
fn a_form_with_locale_routing() {
    shape(
        "forms-i18n-routing",
        &["rsx", "input", "forms", "i18n", "i18n-routing"],
    );
}

/// With translations and page titles: a form's words come from the
/// `[forms]` keys of the catalogs in the request's locale, and the
/// example's tests check a French page, its messages and its
/// `Erreur : ` title.
#[test]
fn a_form_in_french() {
    shape("forms-i18n", &["rsx", "input", "forms", "i18n", "meta"]);
}

/// Each module of this crate holds its revision to its output
/// (`docs/module-versions.md`, MV3). `tests/revisions.toml` records the
/// revision and a fingerprint of what each one writes. After an output
/// change, bump `.revision()` and add `Upgrade::to(n, ..)`, then run
/// `BROCANTH_BLESS=1 cargo test -p brocanth-forms --test scaffold`.
#[test]
fn each_module_holds_its_revision_to_its_output() {
    brocanth_scaffold::testing::revisions(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/revisions.toml"),
        &brocanth_cli::testing::fingerprints(&[&Forms]),
    );
}
