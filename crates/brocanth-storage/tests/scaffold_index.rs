//! The `storage-index` module, written into a project by the CLI's
//! generator (`docs/object-storage.md` §10.5).
//!
//! The shape is checked by rustfmt and compared with
//! `tests/golden/storage-index.txt`. Bless with `BROCANTH_BLESS=1`; build
//! the project too with `BROCANTH_BUILD=1`.

use brocanth_scaffold::testing;

/// The shape §10.6 names: the backoffice, `policy`, `rls`, `commands`, and
/// one named store beside the default disk.
const PICKS: &[&str] = &[
    "config",
    "db",
    "auth",
    "superuser",
    "policy",
    "rls",
    "commands",
    "admin",
    "backoffice",
    "middleware",
    "middleware-csrf",
    "storage",
    "storage-fs",
    "storage-routes",
    "storage-thumbnails",
    "storage-index",
    "storage-s3@public",
];

fn file<'a>(files: &'a [(String, String)], path: &str) -> &'a str {
    files
        .iter()
        .find(|(p, _)| p == path)
        .map(|(_, text)| text.as_str())
        .unwrap_or_else(|| panic!("{path} is generated"))
}

#[test]
fn the_index_wraps_each_store_and_each_store_has_a_tab() {
    let files =
        brocanth_cli::testing::generate("my-files", PICKS, &[]).unwrap_or_else(|e| panic!("{e}"));
    testing::assert_formatted(&files);
    testing::golden(
        format!(
            "{}/tests/golden/storage-index.txt",
            env!("CARGO_MANIFEST_DIR")
        ),
        &testing::snapshot(&files),
    );
    let storage = file(&files, "src/plugins/storage/mod.rs");
    assert!(
        storage.contains("index.wrap(\"default\", store,"),
        "{storage}"
    );
    assert!(
        storage.contains("let named = named.indexed(&index);"),
        "{storage}"
    );
    let stores = file(&files, "src/plugins/storage/stores.rs");
    assert!(
        stores.contains("self.public.index_in(\"public\", index);"),
        "{stores}"
    );
    let panels = file(&files, "src/plugins/mod.rs");
    assert!(panels.contains("let store = \"default\";"), "{panels}");
    assert!(panels.contains("let store = \"public\";"), "{panels}");
    let rls = file(&files, "src/plugins/rls/mod.rs");
    assert!(
        rls.contains(".policies(crate::plugins::storage_index::db_policies(&app_user()))"),
        "{rls}"
    );
    let routes = file(&files, "src/plugins/storage_routes/mod.rs");
    assert!(
        routes.contains("let guard = uploader.guard(Guard);"),
        "{routes}"
    );
    assert!(routes.contains("uploader.guard(GuardPublic)"), "{routes}");
    let plugin = file(&files, "src/plugins/storage_index/mod.rs");
    assert!(plugin.contains("Privilege::Anonymous"), "{plugin}");
    file(&files, "src/commands/storage_reconcile.rs");
    if testing::building() {
        let files = brocanth_cli::testing::generate_for_build("my-files", PICKS, &[])
            .unwrap_or_else(|e| panic!("{e}"));
        testing::build(&files).unwrap_or_else(|e| panic!("{e}"));
    }
}

/// With two disk stores, the project's test stores a file in each, and the
/// index writes a row for each. Without a database it says `!! SKIPPED`.
#[test]
fn the_test_of_two_indexed_disk_stores_needs_the_database() {
    let picks = [
        "db",
        "storage",
        "storage-fs",
        "storage-fs@archive",
        "storage-index",
    ];
    let files =
        brocanth_cli::testing::generate("my-files", &picks, &[]).unwrap_or_else(|e| panic!("{e}"));
    testing::assert_formatted(&files);
    let stores = file(&files, "src/plugins/storage/stores.rs");
    assert!(
        stores.contains(
            "async fn two_stores_keep_their_bytes_apart() {\n        if !database() {\n            return;\n        }\n"
        ),
        "{stores}"
    );
    assert!(stores.contains("    fn database() -> bool {\n"), "{stores}");
    if testing::building() {
        let files = brocanth_cli::testing::generate_for_build("my-files", &picks, &[])
            .unwrap_or_else(|e| panic!("{e}"));
        testing::build(&files).unwrap_or_else(|e| panic!("{e}"));
    }
}

/// Without `policy`, the tab grant is the whole rule: no `FilePolicy`, no
/// scope, and the index writes as the login role. Without `auth`, the
/// guard names no uploader.
#[test]
fn without_policy_the_tab_grant_is_the_whole_rule() {
    let picks = [
        "config",
        "db",
        "admin",
        "middleware",
        "middleware-csrf",
        "storage",
        "storage-fs",
        "storage-routes",
        "storage-index",
    ];
    let files =
        brocanth_cli::testing::generate("my-files", &picks, &[]).unwrap_or_else(|e| panic!("{e}"));
    testing::assert_formatted(&files);
    let plugin = file(&files, "src/plugins/storage_index/mod.rs");
    assert!(!plugin.contains("FilePolicy"), "{plugin}");
    assert!(!plugin.contains("as_writer"), "{plugin}");
    assert!(plugin.contains("pub fn tab("), "{plugin}");
    assert!(plugin.contains("pub struct Uploader;"), "{plugin}");
    let routes = file(&files, "src/plugins/storage_routes/mod.rs");
    assert!(routes.contains("Dedupe(self.settings.dedupe)"), "{routes}");
    if testing::building() {
        let files = brocanth_cli::testing::generate_for_build("my-files", &picks, &[])
            .unwrap_or_else(|e| panic!("{e}"));
        testing::build(&files).unwrap_or_else(|e| panic!("{e}"));
    }
}

/// The index needs the `db` pool: asked without it, the generator names
/// it, and `brocanth create` adds it (the `PgPool` rule).
#[test]
fn the_index_needs_the_database() {
    let said = brocanth_cli::testing::generate(
        "my-files",
        &["storage", "storage-fs", "storage-index"],
        &[],
    )
    .expect_err("no pool");
    assert!(said.contains("`storage-index` requires PgPool"), "{said}");
    let files = brocanth_cli::testing::generate(
        "my-files",
        &["db", "storage", "storage-fs", "storage-index"],
        &[],
    )
    .unwrap_or_else(|e| panic!("{e}"));
    let cargo = file(&files, "Cargo.toml");
    assert!(cargo.contains("\"index\""), "{cargo}");
}
