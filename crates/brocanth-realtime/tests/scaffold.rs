//! The `realtime` modules, written into a project by the CLI's generator.
//!
//! Each shape is generated, checked against rustfmt, and compared with
//! `tests/golden/<name>.txt`. Bless with `BROCANTH_BLESS=1`; build and test
//! each project too with `BROCANTH_BUILD=1`.

use brocanth_realtime::scaffold::{Realtime, Sse, WebSocket};
use brocanth_scaffold::{testing, Module};

const MODULES: &[&dyn Module] = &[&Realtime, &Sse, &WebSocket];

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

/// Both transports in one project, with a config file: two pages under
/// `/realtime`, and one broker.
#[test]
fn both_transports_share_one_broker() {
    shape(
        "realtime-both",
        &["config", "realtime", "realtime-sse", "realtime-websocket"],
    );
}

/// Server-sent events with no config file: the broker's limits come from
/// flags and the environment.
#[test]
fn server_sent_events_without_a_config_file() {
    shape("realtime-sse-flags", &["realtime", "realtime-sse"]);
}

/// Server-sent events with partial navigation: AGENTS.md says how
/// `dp-live` refetches a region on an event (docs/tanstack.md, phase 6).
#[test]
fn server_sent_events_with_partial_navigation() {
    shape(
        "realtime-sse-htmx",
        &["realtime", "realtime-sse", "rsx", "rsx-htmx"],
    );
}

/// Each module of this crate holds its revision to its output
/// (`docs/module-versions.md`, MV3). `tests/revisions.toml` records the
/// revision and a fingerprint of what each one writes. After an output
/// change, bump `.revision()` and add `Upgrade::to(n, ..)`, then run
/// `BROCANTH_BLESS=1 cargo test -p brocanth-realtime --test scaffold`.
#[test]
fn each_module_holds_its_revision_to_its_output() {
    brocanth_scaffold::testing::revisions(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/revisions.toml"),
        &brocanth_cli::testing::fingerprints(&[
            &brocanth_realtime::scaffold::Realtime,
            &brocanth_realtime::scaffold::Sse,
            &brocanth_realtime::scaffold::WebSocket,
        ]),
    );
}
