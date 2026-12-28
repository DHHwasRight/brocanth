//! `assets/dpwindow.js`, and the "load more" row dp-swap drives, in a real
//! browser.
//!
//! Scrolling, an element's box, an observer that fires when a row comes
//! into view, focus: none of it exists in a stub DOM. These cases run in
//! headless Chrome: one page with dp-swap (the vendored build),
//! `dpwindow.js` and `tests/window/window.test.js`, and one with dp-swap
//! and `tests/window/more.test.js`. Under virtual time a script's scroll
//! sends no `scroll` event, so the cases send it, as `query.test.js` does;
//! and when dp-swap's observer reports depends on when Chrome draws a
//! frame, so "load more" runs without it (dp-swap then reveals at once).
//! The harness is
//! `tests/morph/chrome.rs`, which skips the cases without Chrome (M8, M12).

#[path = "morph/chrome.rs"]
mod chrome;

use std::path::Path;

use brocanth_middleware::dp::WINDOW;

const CASES: &str = include_str!("window/window.test.js");
const MORE: &str = include_str!("window/more.test.js");

/// The vendored dp-swap build the generator writes. Read, not linked: the
/// file belongs to the CLI.
fn dpswap() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../brocanth-cli/vendor/dpswap.min.js");
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

#[test]
fn the_script_can_go_inline_and_only_runs_once_per_page() {
    assert!(
        !WINDOW.contains("</script"),
        "inline in a <script> as it is"
    );
    assert!(
        WINDOW.contains("if (!doc || g.dpwindow) return;"),
        "the double-load guard"
    );
}

#[test]
fn a_browser_runs_every_case() {
    let Some(chrome) = chrome::find() else { return };
    // The cells have no padding and no border, so a row is the height the
    // table declares: the cases measure positions in rows of 20 px.
    let page = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\">\
         <style>td, th {{ padding: 0; border: 0; line-height: 16px; font-size: 12px; }}</style>\
         </head><body><div id=\"stage\"></div><pre id=\"results\"></pre>\
         <script>{}</script><script>{WINDOW}</script><script>{CASES}</script></body></html>",
        dpswap()
    );
    chrome::run_cases(&chrome, "window", &page, 6);
}

/// "Load more", with the vendored dp-swap and no IntersectionObserver
/// (`tests/window/more.test.js`).
#[test]
fn a_browser_loads_the_next_rows_into_the_table() {
    let Some(chrome) = chrome::find() else { return };
    let page = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"></head><body>\
         <div id=\"stage\"></div><pre id=\"results\"></pre>\
         <script>{}</script><script>{MORE}</script></body></html>",
        dpswap()
    );
    chrome::run_cases(&chrome, "window-more", &page, 1);
}
