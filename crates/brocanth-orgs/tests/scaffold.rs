//! The `orgs` module, written into a project by the CLI's generator.
//!
//! Bless with `BROCANTH_BLESS=1`; build each project too with
//! `BROCANTH_BUILD=1`. See `crates/brocanth-robots/tests/scaffold.rs` for
//! the pattern. A built project runs its own tests: with a database at its
//! `[db] url` (`MY_BLOG_DB__URL`), they walk the org screens; without
//! one, they print `!! SKIPPED`.
#![allow(missing_docs)]

use brocanth_orgs::scaffold::Orgs;
use brocanth_scaffold::testing;

fn shape(name: &str, picks: &[&'static str]) -> Vec<(String, String)> {
    let files = brocanth_cli::testing::generate("my-blog", picks, &[&Orgs])
        .unwrap_or_else(|e| panic!("{e}"));
    testing::assert_formatted(&files);
    testing::golden(
        format!("{}/tests/golden/{name}.txt", env!("CARGO_MANIFEST_DIR")),
        &testing::snapshot(&files),
    );
    if testing::building() {
        let built = brocanth_cli::testing::generate_for_build("my-blog", picks, &[&Orgs])
            .unwrap_or_else(|e| panic!("{e}"));
        testing::build(&built).unwrap_or_else(|e| panic!("{e}"));
    }
    files
}

fn file<'a>(files: &'a [(String, String)], path: &str) -> &'a str {
    files
        .iter()
        .find(|(p, _)| p == path)
        .map(|(_, text)| text.as_str())
        .unwrap_or_else(|| panic!("{path} is generated"))
}

const BASE: &[&str] = &[
    "config",
    "commands",
    "db",
    "auth",
    "auth-screens",
    "rsx",
    "input",
    "mail",
    "flash",
    "middleware",
    "middleware-csrf",
    "orgs",
];

/// The org screens alone: the plugin, the pages, `[orgs]`, the routes, and
/// no policy code.
#[test]
fn the_org_screens_live_under_the_account_area() {
    let files = shape("orgs", BASE);
    let plugin = file(&files, "src/plugins/orgs/mod.rs");
    assert!(
        plugin.contains("pub const ROLES: &[(&str, Level)]"),
        "{plugin}"
    );
    assert!(plugin.contains("pub async fn current("), "{plugin}");
    assert!(
        plugin.contains("\"org-invitation\""),
        "a mail sample: {plugin}"
    );
    assert!(!plugin.contains("policy!"), "{plugin}");
    let page = file(&files, "src/pages/account/orgs/[slug]/index.rs");
    assert!(page.contains(".members(&member, None)"), "{page}");
    file(&files, "src/pages/account/invitations/[token].rs");
    file(&files, "src/plugins/orgs/tests.rs");
    let config = file(&files, "config/development.toml");
    assert!(config.contains("[orgs]"), "{config}");
    assert!(config.contains("invitation_days = 7"), "{config}");
    let manifest = file(&files, "Cargo.toml");
    assert!(
        manifest.lines().any(|l| l.starts_with("brocanth-orgs")),
        "{manifest}"
    );
}

/// With policy, rls and i18n-routing: the subject carries the org, the
/// orgs tables have `#[db]` policies that `schema()` takes, the store runs
/// as the `orgs` role, and each page keeps one URL.
#[test]
fn with_policy_and_rls_the_subject_carries_the_org_and_the_database_holds_the_rules() {
    let mut picks = BASE.to_vec();
    picks.extend(["policy", "rls", "i18n", "i18n-routing"]);
    let files = shape("orgs-rls", &picks);
    let plugin = file(&files, "src/plugins/orgs/mod.rs");
    assert_eq!(plugin.matches("#[db]").count(), 3, "{plugin}");
    assert!(
        plugin.contains("org: Some(member.org.id),"),
        "the subject carries the org: {plugin}"
    );
    assert!(
        plugin.contains(".as_identity(DbIdentity::new().role(orgs().name()))"),
        "{plugin}"
    );
    assert_eq!(
        plugin
            .matches("url: crate::plugins::rls::agreement_url(),")
            .count(),
        3,
        "{plugin}"
    );
    let schema = file(&files, "src/plugins/rls/mod.rs");
    for policies in [
        "organization_policies",
        "membership_policies",
        "invitation_policies",
    ] {
        assert!(
            schema.contains(&format!(
                ".policies(crate::plugins::orgs::{policies}(&app_user()))"
            )),
            "{schema}"
        );
    }
    assert!(
        schema.contains(r#"["account_id", "admin", "account", "org"]"#),
        "{schema}"
    );
    let rules = file(&files, "src/plugins/policy/mod.rs");
    assert!(rules.contains("pub account: Option<String>,"), "{rules}");
    assert!(rules.contains("pub org: Option<i64>,"), "{rules}");
    let page = file(&files, "src/pages/account/orgs/[slug]/index.rs");
    assert!(
        page.contains("pub const LOCALIZED: bool = false;"),
        "{page}"
    );
    assert!(page.contains(".members(&member, Some(&rule))"), "{page}");
}

/// With the admin and the change history: the orgs tab reads the store as
/// the generated `store(ctx)` builds it, and each change is told to the
/// trail. No `superuser` here: nobody holds `orgs.owner`, so the tab
/// deletes nothing.
#[test]
fn with_the_admin_and_audit_the_backoffice_has_an_orgs_tab() {
    let mut picks = BASE.to_vec();
    picks.extend(["model", "admin", "audit"]);
    let files = shape("orgs-admin", &picks);
    let plugin = file(&files, "src/plugins/orgs/mod.rs");
    assert!(plugin.contains("pub fn staff("), "{plugin}");
    assert!(plugin.contains("let _ = principal;"), "{plugin}");
    assert!(
        plugin.contains("ctx.provided::<brocanth_audit::Trail, _>()"),
        "{plugin}"
    );
    assert!(
        plugin.contains(".on_delete(std::sync::Arc::new(on_delete))"),
        "{plugin}"
    );
    let panels = file(&files, "src/plugins/mod.rs");
    assert!(
        panels.contains("brocanth_orgs::admin::OrgsPanel::late(store)"),
        "{panels}"
    );
    let manifest = file(&files, "Cargo.toml");
    let line = manifest
        .lines()
        .find(|l| l.starts_with("brocanth-orgs"))
        .expect("the crate");
    assert!(
        line.contains("\"admin\"") && line.contains("\"audit\""),
        "{line}"
    );
}

/// Each module of this crate holds its revision to its output
/// (`docs/module-versions.md`, MV3). `tests/revisions.toml` records the
/// revision and a fingerprint of what each one writes. After an output
/// change, bump `.revision()` and add `Upgrade::to(n, ..)`, then run
/// `BROCANTH_BLESS=1 cargo test -p brocanth-orgs --test scaffold`.
#[test]
fn each_module_holds_its_revision_to_its_output() {
    brocanth_scaffold::testing::revisions(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/revisions.toml"),
        &brocanth_cli::testing::fingerprints(&[&brocanth_orgs::scaffold::Orgs]),
    );
}
