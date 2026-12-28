//! The `jobs` modules, written into a project by the CLI's generator.
//!
//! Each shape is generated, checked against rustfmt, and compared with
//! `tests/golden/<name>.txt`. Bless with `BROCANTH_BLESS=1`; build and test
//! each project too with `BROCANTH_BUILD=1`.

use brocanth_jobs::scaffold::{Jobs, JobsMemory};
use brocanth_scaffold::{testing, Module};

const MODULES: &[&dyn Module] = &[&Jobs, &JobsMemory];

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

/// The queue with no config file: its settings come from flags and the
/// environment.
#[test]
fn the_queue_without_a_config_file() {
    shape("jobs-flags", &["db", "jobs"]);
}

/// The queue on the `db` pool, with a command line and no admin: no `url`
/// in `[jobs]`, and no jobs tab.
#[test]
fn the_queue_on_the_pool_with_a_command_line() {
    shape("jobs-db-commands", &["config", "db", "jobs", "commands"]);
}

/// Each module of this crate holds its revision to its output
/// (`docs/module-versions.md`, MV3). `tests/revisions.toml` records the
/// revision and a fingerprint of what each one writes. After an output
/// change, bump `.revision()` and add `Upgrade::to(n, ..)`, then run
/// `BROCANTH_BLESS=1 cargo test -p brocanth-jobs --test scaffold`.
#[test]
fn each_module_holds_its_revision_to_its_output() {
    brocanth_scaffold::testing::revisions(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/revisions.toml"),
        &brocanth_cli::testing::fingerprints(&[
            &brocanth_jobs::scaffold::Jobs,
            &brocanth_jobs::scaffold::JobsMemory,
        ]),
    );
}
