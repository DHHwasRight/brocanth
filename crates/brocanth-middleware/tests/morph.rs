//! `assets/dpmorph.js`, in a real browser.
//!
//! What a morph keeps is browser state: focus, the caret, a typed value, an
//! open `<details>`, a scroll position. A stub DOM has none of it, so these
//! cases run in headless Chrome: one page with dp-swap (the vendored
//! build), `dpmutate.js`, `dpmorph.js` and `tests/morph/morph.test.js`,
//! loaded from a file, its DOM dumped once the cases are done.
//!
//! Chrome is found at `BROCANTH_TEST_CHROME`, then at its macOS path, then
//! on `PATH` (`google-chrome`, `chromium`; a GitHub Ubuntu runner has
//! the first). A machine without one skips the browser cases and says so
//! on stderr.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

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
}

#[test]
fn a_browser_runs_every_case() {
    let Some(chrome) = chrome() else { return };
    let dir = std::env::temp_dir().join(format!("brocanth-morph-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let page = dir.join("index.html");
    std::fs::write(
        &page,
        format!(
            "<!doctype html><html><head><meta charset=\"utf-8\"></head><body>\
             <div id=\"stage\"></div><pre id=\"results\"></pre>\
             <script>{}</script><script>{SCRIPT}</script><script>{MORPH}</script>\
             <script>{CASES}</script></body></html>",
            dpswap()
        ),
    )
    .unwrap();

    let dom = run(&chrome, &dir, &page);
    std::fs::remove_dir_all(&dir).ok();

    let results = between(&dom, "<pre id=\"results\">", "</pre>")
        .unwrap_or_else(|| panic!("no results in the page:\n{}", tail(&dom)));
    let lines: Vec<&str> = results.lines().collect();
    let failed: Vec<&&str> = lines.iter().filter(|l| l.starts_with("FAIL")).collect();
    assert!(
        failed.is_empty(),
        "{} case(s) failed:\n{}",
        failed.len(),
        failed
            .iter()
            .map(|l| unescape(l))
            .collect::<Vec<_>>()
            .join("\n")
    );
    let ran = lines.iter().filter(|l| l.starts_with("ok ")).count();
    assert_eq!(
        lines.last().copied(),
        Some(format!("done {ran}").as_str()),
        "every case ran to the end:\n{results}"
    );
    assert!(ran >= 15, "the cases ran: {results}");
}

/// Loads `page` and returns its DOM once the cases are done. Virtual time
/// lets the timers and fetches of the cases finish before the dump.
fn run(chrome: &Path, dir: &Path, page: &Path) -> String {
    let out = dir.join("dom.html");
    let mut cmd = Command::new(chrome);
    cmd.args([
        "--headless",
        "--disable-gpu",
        "--no-first-run",
        "--no-default-browser-check",
        "--virtual-time-budget=20000",
    ])
    .arg(format!("--user-data-dir={}", dir.join("profile").display()));
    // A GitHub Ubuntu runner has no user namespaces for Chrome's sandbox.
    // The page is this test's own file.
    if cfg!(target_os = "linux") {
        cmd.arg("--no-sandbox");
    }
    let mut child = cmd
        .arg("--dump-dom")
        .arg(format!("file://{}", page.display()))
        .stdin(Stdio::null())
        .stdout(std::fs::File::create(&out).unwrap())
        .stderr(Stdio::null())
        .spawn()
        .unwrap_or_else(|e| panic!("{}: {e}", chrome.display()));

    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(
                status.success(),
                "{} exited with {status}",
                chrome.display()
            );
            break;
        }
        if start.elapsed() > Duration::from_secs(90) {
            child.kill().ok();
            child.wait().ok();
            panic!("{} did not finish in 90 s", chrome.display());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    std::fs::read_to_string(&out).unwrap()
}

fn chrome() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("BROCANTH_TEST_CHROME") {
        return Some(PathBuf::from(path));
    }
    let mac = Path::new("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome");
    if mac.exists() {
        return Some(mac.to_path_buf());
    }
    for name in [
        "google-chrome",
        "google-chrome-stable",
        "chromium",
        "chromium-browser",
    ] {
        let ok = Command::new(name)
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if ok {
            return Some(PathBuf::from(name));
        }
    }
    let line = format!(
        "!! SKIPPED {}: no Chrome (set BROCANTH_TEST_CHROME)\n",
        std::thread::current().name().unwrap_or("a test")
    );
    if let Ok(mut fd2) = std::fs::OpenOptions::new().write(true).open("/dev/stderr") {
        let _ = fd2.write_all(line.as_bytes());
    }
    None
}

fn between<'a>(text: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let start = text.find(open)? + open.len();
    let len = text[start..].find(close)?;
    Some(&text[start..start + len])
}

/// The dumped DOM escapes the text of `<pre>`.
fn unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&amp;", "&")
}

fn tail(text: &str) -> &str {
    let at = text.len().saturating_sub(2000);
    let at = (at..text.len())
        .find(|&i| text.is_char_boundary(i))
        .unwrap_or(0);
    &text[at..]
}
