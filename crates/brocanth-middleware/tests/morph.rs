//! `assets/dpmorph.js`, in a real browser.
//!
//! What a morph keeps is browser state: focus, the caret, a typed value, an
//! open `<details>`, a scroll position. A stub DOM has none of it, so these
//! cases run in headless Chrome: one page with dp-swap (the vendored
//! build), `dpmutate.js`, `dpmorph.js` and `tests/morph/morph.test.js`,
//! loaded from a file, its DOM dumped once the cases are done.
//! `tests/morph/chrome.rs` finds Chrome, and skips the cases without one.

#[path = "morph/chrome.rs"]
mod chrome;

use std::path::Path;

use brocanth_middleware::dp::{MORPH, SCRIPT};

const CASES: &str = include_str!("morph/morph.test.js");

/// The vendored dp-swap build the generator writes. Read, not linked: the
/// file belongs to the CLI.
fn dpswap() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../brocanth-cli/vendor/dpswap.min.js");
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

#[test]
fn the_script_can_go_inline_and_only_runs_once_per_page() {
    assert!(!MORPH.contains("</script"), "inline in a <script> as it is");
    assert!(
        MORPH.contains("if (!doc || g.dpmorph) return;"),
        "the double-load guard"
    );
    assert!(
        SCRIPT.contains("g.dpmorph.morph(target, content)"),
        "dp-mutate morphs through it"
    );
    assert!(
        SCRIPT.contains("g.dpmorph?.outOfBand?.(fragment);\n    s.applyOutOfBand(doc, fragment);"),
        "dp-mutate takes the out-of-band morphs before dp-swap sees them"
    );
}

#[test]
fn a_browser_runs_every_case() {
    let Some(chrome) = chrome::find() else { return };
    let page = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"></head><body>\
         <div id=\"stage\"></div><pre id=\"results\"></pre>\
         <script>{}</script><script>{SCRIPT}</script><script>{MORPH}</script>\
         <script>{CASES}</script></body></html>",
        dpswap()
    );
    chrome::run_cases(&chrome, "morph", &page, 20);
}
