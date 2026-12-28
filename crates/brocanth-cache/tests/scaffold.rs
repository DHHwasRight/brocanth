//! The `cache` and `cache-memory` modules, written into a project by the
//! CLI's generator.
//!
//! Each shape is generated, checked against rustfmt, and compared with
//! `tests/golden/<name>.txt`. Bless with `BROCANTH_BLESS=1`; build each
//! project too with `BROCANTH_BUILD=1`.

use brocanth_cache::scaffold::{Cache, CacheMemory};
use brocanth_scaffold::testing;

/// Generates `picks`, checks it, and compares it with
/// `tests/golden/<name>.txt`.
fn shape(name: &str, picks: &[&'static str]) -> Vec<(String, String)> {
    let files = brocanth_cli::testing::generate("my-app", picks, &[&Cache, &CacheMemory])
        .unwrap_or_else(|e| panic!("{e}"));
    testing::golden(
        format!("{}/tests/golden/{name}.txt", env!("CARGO_MANIFEST_DIR")),
        &testing::snapshot(&files),
    );
    testing::assert_formatted(&files);
    if testing::building() {
        let built =
            brocanth_cli::testing::generate_for_build("my-app", picks, &[&Cache, &CacheMemory])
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
        .unwrap_or_else(|| panic!("no {path} in the project"))
}

/// The Postgres cache requires the project's pool and opens none of its
/// own. The generator does not add `db` (the front doors do), so a
/// selection without it is refused with the fix.
#[test]
fn the_cache_alone_requires_the_pool() {
    let wrong = brocanth_cli::testing::generate("my-app", &["config", "cache"], &[&Cache])
        .expect_err("refused without a pool");
    assert!(wrong.contains("`cache` requires PgPool"), "{wrong}");
    assert!(wrong.contains("db"), "{wrong}");
}

/// The cache reads the `db` pool, has no `url` of its own, and with
/// `admin` adds its tab behind `integrate.admin`.
#[test]
fn with_db_the_cache_reuses_the_pool_and_the_admin_gets_a_tab() {
    let files = shape("cache-db", &["config", "db", "cache", "admin"]);
    let plugin = file(&files, "src/plugins/cache/mod.rs");
    assert!(plugin.contains("PgCache::from_pool(db.pool().clone())"));
    assert!(plugin.contains("Sweeper::spawn"));
    assert!(file(&files, "Cargo.toml").contains("\"postgres\""));
    assert!(!plugin.contains("pub url: String"));
    assert!(!file(&files, "config/development.toml").contains("[cache]\nurl"));
    let plugins = file(&files, "src/plugins/mod.rs");
    assert!(plugins.contains("if crate::modules::cache::MODULE.integrate.admin {"));
    assert!(plugins.contains("CachePanel::late(cache)"));
}

/// `cache-memory` writes the plugin over `MemoryCache`, with no URL, and
/// `brocanth-cache` links no SQL driver.
#[test]
fn cache_memory_keeps_the_cache_in_the_process() {
    let files = shape("cache-memory", &["config", "cache", "cache-memory"]);
    let plugin = file(&files, "src/plugins/cache/mod.rs");
    assert!(plugin.contains("MemoryCache::new()"));
    assert!(!plugin.contains("url"));
    let cargo = file(&files, "Cargo.toml");
    let line = cargo
        .lines()
        .find(|l| l.starts_with("brocanth-cache "))
        .expect("a brocanth-cache line");
    assert!(!line.contains("postgres"), "{line}");
}

/// The two backends write the same file, so a project takes one.
#[test]
fn two_cache_backends_are_refused() {
    let err = brocanth_cli::testing::generate(
        "my-app",
        &["config", "cache", "cache-memory", "cache-redis"],
        &[&Cache, &CacheMemory],
    )
    .expect_err("two backends");
    assert!(err.contains("cache-memory"), "{err}");
    assert!(err.contains("cache-redis"), "{err}");
}

/// Each module of this crate holds its revision to its output
/// (`docs/module-versions.md`, MV3). `tests/revisions.toml` records the
/// revision and a fingerprint of what each one writes. After an output
/// change, bump `.revision()` and add `Upgrade::to(n, ..)`, then run
/// `BROCANTH_BLESS=1 cargo test -p brocanth-cache --test scaffold`.
#[test]
fn each_module_holds_its_revision_to_its_output() {
    brocanth_scaffold::testing::revisions(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/revisions.toml"),
        &brocanth_cli::testing::fingerprints(&[
            &brocanth_cache::scaffold::Cache,
            &brocanth_cache::scaffold::CacheMemory,
        ]),
    );
}
