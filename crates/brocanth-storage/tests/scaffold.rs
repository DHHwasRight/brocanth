//! The `storage-routes` module, written into a project by the CLI's
//! generator.
//!
//! Each shape is checked by rustfmt and compared with
//! `tests/golden/<name>.txt`. Bless with `BROCANTH_BLESS=1`; build each
//! project too with `BROCANTH_BUILD=1`.

use brocanth_scaffold::testing;
use brocanth_storage::scaffold::{FileStorage, Image, ImageAvif, StorageRoutes, StorageThumbnails};

type Files = Vec<(String, String)>;

fn shape(name: &str, picks: &[&'static str]) {
    shape_with(name, picks, |_| {});
}

/// [`shape`], with `edit` applied to the files before the golden and the
/// build: what a developer changes after `create`, such as a setting.
fn shape_with(name: &str, picks: &[&'static str], edit: fn(&mut Files)) {
    let modules: [&dyn brocanth_scaffold::Module; 5] = [
        &FileStorage,
        &StorageRoutes,
        &StorageThumbnails,
        &Image,
        &ImageAvif,
    ];
    let mut files = brocanth_cli::testing::generate("my-photos", picks, &modules)
        .unwrap_or_else(|e| panic!("{e}"));
    edit(&mut files);
    testing::assert_formatted(&files);
    testing::golden(
        format!("{}/tests/golden/{name}.txt", env!("CARGO_MANIFEST_DIR")),
        &testing::snapshot(&files),
    );
    if testing::building() {
        let mut files = brocanth_cli::testing::generate_for_build("my-photos", picks, &modules)
            .unwrap_or_else(|e| panic!("{e}"));
        edit(&mut files);
        testing::build(&files).unwrap_or_else(|e| panic!("{e}"));
    }
}

/// Replaces `from` with `to` once in the file at `path`. Panics when the
/// file or the text is not there: the generator changed under the edit.
fn replace(files: &mut Files, path: &str, from: &str, to: &str) {
    let (_, text) = files
        .iter_mut()
        .find(|(p, _)| p == path)
        .unwrap_or_else(|| panic!("{path} is generated"));
    assert!(text.contains(from), "{path} has no {from:?}");
    *text = text.replacen(from, to, 1);
}

/// With a config file and the CSRF check: the settings are a section, and
/// the `lift` hook carries a plain form's token to the check.
#[test]
fn the_routes_sit_around_the_csrf_check() {
    shape(
        "storage-routes",
        &[
            "config",
            "middleware",
            "middleware-csrf",
            "storage",
            "storage-fs",
            "storage-routes",
        ],
    );
}

/// With `image-avif` and `rsx`: `avif_speed` under `[image]`, `avif` first
/// in the sample presets, and `src/components/picture.rsx`
/// (`docs/image-variants.md` phase 4).
#[test]
fn image_avif_encodes_the_presets_and_rsx_renders_a_picture() {
    shape(
        "image-avif",
        &[
            "config",
            "middleware",
            "middleware-csrf",
            "rsx",
            "storage",
            "storage-fs",
            "storage-routes",
            "storage-thumbnails",
            "image",
            "image-avif",
        ],
    );
}

/// With `image`: `[image]` (the presets and the render limits),
/// `formats` and `max_pixels` under `[storage_routes]`, and the link
/// helpers in `src/plugins/image/mod.rs`.
#[test]
fn image_lists_the_formats_and_caps_the_pixels() {
    shape(
        "image",
        &[
            "config",
            "middleware",
            "middleware-csrf",
            "storage",
            "storage-fs",
            "storage-routes",
            "storage-thumbnails",
            "image",
        ],
    );
}

/// With `image` and `commands`: `cargo run -- image-sweep` over the default
/// store and a named one, and the routes publish the variants they serve
/// (`docs/image-variants.md` phase 5).
#[test]
fn image_with_commands_sweeps_the_variants_no_route_serves() {
    shape(
        "image-sweep",
        &[
            "config",
            "commands",
            "middleware",
            "middleware-csrf",
            "storage",
            "storage-fs",
            "storage-routes",
            "storage-thumbnails",
            "image",
            "storage-fs@archive",
        ],
    );
}

/// With thumbnails: the image decoders are linked, and `thumb_sizes` lists
/// the sizes `?thumb=` may ask for.
#[test]
fn thumbnails_link_the_decoders_and_list_the_sizes() {
    shape(
        "storage-thumbnails",
        &[
            "config",
            "middleware",
            "middleware-csrf",
            "storage",
            "storage-fs",
            "storage-routes",
            "storage-thumbnails",
        ],
    );
}

/// With `db`: the objects live in Postgres, on the `db` pool.
#[test]
fn with_s3_the_objects_live_in_a_bucket() {
    shape("storage-s3", &["config", "storage", "storage-s3"]);
}

/// With a bucket and the routes: `downloads` and `signed_ttl` under
/// `[storage_routes]`, and the start check of a redirect, which reads the
/// policy of the security headers.
#[test]
fn with_s3_the_routes_may_redirect_to_a_signed_url() {
    shape(
        "storage-s3-redirect",
        &[
            "config",
            "middleware",
            "middleware-csrf",
            "middleware-security-headers",
            "storage",
            "storage-s3",
            "storage-routes",
        ],
    );
}

#[test]
fn with_gcs_the_objects_live_in_a_bucket() {
    shape("storage-gcs", &["config", "storage", "storage-gcs"]);
}

/// With Azure: the objects live in a container. No account is the
/// default, so the start stops until one is set; the project's own tests
/// still build the application.
#[test]
fn with_azure_the_objects_live_in_a_container() {
    shape("storage-azure", &["config", "storage", "storage-azure"]);
}

/// An Azure default store, a named Azure store, and the routes. Each
/// store has `downloads`, `"proxy"` by default: Azure signs a SAS with the
/// download overrides inside (D60), so either may redirect.
#[test]
fn named_azure_stores_may_redirect_their_downloads() {
    shape(
        "storage-azure-named",
        &[
            "config",
            "middleware",
            "middleware-csrf",
            "storage",
            "storage-azure",
            "storage-routes",
            "storage-azure@media",
        ],
    );
}

#[test]
fn with_db_the_objects_live_in_postgres() {
    shape("storage-db", &["config", "db", "storage", "storage-db"]);
}

/// Two named stores beside the default disk: `storage-s3@public` and
/// `storage-fs@archive` (`docs/object-storage.md` §9.1). `stores.rs` opens
/// them, `[storage.<name>]` holds their settings, and the routes answer at
/// `/files/<name>`. The project's own tests prove the stores keep their
/// bytes apart, refuse each other's tokens, and refuse one directory.
///
/// The config file then names the bucket of `public` and sets its
/// `downloads = "redirect"`, as a developer does. So the project's own
/// tests build the application through the config path of a redirect:
/// the TOML value, `named_routes`, and `FileRoutes::new`, which refuses a
/// store that cannot sign (D33). The bucket is not asked: the probe and the
/// signing check run at `serve`, which the tests do not call.
#[test]
fn named_stores_open_beside_the_default_one() {
    shape_with(
        "storage-named",
        &[
            "config",
            "middleware",
            "middleware-csrf",
            "storage",
            "storage-fs",
            "storage-routes",
            "storage-thumbnails",
            "image",
            "storage-s3@public",
            "storage-fs@archive",
        ],
        |files| {
            // Each line is the only one of its kind in the file: `public`
            // is the one cloud store, and the one with `downloads`.
            for (from, to) in [
                ("\nbucket = \"\"\n", "\nbucket = \"assets\"\n"),
                (
                    "\nendpoint = \"\"\n",
                    "\nendpoint = \"http://localhost:9000\"\n",
                ),
                ("\ndownloads = \"proxy\"\n", "\ndownloads = \"redirect\"\n"),
            ] {
                replace(files, "config/development.toml", from, to);
            }
        },
    );
}

/// Named stores with no config file: each setting is a flag, such as
/// `--storage.public.bucket`. A cloud default, and a named store of each
/// cloud.
#[test]
fn named_stores_take_their_settings_from_flags() {
    shape(
        "storage-named-flags",
        &[
            "storage",
            "storage-gcs",
            "storage-s3@public",
            "storage-gcs@media",
        ],
    );
}

/// A named Postgres store waits for the `db` pool at `before_start`. Its
/// code is checked by rustfmt here; it needs a database to run.
#[test]
fn a_named_postgres_store_is_written_in_shape() {
    let modules: [&dyn brocanth_scaffold::Module; 5] = [
        &FileStorage,
        &StorageRoutes,
        &StorageThumbnails,
        &Image,
        &ImageAvif,
    ];
    let picks = ["db", "storage", "storage-fs", "storage-db@archive"];
    let files = brocanth_cli::testing::generate("my-photos", &picks, &modules)
        .unwrap_or_else(|e| panic!("{e}"));
    testing::assert_formatted(&files);
    let stores = files
        .iter()
        .find(|(path, _)| path == "src/plugins/storage/stores.rs")
        .map(|(_, text)| text)
        .expect("stores.rs");
    assert!(stores.contains("pub(super) fn before_start("), "{stores}");
    // Two bindings on `storage-db` share its tables, so the CLI refuses
    // them before the generator runs.
    let doubled = ["db", "storage", "storage-db", "storage-db@archive"];
    let said = brocanth_cli::testing::generate("my-photos", &doubled, &modules).unwrap_err();
    assert!(said.contains("backs 2 bindings"), "{said}");
}

/// Without a config file: the settings are literals and flags.
#[test]
fn the_routes_work_without_a_config_file() {
    shape(
        "storage-routes-no-config",
        &[
            "middleware",
            "middleware-csrf",
            "storage",
            "storage-fs",
            "storage-routes",
        ],
    );
}

/// With `i18n-routing`, the routes moved in src/modules/storage_routes.rs
/// keep no locale segment, and nothing else is edited. The `i18n`
/// registration reads the module file (docs/module-config.md §9). The
/// project's own storage tests ask at the moved path: a locale redirect
/// would answer 307 where they want 403.
#[test]
fn a_moved_path_keeps_no_locale_segment_with_no_other_edit() {
    let picks = [
        "config",
        "rsx",
        "i18n",
        "i18n-routing",
        "middleware",
        "middleware-csrf",
        "storage",
        "storage-fs",
        "storage-routes",
    ];
    let modules: [&dyn brocanth_scaffold::Module; 5] = [
        &FileStorage,
        &StorageRoutes,
        &StorageThumbnails,
        &Image,
        &ImageAvif,
    ];
    let files = brocanth_cli::testing::generate("my-photos", &picks, &modules)
        .unwrap_or_else(|e| panic!("{e}"));
    let file = |path: &str| -> String {
        files
            .iter()
            .find(|(p, _)| p == path)
            .map(|(_, text)| text.clone())
            .unwrap_or_else(|| panic!("{path} is generated"))
    };
    assert!(
        file("src/plugins/mod.rs")
            .contains(".keep_unprefixed(crate::modules::storage_routes::MODULE.path)"),
        "the i18n registration reads the path from the module file"
    );
    let unprefixed = file("config/development.toml")
        .lines()
        .find(|line| line.starts_with("unprefixed = "))
        .expect("[i18n] unprefixed")
        .to_string();
    assert!(
        !unprefixed.contains("/files"),
        "the path is not copied into a setting: {unprefixed}"
    );
    if !testing::building() {
        return;
    }
    let mut files = brocanth_cli::testing::generate_for_build("my-photos", &picks, &modules)
        .unwrap_or_else(|e| panic!("{e}"));
    let (_, module) = files
        .iter_mut()
        .find(|(p, _)| p == "src/modules/storage_routes.rs")
        .expect("the module file");
    let moved = module.replace("path: \"/files\"", "path: \"/uploads\"");
    assert_ne!(*module, moved, "the module file names the default path");
    *module = moved;
    testing::build(&files).unwrap_or_else(|e| panic!("{e}"));
}

/// Each module of this crate holds its revision to its output
/// (`docs/module-versions.md`, MV3). `tests/revisions.toml` records the
/// revision and a fingerprint of what each one writes. After an output
/// change, bump `.revision()` and add `Upgrade::to(n, ..)`, then run
/// `BROCANTH_BLESS=1 cargo test -p brocanth-storage --test scaffold`.
#[test]
fn each_module_holds_its_revision_to_its_output() {
    brocanth_scaffold::testing::revisions(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/revisions.toml"),
        &brocanth_cli::testing::fingerprints(&[
            &brocanth_storage::scaffold::FileStorage,
            &brocanth_storage::scaffold::StorageFs,
            &brocanth_storage::scaffold::StorageDb,
            &brocanth_storage::scaffold::StorageS3,
            &brocanth_storage::scaffold::StorageGcs,
            &brocanth_storage::scaffold::StorageAzure,
            &brocanth_storage::scaffold::StorageRoutes,
            &brocanth_storage::scaffold::StorageThumbnails,
            &brocanth_storage::scaffold::Image,
            &brocanth_storage::scaffold::ImageAvif,
            &brocanth_storage::scaffold::StorageIndex,
        ]),
    );
}
