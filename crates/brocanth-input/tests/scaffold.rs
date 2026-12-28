//! The `input` module, written into a project by the CLI's generator.
//!
//! Each shape is generated, checked against rustfmt, and compared with
//! `tests/golden/<name>.txt`. Bless with `BROCANTH_BLESS=1`; build and test
//! each project too with `BROCANTH_BUILD=1`.

use brocanth_input::scaffold::Entry;
use brocanth_scaffold::{testing, Module};

const MODULES: &[&dyn Module] = &[&Entry];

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

/// With rsx: a refused form answers the form again, as HTML.
#[test]
fn a_refused_form_answers_html_with_rsx() {
    shape("input-rsx", &["rsx", "input"]);
}

/// With per-language URLs: `/greeting`'s links and a refused search
/// param's `help:` link keep the locale segment.
#[test]
fn search_params_keep_the_locale_with_i18n_routing() {
    shape(
        "input-i18n-routing",
        &["rsx", "input", "i18n", "i18n-routing"],
    );
}

/// With no renderer: a refused body answers its faults as JSON.
#[test]
fn a_refused_body_answers_json_without_a_renderer() {
    shape("input", &["input"]);
}

/// Each module of this crate holds its revision to its output
/// (`docs/module-versions.md`, MV3). `tests/revisions.toml` records the
/// revision and a fingerprint of what each one writes. After an output
/// change, bump `.revision()` and add `Upgrade::to(n, ..)`, then run
/// `BROCANTH_BLESS=1 cargo test -p brocanth-input --test scaffold`.
#[test]
fn each_module_holds_its_revision_to_its_output() {
    brocanth_scaffold::testing::revisions(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/revisions.toml"),
        &brocanth_cli::testing::fingerprints(&[&brocanth_input::scaffold::Entry]),
    );
}
