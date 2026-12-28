//! The commit this CLI is built from, as `BROCANTH_COMMIT`.
//!
//! `brocanth.lock` records it beside the CLI version (`generator =
//! "0.1.0+ddf45a7a"`), because the crate version does not move between two
//! commits of the workspace (`docs/module-versions.md`, §3.2). Outside a
//! git checkout the value is `unknown`.
//!
//! The script reruns when `HEAD` moves, and on nothing else.

use std::path::{Path, PathBuf};

// The git of `src/git.rs`: none of the caller's repository variables.
#[path = "src/git.rs"]
mod clean_git;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let commit = git(&["rev-parse", "--short=8", "HEAD"]).unwrap_or_else(|| "unknown".into());
    println!("cargo:rustc-env=BROCANTH_COMMIT={commit}");

    // `HEAD` itself, the branch it names, and the packed refs. A worktree
    // keeps its `HEAD` in its own git directory and its branches in the
    // common one. A path that does not exist is left out: cargo reruns a
    // script on every build while one of its paths is missing.
    let mut watched: Vec<PathBuf> = Vec::new();
    if let Some(dir) = git(&["rev-parse", "--git-dir"]) {
        watched.push(Path::new(&dir).join("HEAD"));
    }
    if let Some(common) = git(&["rev-parse", "--git-common-dir"]) {
        if let Some(branch) = git(&["symbolic-ref", "-q", "HEAD"]) {
            watched.push(Path::new(&common).join(branch));
        }
        watched.push(Path::new(&common).join("packed-refs"));
    }
    for path in watched.iter().filter(|p| p.exists()) {
        println!("cargo:rerun-if-changed={}", path.display());
    }
}

/// The trimmed output of `git <args>` in this crate's directory, or `None`
/// when git is missing or fails.
fn git(args: &[&str]) -> Option<String> {
    let dir = std::env::var_os("CARGO_MANIFEST_DIR")?;
    let out = clean_git::command(Path::new(&dir))
        .args(args)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8(out.stdout).ok()?.trim().to_string();
    if text.is_empty() {
        return None;
    }
    // `--git-dir` may answer with a path relative to this directory.
    let path = Path::new(&text);
    let is_dir = args.contains(&"--git-dir") || args.contains(&"--git-common-dir");
    if is_dir && path.is_relative() {
        return Some(Path::new(&dir).join(path).display().to_string());
    }
    Some(text)
}
