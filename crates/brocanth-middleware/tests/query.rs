//! `assets/dpquery.js`, and the dp-swap release it rides on, in a real
//! browser.
//!
//! A refetch on focus, an interval that pauses in a hidden tab, a region
//! that holds the user's focus, a viewport: none of it exists in a stub
//! DOM. These cases run in headless Chrome, on one page with dp-swap (the
//! vendored build), `dpmutate.js`, `dpmorph.js`, `dpquery.js` and
//! `tests/query/query.test.js`. The harness is `tests/morph/chrome.rs`,
//! which skips the cases without Chrome (M8, M12).

#[path = "morph/chrome.rs"]
mod chrome;

use std::path::Path;

use brocanth_middleware::dp::{MORPH, QUERY, SCRIPT};

const CASES: &str = include_str!("query/query.test.js");

/// The vendored dp-swap build the generator writes. Read, not linked: the
/// file belongs to the CLI.
fn dpswap() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../brocanth-cli/vendor/dpswap.min.js");
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

#[test]
fn the_script_can_go_inline_and_only_runs_once_per_page() {
    assert!(!QUERY.contains("</script"), "inline in a <script> as it is");
    assert!(
        QUERY.contains("if (!doc || g.dpquery) return;"),
        "the double-load guard"
    );
    assert!(
        SCRIPT.contains(r#"header("DP-Invalidate")"#),
        "dp-mutate reads the header"
    );
}

#[test]
fn the_vendored_dp_swap_carries_the_release_dp_query_needs() {
    let js = dpswap();
    for (needle, what) in [
        ("dp:oobSwap", "the out-of-band event (E4)"),
        ("prefetchTtl", "the prefetch age (E7)"),
    ] {
        assert!(
            js.contains(needle),
            "{what}: `{needle}` is not in the build"
        );
    }
}

#[test]
fn a_browser_runs_every_case() {
    let Some(chrome) = chrome::find() else { return };
    let page = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"></head><body>\
         <div id=\"stage\"></div><pre id=\"results\"></pre>\
         <script>{}</script><script>{SCRIPT}</script><script>{MORPH}</script>\
         <script>{QUERY}</script><script>{CASES}</script></body></html>",
        dpswap()
    );
    chrome::run_cases(&chrome, "query", &page, 27);
}
