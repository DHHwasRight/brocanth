//! The `attachments` module, written into a project by the CLI's
//! generator.
//!
//! Bless with `BROCANTH_BLESS=1`; build each project too with
//! `BROCANTH_BUILD=1`. Its own tests upload a picture through the page's
//! form and download it, against `[db] url` (`$MY_BLOG_DB__URL`), and
//! print `!! SKIPPED` without a database.

use brocanth_attachments::scaffold::Attachments;
use brocanth_scaffold::testing;

fn shape(name: &str, picks: &[&'static str]) -> Vec<(String, String)> {
    let files = brocanth_cli::testing::generate("my-blog", picks, &[&Attachments])
        .unwrap_or_else(|e| panic!("{e}"));
    testing::assert_formatted(&files);
    testing::golden(
        format!("{}/tests/golden/{name}.txt", env!("CARGO_MANIFEST_DIR")),
        &testing::snapshot(&files),
    );
    if testing::building() {
        let built = brocanth_cli::testing::generate_for_build("my-blog", picks, &[&Attachments])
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
    "middleware",
    "middleware-csrf",
    "storage",
    "storage-fs",
    "storage-routes",
    "storage-index",
    "attachments",
];

/// The plugin, the avatar page, the lift on that page, and no picture
/// helper without `image`.
#[test]
fn the_avatar_page_attaches_through_a_plain_form() {
    let files = shape("attachments", BASE);
    let plugin = file(&files, "src/plugins/attachments/mod.rs");
    assert!(
        plugin.contains("pub const AVATAR: One<Account> = One::new(\"avatar\");"),
        "{plugin}"
    );
    assert!(!plugin.contains("pub fn picture"), "{plugin}");
    let page = file(&files, "src/pages/account/avatar.rs");
    assert!(
        page.contains(".attach(&AVATAR, verified, source)"),
        "{page}"
    );
    let plugins = file(&files, "src/plugins/mod.rs");
    assert!(
        plugins.contains(".lift_on([\"/account/avatar\"])"),
        "{plugins}"
    );
    let config = file(&files, "config/development.toml");
    assert!(config.contains("[attachments]"), "{config}");
}

/// With `policy` and `rls`: the attachments table is the files index's
/// writer's alone, `schema()` takes it, and the avatar test waits for the
/// writer role (`docs/attachments.md` A16, A17).
#[test]
fn with_rls_the_table_is_the_writer_s_and_schema_takes_it() {
    let mut picks = BASE.to_vec();
    picks.extend(["policy", "rls"]);
    let files = shape("attachments-rls", &picks);
    let plugin = file(&files, "src/plugins/attachments/mod.rs");
    assert!(
        plugin.contains("Policy::writers_only(\"brocanth_attachments\", role)"),
        "{plugin}"
    );
    assert!(
        plugin.contains("crate::plugins::storage_index::writer()"),
        "{plugin}"
    );
    assert!(plugin.contains("if !writer_ready().await"), "{plugin}");
    let rls = file(&files, "src/plugins/rls/mod.rs");
    assert!(
        rls.contains(".policies(crate::plugins::attachments::db_policies(&app_user()))"),
        "{rls}"
    );
    assert!(
        rls.contains(".policies(crate::plugins::storage_index::db_policies(&app_user()))"),
        "{rls}"
    );
    let agents = file(&files, "AGENTS.md");
    assert!(agents.contains(".as_request("), "{agents}");

    // Without `rls`, none of it.
    let plain = shape("attachments", BASE);
    let plugin = file(&plain, "src/plugins/attachments/mod.rs");
    assert!(!plugin.contains("db_policies"), "{plugin}");
    assert!(!plugin.contains("writer_ready"), "{plugin}");
}

/// With `image` and `admin`: the field lists the `avatar` preset, the page
/// writes a `<picture>`, and the lift covers the admin.
#[test]
fn with_image_and_admin_the_picture_and_the_admin_lift() {
    let mut picks = BASE.to_vec();
    picks.extend(["storage-thumbnails", "image", "admin"]);
    let files = shape("attachments-image-admin", &picks);
    let plugin = file(&files, "src/plugins/attachments/mod.rs");
    assert!(plugin.contains(".variants(&[\"avatar\"])"), "{plugin}");
    assert!(plugin.contains("pub fn picture("), "{plugin}");
    let plugins = file(&files, "src/plugins/mod.rs");
    assert!(
        plugins.contains("crate::modules::admin::MODULE.mount_at"),
        "{plugins}"
    );
}

/// Each module of this crate holds its revision to its output
/// (`docs/module-versions.md`, MV3). `tests/revisions.toml` records the
/// revision and a fingerprint of what each one writes. After an output
/// change, bump `.revision()` and add `Upgrade::to(n, ..)`, then run
/// `BROCANTH_BLESS=1 cargo test -p brocanth-attachments --test scaffold`.
#[test]
fn each_module_holds_its_revision_to_its_output() {
    brocanth_scaffold::testing::revisions(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/revisions.toml"),
        &brocanth_cli::testing::fingerprints(&[&brocanth_attachments::scaffold::Attachments]),
    );
}
