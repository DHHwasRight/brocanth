//! Headless Chrome for the morph cases.
//!
//! `tests/morph.rs` includes this file, and so does brocanth-admin's
//! `tests/morph.rs`, by path: one harness, not two copies.
//!
//! A page holds the cases. Each case writes one line into
//! `<pre id="results">`: `ok <name>` or `FAIL <name>: <error>`, and the last
//! line is `done <count>`. Chrome loads the page from a file and dumps its
//! DOM once the cases are done, and [`run_cases`] reads the lines.
//!
//! Chrome is found at `BROCANTH_TEST_CHROME`, then at its macOS path, then
//! on `PATH` (`google-chrome`, `chromium`; a GitHub Ubuntu runner has
//! the first). A machine without one skips the browser cases and says so
//! on stderr.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Loads `html` in Chrome and fails on a failed case, or when fewer than
/// `at_least` cases ran. `name` keeps two tests' files apart.
pub fn run_cases(chrome: &Path, name: &str, html: &str, at_least: usize) {
    let dir = std::env::temp_dir().join(format!("brocanth-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let page = dir.join("index.html");
    std::fs::write(&page, html).unwrap();

    let dom = run(chrome, &dir, &page);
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
    assert!(ran >= at_least, "the cases ran: {results}");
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

/// The Chrome to run, or `None` after a line on stderr.
pub fn find() -> Option<PathBuf> {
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
