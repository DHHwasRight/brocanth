//! The `db-embedded-backup` module, written into a project by the CLI's
//! generator.
//!
//! Each shape is generated, checked against rustfmt, and compared with
//! `tests/golden/<name>.txt`. Bless with `BROCANTH_BLESS=1`; build and test
//! each project too with `BROCANTH_BUILD=1` (`mise run generated --
//! brocanth-db-backup`).

use brocanth_db_backup::scaffold::{DbEmbeddedBackup, DbEmbeddedReplica};
use brocanth_scaffold::{testing, Module};

const MODULES: &[&dyn Module] = &[&DbEmbeddedBackup, &DbEmbeddedReplica];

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

/// The shape of §8.6: the backups on a named store, with a config file,
/// the commands, the admin's tab and the metrics. A disk store, so the generated test of `db-backups` reads
/// a real store with no network.
#[test]
fn backups_to_a_named_disk_store_with_a_config_file() {
    shape(
        "db-embedded-backup",
        &[
            "config",
            "db",
            "db-embedded-prod",
            "commands",
            "storage",
            "storage-fs",
            "storage-fs@backups",
            "db-embedded-backup",
            // The `backups` tab and the series on `/metrics`.
            "admin",
            "observability",
            "observability-metrics",
        ],
    );
}

/// The same on S3 and with no config file: the settings from flags and the
/// environment, and the bucket from `[storage.backups]`.
#[test]
fn backups_to_a_named_bucket_without_a_config_file() {
    shape(
        "db-embedded-backup-s3-flags",
        &[
            "db",
            "db-embedded-prod",
            "commands",
            "storage",
            "storage-fs",
            "storage-s3@backups",
            "db-embedded-backup",
        ],
    );
}

/// With no named store the project still builds, and the plugin and the
/// commands say how to add one.
#[test]
fn without_a_named_store_the_project_says_how_to_add_one() {
    let files = brocanth_cli::testing::generate(
        "my-blog",
        &[
            "config",
            "db",
            "db-embedded-prod",
            "commands",
            "storage",
            "storage-fs",
            "db-embedded-backup",
        ],
        MODULES,
    )
    .unwrap_or_else(|e| panic!("{e}"));
    testing::assert_formatted(&files);
    let plugin = files
        .iter()
        .find(|(path, _)| path == "src/plugins/db_embedded_backup/mod.rs")
        .map(|(_, text)| text)
        .expect("the plugin file");
    assert!(
        plugin.contains("help: run `brocanth add storage-s3@{name}`"),
        "{plugin}"
    );
}

/// The standby of phase 7 (§10): the backups on a named disk store, with
/// `db-embedded-replica` and its `db-promote` command.
#[test]
fn a_standby_fed_from_a_named_disk_store() {
    shape(
        "db-embedded-replica",
        &[
            "config",
            "db",
            "db-embedded-prod",
            "commands",
            "storage",
            "storage-fs",
            "storage-fs@backups",
            "db-embedded-backup",
            "db-embedded-replica",
        ],
    );
}

/// The manifest keeps the rules the CLI holds its own modules to.
#[test]
fn the_module_keeps_the_manifest_rules() {
    let known: Vec<&str> = brocanth_cli::testing::modules()
        .iter()
        .map(|m| m.manifest().key)
        .collect();
    for module in MODULES {
        let wrong = testing::check_module(*module, &known);
        assert!(wrong.is_empty(), "{wrong:#?}");
    }
}

/// Each module of this crate holds its revision to its output
/// (`docs/module-versions.md`, MV3). `tests/revisions.toml` records the
/// revision and a fingerprint of what each one writes. After an output
/// change, bump `.revision()` and add `Upgrade::to(n, ..)`, then run
/// `BROCANTH_BLESS=1 cargo test -p brocanth-db-backup --test scaffold`.
#[test]
fn each_module_holds_its_revision_to_its_output() {
    brocanth_scaffold::testing::revisions(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/revisions.toml"),
        &brocanth_cli::testing::fingerprints(&[
            &brocanth_db_backup::scaffold::DbEmbeddedBackup,
            &brocanth_db_backup::scaffold::DbEmbeddedReplica,
        ]),
    );
}
