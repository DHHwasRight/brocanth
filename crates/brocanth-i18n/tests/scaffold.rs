//! The `i18n` modules, written into a project by the CLI's generator.
//!
//! Each shape is generated, checked against rustfmt, and compared with
//! `tests/golden/<name>.txt`. Bless with `BROCANTH_BLESS=1`; build and test
//! each project too with `BROCANTH_BUILD=1`.

use brocanth_i18n::scaffold::{I18n, I18nRouting};
use brocanth_scaffold::{testing, Module};

const MODULES: &[&dyn Module] = &[&I18n, &I18nRouting];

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

/// One URL per locale beside the admin and the file routes, with a config
/// file and rsx: the `[i18n]` section, `.with_paths(true)`, and both routes
/// kept unprefixed, read from their module files.
#[test]
fn locale_paths_keep_other_modules_routes_unprefixed() {
    shape(
        "i18n-routing-modules",
        &[
            "config",
            "rsx",
            "admin",
            "middleware",
            "middleware-csrf",
            "storage",
            "storage-fs",
            "storage-routes",
            "i18n",
            "i18n-routing",
        ],
    );
}

/// One URL per locale with every module it meets (docs/i18n-urls.md §6):
/// the head's alternates, the sitemap, dp-swap layers under the segment,
/// the account screens that keep one URL, the CSRF token on a post, and
/// the cache. Its own tests check that no link on a page costs a
/// redirect, that `<html lang>` follows the locale, and that a redirect
/// after a post keeps it.
#[test]
fn locale_paths_with_every_module_they_meet() {
    shape(
        "i18n-routing-full",
        &[
            "config",
            "rsx",
            "rsx-htmx",
            "i18n",
            "i18n-routing",
            "meta",
            "robots",
            "sitemap",
            "auth",
            "auth-screens",
            "auth-mfa",
            "auth-api-tokens",
            "input",
            "mail",
            "flash",
            "middleware",
            "middleware-csrf",
            "cache",
            "cache-memory",
        ],
    );
}

/// With jt, the consent banner and no config file: the banner's keys in
/// the catalogs, the jt section of AGENTS.md, and the settings from flags.
#[test]
fn jt_and_the_consent_banner_without_a_config_file() {
    shape("i18n-jt-gtag-flags", &["jt", "gtag", "i18n"]);
}

/// Each module of this crate holds its revision to its output
/// (`docs/module-versions.md`, MV3). `tests/revisions.toml` records the
/// revision and a fingerprint of what each one writes. After an output
/// change, bump `.revision()` and add `Upgrade::to(n, ..)`, then run
/// `BROCANTH_BLESS=1 cargo test -p brocanth-i18n --test scaffold`.
#[test]
fn each_module_holds_its_revision_to_its_output() {
    brocanth_scaffold::testing::revisions(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/revisions.toml"),
        &brocanth_cli::testing::fingerprints(&[
            &brocanth_i18n::scaffold::I18n,
            &brocanth_i18n::scaffold::I18nRouting,
        ]),
    );
}
