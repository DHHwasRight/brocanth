//! The `table` module, written into a project by the CLI's generator,
//! checked with rustfmt and compared with a golden file.
//!
//! Bless with `BROCANTH_BLESS=1`; build each project too with
//! `BROCANTH_BUILD=1`. A built project runs its own tests: with a database
//! at its `[db] url` (`MY_BLOG_DB__URL`), they walk `/posts`; without one,
//! they print `!! SKIPPED`.
#![allow(missing_docs)]

use brocanth_scaffold::testing;
use brocanth_table::scaffold::{Tables, MIGRATION_SQL};

fn shape(name: &str, picks: &[&'static str]) -> Vec<(String, String)> {
    let files = brocanth_cli::testing::generate("my-blog", picks, &[&Tables])
        .unwrap_or_else(|e| panic!("{e}"));
    testing::assert_formatted(&files);
    testing::golden(
        format!("{}/tests/golden/{name}.txt", env!("CARGO_MANIFEST_DIR")),
        &testing::snapshot(&files),
    );
    if testing::building() {
        let built = brocanth_cli::testing::generate_for_build("my-blog", picks, &[&Tables])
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

const BASE: &[&str] = &["rsx", "db", "policy", "table"];

/// With rsx: `ctx.table`, the example page and its template, the SQL
/// migration, and the route.
#[test]
fn an_rsx_project_gets_ctx_table_and_the_posts_example() {
    let files = shape("table", BASE);
    let page = file(&files, "src/pages/tables/posts.rs");
    assert!(page.contains("state.load(ctx.db(), rule)") || page.contains(".load(ctx.db(), rule)"));
    assert!(
        page.contains("PostPolicy.list(&Visitor::anonymous())"),
        "{page}"
    );
    assert!(
        page.contains("const PATH: &str = \"/tables/posts\";"),
        "{page}"
    );
    file(&files, "src/pages/tables/posts.rsx");
    let migration = file(&files, "migrations/20260101_000001_posts.sql");
    assert!(migration.ends_with(MIGRATION_SQL), "{migration}");
    let pages = file(&files, "src/pages/mod.rs");
    assert!(pages.contains("pub fn table<'t"), "{pages}");
    assert!(pages.contains(".state(&self.path, &self.query)"), "{pages}");
    assert!(
        pages.contains("\"/tables/posts\""),
        "the route table test: {pages}"
    );
    assert!(
        !files.iter().any(|(p, _)| p == "public/dpwindow.js"),
        "no window script without rsx-htmx"
    );
    let manifest = file(&files, "Cargo.toml");
    assert!(
        manifest
            .lines()
            .any(|l| l.starts_with("brocanth-table") && l.contains("\"postgres\", \"rsx\"")),
        "{manifest}"
    );
}

/// With rsx-htmx: the same page; the components' links carry `dp-boost`,
/// which dp-swap now enhances; and the window script comes with
/// `public/dpswap.min.js`, which the layout loads on every page, so a
/// boosted visit has it too (T99, T100). No file of its own.
#[test]
fn an_htmx_project_gets_the_same_table() {
    let files = shape("table-htmx", &["rsx", "rsx-htmx", "db", "policy", "table"]);
    file(&files, "src/pages/tables/posts.rs");
    assert!(
        file(&files, "public/dpswap.min.js").ends_with(brocanth_middleware::scaffold::DP_WINDOW),
        "dp-window in the layout's script"
    );
    assert!(
        !files.iter().any(|(p, _)| p == "public/dpwindow.js"),
        "no window script of its own"
    );
    let agents = file(&files, "AGENTS.md");
    assert!(!agents.contains("dpwindow.js"), "{agents}");
    assert!(
        agents.contains("comes with `public/dpswap.min.js`"),
        "{agents}"
    );
}

/// With i18n and i18n-routing: the words come from the catalogs, and the
/// links keep the locale segment.
#[test]
fn with_i18n_routing_the_words_and_the_links_follow_the_locale() {
    let files = shape(
        "table-i18n-routing",
        &["rsx", "db", "policy", "i18n", "i18n-routing", "table"],
    );
    let page = file(&files, "src/pages/tables/posts.rs");
    assert!(page.contains(".labels(labels(locale))"), "{page}");
    assert!(
        page.contains("const PATH: &str = \"/en/tables/posts\";"),
        "{page}"
    );
    let pages = file(&files, "src/pages/mod.rs");
    assert!(
        pages.contains(".state(&self.href(&self.path), &self.query)"),
        "{pages}"
    );
    for catalog in ["locales/en.toml", "locales/fr.toml"] {
        let text = file(&files, catalog);
        assert!(text.contains("[table.posts]"), "{text}");
    }
}

/// With model: the migration is a SeaORM file.
#[test]
fn a_model_project_gets_a_seaorm_migration() {
    let files = brocanth_cli::testing::generate(
        "my-blog",
        &["rsx", "db", "model", "policy", "table"],
        &[&Tables],
    )
    .unwrap_or_else(|e| panic!("{e}"));
    testing::assert_formatted(&files);
    let migration = file(&files, "migrations/m20260101_000001_posts.rs");
    assert!(migration.contains("CREATE TABLE \"posts\""), "{migration}");
}

/// Without `rsx` or `policy` the module is refused, with the reason.
#[test]
fn table_without_rsx_or_policy_is_refused() {
    for picks in [&["db", "policy", "table"][..], &["rsx", "db", "table"][..]] {
        let wrong = brocanth_cli::testing::generate("my-blog", picks, &[&Tables])
            .expect_err("table needs rsx and policy");
        assert!(wrong.contains("rsx") || wrong.contains("policy"), "{wrong}");
    }
}

/// Each module of this crate holds its revision to its output
/// (`docs/module-versions.md`, MV3). `tests/revisions.toml` records the
/// revision and a fingerprint of what each one writes. After an output
/// change, bump `.revision()` and add `Upgrade::to(n, ..)`, then run
/// `BROCANTH_BLESS=1 cargo test -p brocanth-table --test scaffold`.
#[test]
fn each_module_holds_its_revision_to_its_output() {
    brocanth_scaffold::testing::revisions(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/revisions.toml"),
        &brocanth_cli::testing::fingerprints(&[&brocanth_table::scaffold::Tables]),
    );
}
