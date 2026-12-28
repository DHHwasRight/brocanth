//! The `observability` modules, written into a project by the CLI's
//! generator.
//!
//! Each shape is generated, checked against rustfmt, and compared with
//! `tests/golden/<name>.txt`. Bless with `BROCANTH_BLESS=1`; build and test
//! each project too with `BROCANTH_BUILD=1`.

use brocanth_observe::scaffold::{Health, Logs, Metrics, Observe, Tracing};
use brocanth_scaffold::{testing, Module};

const MODULES: &[&dyn Module] = &[&Observe, &Logs, &Health, &Metrics, &Tracing];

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

/// Every child, the traces included, with a config file: one
/// `[observability]` section, a side listener for `/metrics`, and the
/// exporter feature.
#[test]
fn every_child_with_a_config_file() {
    shape(
        "observability-all",
        &[
            "config",
            "observability",
            "observability-logs",
            "observability-health",
            "observability-metrics",
            "observability-tracing",
        ],
    );
}

/// The probes and the metrics with no config file: the settings come from
/// flags and the environment.
#[test]
fn probes_and_metrics_without_a_config_file() {
    shape(
        "observability-flags",
        &[
            "observability",
            "observability-health",
            "observability-metrics",
        ],
    );
}

/// With the jobs module: the queue reports each run to the `Observer`, and
/// `/metrics` shows its depth.
#[test]
fn logs_and_metrics_with_jobs() {
    shape(
        "observability-jobs",
        &[
            "observability",
            "observability-logs",
            "observability-metrics",
            "jobs",
            "jobs-memory",
        ],
    );
}

/// The parent alone: a request id and a drain on SIGTERM, and a settings
/// struct with no field.
#[test]
fn the_parent_alone() {
    shape("observability-bare", &["observability"]);
}

/// Each module of this crate holds its revision to its output
/// (`docs/module-versions.md`, MV3). `tests/revisions.toml` records the
/// revision and a fingerprint of what each one writes. After an output
/// change, bump `.revision()` and add `Upgrade::to(n, ..)`, then run
/// `BROCANTH_BLESS=1 cargo test -p brocanth-observe --test scaffold`.
#[test]
fn each_module_holds_its_revision_to_its_output() {
    brocanth_scaffold::testing::revisions(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/revisions.toml"),
        &brocanth_cli::testing::fingerprints(&[
            &brocanth_observe::scaffold::Observe,
            &brocanth_observe::scaffold::Logs,
            &brocanth_observe::scaffold::Health,
            &brocanth_observe::scaffold::Metrics,
            &brocanth_observe::scaffold::Tracing,
        ]),
    );
}
