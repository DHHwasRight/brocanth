//! The `backoffice` module, written into a project by the CLI's generator.
//!
//! Each shape is generated, checked against rustfmt, and compared with
//! `tests/golden/<name>.txt`. Bless with `BROCANTH_BLESS=1`; build and test
//! each project too with `BROCANTH_BUILD=1`.

use brocanth_backoffice::scaffold::{BackofficeService, BackofficeStandalone};
use brocanth_scaffold::{testing, Module};

const MODULES: &[&dyn Module] = &[&BackofficeService, &BackofficeStandalone];

fn generate(picks: &[&'static str]) -> Vec<(String, String)> {
    brocanth_cli::testing::generate("my-blog", picks, MODULES).unwrap_or_else(|e| panic!("{e}"))
}

fn file<'a>(files: &'a [(String, String)], path: &str) -> &'a str {
    files
        .iter()
        .find(|(p, _)| p == path)
        .map(|(_, text)| text.as_str())
        .unwrap_or_else(|| panic!("{path} is not generated"))
}

fn shape(name: &str, picks: &[&'static str]) {
    let files = generate(picks);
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

/// The admin alone and its second binary, with a config file.
#[test]
fn the_admin_and_its_second_binary() {
    shape("backoffice", &["config", "admin", "backoffice"]);
}

/// With a command line and the model layer: the second binary reads the
/// flags itself, and reaches `migrations/` from its own directory.
#[test]
fn the_second_binary_beside_a_command_line() {
    shape(
        "backoffice-commands",
        &["config", "commands", "db", "model", "admin", "backoffice"],
    );
}

/// Staff, rows under the policy and row-level security: the claim carries
/// the member of staff's grants, and the data side runs as their database
/// identity.
#[test]
fn the_second_binary_with_staff_and_row_level_security() {
    shape(
        "backoffice-staff",
        &[
            "config",
            "commands",
            "db",
            "model",
            "auth",
            "admin",
            "admin-model",
            "superuser",
            "policy",
            "rls",
            "backoffice",
        ],
    );
}

/// Tabs with a data contract: the application's wire serves each one,
/// and the backoffice binary reads it over the wire when `data_url` is
/// set. The generated test runs both halves in one process.
#[test]
fn the_tabs_cross_the_wire() {
    shape(
        "backoffice-panels",
        &[
            "config",
            "commands",
            "db",
            "admin",
            "flags",
            "jobs",
            "cache",
            "analytics",
            "backoffice",
        ],
    );
}

/// The picks of the standalone shape (docs/backoffice.md §8.9.9).
const STANDALONE: &[&str] = &[
    "config",
    "commands",
    "db",
    "model",
    "auth",
    "auth-screens",
    "rsx",
    "input",
    "middleware",
    "middleware-csrf",
    "mail",
    "flash",
    "superuser",
    "roles",
    "admin",
    "admin-model",
    "policy",
    "rls",
    "flags",
    "openapi",
    "observability",
    "observability-health",
    "docker",
    "docker-kubernetes",
    "backoffice",
    "backoffice-standalone",
];

/// The standalone backoffice binary: the application's modules compiled,
/// none of its plugins run, every row, tab and member of staff over the
/// wire. Its generated test runs both binaries in one process, and signs a
/// member of staff in over a schema of its own with
/// `BROCANTH_TEST_DATABASE_URL`.
#[test]
fn the_standalone_second_binary() {
    shape("backoffice-standalone", STANDALONE);
}

/// `mise run backoffice` works in a new project, and the binary holds no
/// secret of another section (answer 3 of docs/backoffice.md §8.9.10). The
/// task picks the environment `backoffice`: its file holds only the
/// binary's own sections, and the development application serves the wire
/// with the same secret.
#[test]
fn the_development_backoffice_reads_a_file_of_its_own() {
    use brocanth_backoffice::standalone::{refuse_foreign, OWN_SECTIONS};

    let files = generate(STANDALONE);
    let mise = file(&files, "mise.toml");
    assert!(
        mise.contains("env = { MY_BLOG_ENV = \"backoffice\" }"),
        "{mise}"
    );
    let dir = std::env::temp_dir().join(format!("brocanth-office-env-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("config")).expect("a scratch directory");
    for path in ["config/development.toml", "config/backoffice.toml"] {
        std::fs::write(dir.join(path), file(&files, path)).expect("write");
    }
    // As the binaries load them, with no variable of whoever runs this.
    let load = |env: &str| {
        brocanth_config::Loader::new("my-blog")
            .cwd(&dir)
            .root(&dir)
            .env(env)
            .env_lookup(|_| None)
            .load()
            .unwrap_or_else(|e| panic!("{env}: {e}"))
    };
    let office = load("backoffice");
    let application = load("development");
    let _ = std::fs::remove_dir_all(&dir);

    for section in office.section_names() {
        assert!(
            OWN_SECTIONS.contains(&section),
            "[{section}] in config/backoffice.toml"
        );
    }
    let secrets = [("db.url", true), ("mail.smtp_password", true)];
    refuse_foreign(&office, secrets).unwrap_or_else(|e| panic!("{e}"));
    assert!(refuse_foreign(&application, secrets).is_err());

    let backoffice = |config: &brocanth_config::Config, key: &str| {
        config
            .raw_section("backoffice")
            .and_then(|section| section.get(key))
            .cloned()
            .unwrap_or_else(|| panic!("no [backoffice] {key}"))
    };
    assert_eq!(backoffice(&application, "wire").as_bool(), Some(true));
    assert_eq!(
        backoffice(&office, "data_url").as_str(),
        Some("http://127.0.0.1:3000")
    );
    // The 403 page's sign-in link goes to the application of `mise run
    // serve`, on its own port.
    assert_eq!(
        backoffice(&office, "app_url").as_str(),
        Some("http://127.0.0.1:3000")
    );
    let secret = backoffice(&office, "service_secret");
    assert!(secret.as_str().is_some_and(|s| s.len() >= 32), "{secret:?}");
    assert_eq!(secret, backoffice(&application, "service_secret"));
}

/// The standalone form changes the second binary, the superuser's `staff`
/// and the tabs line, and the linked form keeps them as they were.
#[test]
fn the_standalone_form_is_a_choice_of_its_own() {
    let files = generate(STANDALONE);
    let bin = file(&files, "src/bin/backoffice.rs");
    assert!(
        bin.contains("plugins::backoffice_standalone::serve()"),
        "{bin}"
    );
    assert!(!bin.contains("plugins::backoffice::serve()"), "{bin}");
    let superuser = file(&files, "src/plugins/superuser/mod.rs");
    assert!(
        superuser.contains("type Provides = ProvidesContext<brocanth_auth::ResolvedStaff>;"),
        "{superuser}"
    );
    assert!(
        superuser.contains("ctx.provided::<brocanth_auth::ResolvedStaff, _>()"),
        "{superuser}"
    );
    let plugins = file(&files, "src/plugins/mod.rs");
    assert!(
        plugins.contains("config = config.remote_tabs_only();"),
        "{plugins}"
    );
    assert!(
        plugins.contains("pub mod backoffice_standalone;"),
        "{plugins}"
    );
    let manifest = file(&files, "Cargo.toml");
    assert!(manifest.contains("\"standalone\""), "{manifest}");
    let kubernetes = file(&files, "deploy/kubernetes.yaml");
    let office = kubernetes
        .split("name: my-blog-backoffice\nspec:")
        .nth(1)
        .expect("the backoffice's Deployment");
    let office = office.split("\n---").next().unwrap_or(office);
    assert!(!office.contains("OBSERVABILITY__"), "{office}");

    let linked = generate(&[
        "config",
        "commands",
        "db",
        "model",
        "auth",
        "admin",
        "superuser",
        "backoffice",
    ]);
    assert!(file(&linked, "src/bin/backoffice.rs").contains("plugins::backoffice::serve()"));
    assert!(!file(&linked, "src/plugins/superuser/mod.rs").contains("ResolvedStaff"));
    assert!(!file(&linked, "src/plugins/mod.rs").contains("remote_tabs_only"));
}

/// Without staff the standalone binary has nothing to serve, and without
/// the CSRF hook its forms would go unchecked.
#[test]
fn the_standalone_form_needs_staff_and_the_csrf_hook() {
    let without = |missing: &str| {
        let picks: Vec<&'static str> = STANDALONE
            .iter()
            .copied()
            .filter(|pick| *pick != missing)
            .collect();
        brocanth_cli::testing::generate("my-blog", &picks, MODULES).is_err()
    };
    assert!(without("superuser"), "generated without superuser");
    assert!(
        without("middleware-csrf"),
        "generated without the CSRF hook"
    );
}

/// The second binary compiles the application's own modules, each from
/// its own directory, and the manifest runs its tests once.
#[test]
fn the_second_binary_shares_the_applications_modules() {
    let files = generate(&["config", "commands", "db", "model", "admin", "backoffice"]);
    let bin = file(&files, "src/bin/backoffice.rs");
    for line in [
        "#[path = \"../app.rs\"]\nmod app;",
        "#[path = \"../commands/mod.rs\"]\nmod commands;",
        "#[path = \"../../migrations/mod.rs\"]\nmod migrations;",
        "#[path = \"../plugins/mod.rs\"]\nmod plugins;",
    ] {
        assert!(bin.contains(line), "{line} is missing:\n{bin}");
    }
    assert!(!bin.contains(brocanth_scaffold::APP_MODS), "{bin}");
    let manifest = file(&files, "Cargo.toml");
    assert!(
        manifest.contains(
            "[[bin]]\nname = \"backoffice\"\npath = \"src/bin/backoffice.rs\"\ntest = false"
        ),
        "{manifest}"
    );
    // The command line keeps `clap`, and `read_line` is there for the
    // second binary.
    let plugins = file(&files, "src/plugins/mod.rs");
    assert!(plugins.contains("pub fn flag_args("), "{plugins}");
    assert!(plugins.contains("pub fn read_line("), "{plugins}");
}

/// The admin goes on the contract through the generated
/// `plugins::admin_panels`, not through the admin's own file.
#[test]
fn the_admin_goes_on_the_contract_through_a_generated_file() {
    let files = generate(&["config", "admin", "backoffice"]);
    let plugins = file(&files, "src/plugins/mod.rs");
    assert!(
        plugins.contains("config = config.data_through(crate::plugins::backoffice::contract);"),
        "{plugins}"
    );
    assert!(!file(&files, "src/plugins/admin/mod.rs").contains("data_through"));
}

/// Which binary an application serves as is a value the binary builds it
/// with, not process-wide state: the plugin reads it from the services,
/// and neither generated file keeps a global.
#[test]
fn the_role_is_a_value_the_binary_builds_with() {
    let files = generate(&["config", "admin", "backoffice"]);
    let plugin = file(&files, "src/plugins/backoffice/mod.rs");
    let bin = file(&files, "src/bin/backoffice.rs");
    for text in [plugin, bin] {
        assert!(
            !text
                .lines()
                .any(|line| line.trim_start().starts_with("static ")
                    || line.contains("thread_local!")),
            "{text}"
        );
    }
    assert!(
        plugin.contains("crate::app::serve_with(&addr.to_string(), given())"),
        "{plugin}"
    );
    assert!(plugin.contains("lc.services().get::<Role>()"), "{plugin}");
    assert!(!plugin.contains("brocanth_backoffice::role()"), "{plugin}");
}

/// Without the admin there is nothing to serve.
#[test]
fn the_module_refuses_a_project_without_the_admin() {
    let refused = brocanth_cli::testing::generate("my-blog", &["config", "backoffice"], MODULES);
    assert!(refused.is_err(), "a backoffice with no admin was generated");
}

/// Each module of this crate holds its revision to its output
/// (`docs/module-versions.md`, MV3). `tests/revisions.toml` records the
/// revision and a fingerprint of what each one writes. After an output
/// change, bump `.revision()` and add `Upgrade::to(n, ..)`, then run
/// `BROCANTH_BLESS=1 cargo test -p brocanth-backoffice --test scaffold`.
#[test]
fn each_module_holds_its_revision_to_its_output() {
    brocanth_scaffold::testing::revisions(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/revisions.toml"),
        &brocanth_cli::testing::fingerprints(&[
            &brocanth_backoffice::scaffold::BackofficeService,
            &brocanth_backoffice::scaffold::BackofficeStandalone,
        ]),
    );
}
