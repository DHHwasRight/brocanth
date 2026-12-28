//! The `admin` modules, written into a project by the CLI's generator.
//!
//! Each shape is generated, checked against rustfmt, and compared with
//! `tests/golden/<name>.txt`. Bless with `BROCANTH_BLESS=1`; build and test
//! each project too with `BROCANTH_BUILD=1`.

use brocanth_admin::scaffold::{Backoffice, BackofficeActions, BackofficeModels};
use brocanth_scaffold::{testing, Module};

const MODULES: &[&dyn Module] = &[&Backoffice, &BackofficeActions, &BackofficeModels];

fn shape(name: &str, picks: &[&'static str]) {
    let files = brocanth_cli::testing::generate("my-blog", picks, MODULES)
        .unwrap_or_else(|e| panic!("{e}"));
    testing::assert_formatted(&files);
    // The admin reads its settings on the request: nothing is process-wide.
    let (_, plugin) = files
        .iter()
        .find(|(path, _)| path == "src/plugins/admin/mod.rs")
        .expect("the admin's file");
    assert!(
        !plugin.lines().any(|line| line.starts_with("static ")),
        "{plugin}"
    );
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

/// The admin over the model layer, with its bulk actions and a config
/// file: one line per entity, and "Delete selected" on each list.
#[test]
fn the_admin_over_the_models_with_actions() {
    shape(
        "admin-model",
        &[
            "config",
            "db",
            "model",
            "admin",
            "admin-model",
            "admin-actions",
        ],
    );
}

/// The admin alone, with a config file and nothing to list: the locked
/// door and its settings.
#[test]
fn the_admin_alone_with_a_config_file() {
    shape("admin-config", &["config", "admin"]);
}

/// The route table test reads the admin's `mount_at` and copies no path
/// (docs/module-config.md §9). So a move is one edit, in
/// src/modules/admin.rs, and `BROCANTH_BUILD=1` builds and tests the
/// moved project. `/zz-staff` sorts after `/users/{id}`, where `/admin`
/// does not, so the test also proves that the list is sorted at run time.
#[test]
fn a_moved_admin_passes_the_route_table_test_with_no_other_edit() {
    let picks = ["config", "admin"];
    let files = brocanth_cli::testing::generate("my-blog", &picks, MODULES)
        .unwrap_or_else(|e| panic!("{e}"));
    let (_, pages) = files
        .iter()
        .find(|(path, _)| path == "src/pages/mod.rs")
        .expect("src/pages/mod.rs is generated");
    assert!(
        pages.contains("crate::modules::admin::MODULE.mount_at.to_string()"),
        "{pages}"
    );
    assert!(!pages.contains("\"/admin"), "{pages}");
    if testing::building() {
        let mut files = brocanth_cli::testing::generate_for_build("my-blog", &picks, MODULES)
            .unwrap_or_else(|e| panic!("{e}"));
        brocanth_cli::testing::move_admin(&mut files, "/zz-staff")
            .unwrap_or_else(|e| panic!("{e}"));
        testing::build(&files).unwrap_or_else(|e| panic!("{e}"));
    }
}

/// With `superuser`, the admin names who made each write, so the journal
/// and the change history are not anonymous. Without it there is nobody to
/// name.
#[test]
fn with_superuser_the_admin_labels_each_write_with_the_staff_member() {
    let admin_file = |picks: &[&'static str]| {
        let files =
            brocanth_cli::testing::generate("my-blog", picks, brocanth_cli::testing::modules())
                .unwrap_or_else(|e| panic!("{e}"));
        files
            .into_iter()
            .find(|(path, _)| path == "src/plugins/admin/mod.rs")
            .map(|(_, text)| text)
            .expect("src/plugins/admin/mod.rs is generated")
    };
    let staffed = admin_file(&["config", "db", "auth", "superuser", "admin"]);
    assert!(
        staffed.contains("config = config.user_label(|principal| {")
            && staffed.contains("principal.downcast::<brocanth_auth::Staff>()"),
        "{staffed}"
    );
    let alone = admin_file(&["config", "admin"]);
    assert!(!alone.contains("user_label"), "{alone}");
}

/// Each module of this crate holds its revision to its output
/// (`docs/module-versions.md`, MV3). `tests/revisions.toml` records the
/// revision and a fingerprint of what each one writes. After an output
/// change, bump `.revision()` and add `Upgrade::to(n, ..)`, then run
/// `BROCANTH_BLESS=1 cargo test -p brocanth-admin --test scaffold`.
#[test]
fn each_module_holds_its_revision_to_its_output() {
    brocanth_scaffold::testing::revisions(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/revisions.toml"),
        &brocanth_cli::testing::fingerprints(&[
            &brocanth_admin::scaffold::Backoffice,
            &brocanth_admin::scaffold::BackofficeModels,
            &brocanth_admin::scaffold::BackofficeActions,
        ]),
    );
}
