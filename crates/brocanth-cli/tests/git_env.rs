//! The CLI's git ignores the caller's repository variables.
//!
//! A git hook, an editor integration or `git bisect run` exports `GIT_DIR`
//! and `GIT_WORK_TREE` to the programs it starts. A `brocanth create` run
//! there must still make the project's own repository, and must not touch
//! the outer one: once, a test's `git init` under a bisect wrote
//! `core.bare = true` into the outer `.git/config`, and its commit went to
//! the outer history.

use std::path::{Path, PathBuf};
use std::process::Command;

const BROCANTH: &str = env!("CARGO_BIN_EXE_brocanth");

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("brocanth-cli-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir.canonicalize().unwrap()
}

/// The brocanth checkout beside this crate, so `create` needs no network.
fn checkout() -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates/")
        .join("brocanth")
        .canonicalize()
        .expect("the framework is beside the cli")
        .display()
        .to_string()
}

/// The test's own git in `dir`: no `GIT_*` variable of the process that
/// runs the tests, an identity, and no hooks or signing.
fn git(dir: &Path, args: &[&str]) -> String {
    let mut command = Command::new("git");
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("GIT_") {
            command.env_remove(name);
        }
    }
    let out = command
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=brocanth",
            "-c",
            "user.email=brocanth@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// What a run could change in the outer repository: its config, `HEAD`,
/// its refs, its index and the files of its work tree.
fn state(outer: &Path) -> String {
    let dot = outer.join(".git");
    let mut files: Vec<String> = std::fs::read_dir(outer)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    files.sort();
    format!(
        "config:\n{}\nHEAD: {}\nrefs:\n{}\nindex:\n{}\nfiles: {files:?}\nstatus:\n{}",
        std::fs::read_to_string(dot.join("config")).unwrap(),
        std::fs::read_to_string(dot.join("HEAD")).unwrap(),
        git(
            outer,
            &["for-each-ref", "--format=%(refname) %(objectname)"]
        ),
        git(outer, &["ls-files", "--stage"]),
        git(outer, &["status", "--porcelain", "--ignored"]),
    )
}

#[test]
fn create_makes_its_own_repository_under_an_outer_git_dir() {
    let base = temp("git-env");
    let outer = base.join("outer");
    std::fs::create_dir_all(&outer).unwrap();
    git(&outer, &["init", "--quiet"]);
    std::fs::write(outer.join("README"), "outer\n").unwrap();
    git(&outer, &["add", "README"]);
    git(&outer, &["commit", "--quiet", "-m", "outer"]);
    let before = state(&outer);

    let parent = base.join("parent");
    std::fs::create_dir_all(&parent).unwrap();
    let out = Command::new(BROCANTH)
        .arg("-C")
        .arg(&parent)
        .args(["create", "app", "--title", "App", "--core-only", "--git"])
        .args(["--brocanth-path", &checkout()])
        .env("GIT_DIR", outer.join(".git"))
        .env("GIT_WORK_TREE", &outer)
        .env("GIT_INDEX_FILE", outer.join(".git/index"))
        .env("NO_COLOR", "1")
        .output()
        .expect("run brocanth");
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stderr),
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(out.status.success(), "create failed:\n{said}");
    assert!(!said.contains("git init did not run"), "{said}");

    assert_eq!(state(&outer), before, "the outer repository changed");

    let app = parent.join("app");
    assert!(app.join(".git").is_dir(), "no .git in the project:\n{said}");
    assert_eq!(
        git(&app, &["rev-parse", "--show-toplevel"]),
        app.display().to_string()
    );
    assert_eq!(git(&app, &["config", "--bool", "core.bare"]), "false");

    let _ = std::fs::remove_dir_all(&base);
}
