//! The `errors` module, written into a project by the CLI's generator.
//!
//! Each shape is generated, checked with rustfmt, and compared with
//! `tests/golden/<name>.txt`. Bless with `BROCANTH_BLESS=1`; build each
//! project too with `BROCANTH_BUILD=1`.

use brocanth_errors::scaffold::{ErrorPages, Tracking};
use brocanth_scaffold::testing;

fn shape(name: &str, picks: &[&'static str]) {
    let files = brocanth_cli::testing::generate("my-blog", picks, &[&ErrorPages, &Tracking])
        .unwrap_or_else(|e| panic!("{e}"));
    testing::assert_formatted(&files);
    testing::golden(
        format!("{}/tests/golden/{name}.txt", env!("CARGO_MANIFEST_DIR")),
        &testing::snapshot(&files),
    );
    if testing::building() {
        let files =
            brocanth_cli::testing::generate_for_build("my-blog", picks, &[&ErrorPages, &Tracking])
                .unwrap_or_else(|e| panic!("{e}"));
        testing::build(&files).unwrap_or_else(|e| panic!("{e}"));
    }
}

/// With templates: `not-found.rsx` and `error.rsx` inside the layouts, and
/// the setting in the config file.
#[test]
fn a_project_with_templates_answers_its_own_error_pages() {
    shape("errors", &["config", "rsx", "errors"]);
}

/// Without templates or a config file: the plain page, and the setting as
/// a flag.
#[test]
fn a_project_without_templates_answers_the_plain_page() {
    shape("errors-plain", &["errors"]);
}

/// With error tracking: the reporter, its settings in the config file, and
/// a test that posts a 500 and a panic to a fake endpoint, and no 404.
#[test]
fn a_project_with_error_tracking_reports_to_an_endpoint() {
    shape(
        "errors-tracking",
        &["config", "rsx", "errors", "errors-tracking"],
    );
}

/// Each module of this crate holds its revision to its output
/// (`docs/module-versions.md`, MV3). `tests/revisions.toml` records the
/// revision and a fingerprint of what each one writes. After an output
/// change, bump `.revision()` and add `Upgrade::to(n, ..)`, then run
/// `BROCANTH_BLESS=1 cargo test -p brocanth-errors --test scaffold`.
#[test]
fn each_module_holds_its_revision_to_its_output() {
    brocanth_scaffold::testing::revisions(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/revisions.toml"),
        &brocanth_cli::testing::fingerprints(&[
            &brocanth_errors::scaffold::ErrorPages,
            &brocanth_errors::scaffold::Tracking,
        ]),
    );
}
