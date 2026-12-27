//! The `brocanth` binary, run command by command over a project's life,
//! the way a developer runs it.
//!
//! The generator's own tests call it in-process, and the golden shapes
//! build what `create` writes. Nothing else runs the compiled binary
//! across `create`, `add`, `remove`, `upgrade`, `check` and `explain` on
//! one project: the exit codes, what goes to stdout and to stderr, the
//! `help:` line of each refusal, the files on disk after each step, and
//! the commit the binary stamps into `brocanth.lock`. Three scenarios:
//!
//! 1. a project's life: `create`, `add` two modules, `remove` one, and
//!    `check --deploy`, which builds the project and runs its own `check`;
//! 2. `upgrade` as CI and an agent run it: `--check`, `--json`, `--apply`;
//! 3. the refusals: each exits non-zero, says `help:` on stderr, prints
//!    nothing on stdout, and writes nothing.
//!
//! Each step that changes files is checked against another run of the
//! binary, byte for byte: `remove` against the project the same `add`
//! without that module wrote, `upgrade --apply` against `create`.
//!
//! With `BROCANTH_BUILD=1` the first scenario also builds the project and
//! runs its tests after each step (`cargo test --locked`, the versions of
//! this workspace's `Cargo.lock`), and runs `check --deploy`. It builds in
//! `BROCANTH_BUILD_TARGET` when set, under the build lock of
//! `brocanth_scaffold::testing`. `mise run generated -- brocanth-cli`
//! runs each scenario as a unit. Without it, every step but the builds
//! runs, in seconds.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use brocanth_scaffold::testing::{self, ScratchDir};

const BROCANTH: &str = env!("CARGO_BIN_EXE_brocanth");

/// One run of the binary.
#[derive(Debug)]
struct Run {
    code: i32,
    stdout: String,
    stderr: String,
}

/// Runs `brocanth <args>` in `dir`, without colour. A build the binary
/// starts (`check` builds the project) goes to the shared target
/// directory when there is one.
fn brocanth(dir: &Path, args: &[&str]) -> Run {
    let mut command = testing::command(BROCANTH);
    command
        .args(args)
        .current_dir(dir)
        .env("NO_COLOR", "1")
        .env_remove("CLICOLOR_FORCE");
    if let Some(target) = testing::build_target() {
        command.env("CARGO_TARGET_DIR", target);
    }
    let out = command.output().expect("run brocanth");
    Run {
        code: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    }
}

/// Runs `brocanth <args>` and requires exit code 0.
fn ok(dir: &Path, args: &[&str]) -> Run {
    let run = brocanth(dir, args);
    assert_eq!(run.code, 0, "brocanth {}:\n{run:#?}", args.join(" "));
    run
}

/// A directory of the test's own, outside this repository: cargo refuses
/// to build a project inside another workspace.
fn scratch(name: &str) -> ScratchDir {
    let dir = std::env::temp_dir().join(format!("brocanth-e2e-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    ScratchDir::new(dir)
}

fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("the workspace root")
}

/// Every file under `root` as `path -> text`, without what cargo writes.
fn tree(root: &Path) -> BTreeMap<String, String> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, String>) {
        for entry in std::fs::read_dir(dir).expect("a directory").flatten() {
            let path = entry.path();
            let rel = path
                .strip_prefix(root)
                .expect("under root")
                .to_string_lossy()
                .replace('\\', "/");
            if rel == "target" || rel == "Cargo.lock" {
                continue;
            }
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                out.insert(rel, std::fs::read_to_string(&path).unwrap_or_default());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

/// `have` and `want` hold the same files, byte for byte.
fn assert_same_tree(have: &Path, want: &Path, what: &str) {
    let (have, want) = (tree(have), tree(want));
    let only = |a: &BTreeMap<String, String>, b: &BTreeMap<String, String>| -> Vec<String> {
        a.keys().filter(|k| !b.contains_key(*k)).cloned().collect()
    };
    assert!(
        have.len() == want.len() && only(&have, &want).is_empty(),
        "{what}: files differ\n  only in the project: {:?}\n  only in the reference: {:?}",
        only(&have, &want),
        only(&want, &have)
    );
    for (path, text) in &want {
        let got = &have[path];
        if got != text {
            let line = got
                .lines()
                .zip(text.lines())
                .position(|(a, b)| a != b)
                .map_or_else(|| "the end".to_string(), |n| (n + 1).to_string());
            panic!(
                "{what}: {path} differs at line {line}\n--- project\n{got}\n--- reference\n{text}"
            );
        }
    }
}

/// Writes an old golden (`tests/upgrade/<name>.txt`, a project as an older
/// brocanth wrote it) under `root`.
fn write_fixture(name: &str, root: &Path) {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/upgrade/{name}.txt"));
    let golden = std::fs::read_to_string(&file).expect("the fixture");
    let mut files: Vec<(String, String)> = Vec::new();
    for line in golden.split_inclusive('\n') {
        if let Some(path) = line
            .strip_prefix("===== ")
            .and_then(|l| l.strip_suffix(" =====\n"))
        {
            files.push((path.to_string(), String::new()));
        } else if let Some((_, text)) = files.last_mut() {
            text.push_str(line);
        }
    }
    testing::write(root, &files).expect("write the fixture");
}

/// The modules `brocanth explain --json` lists for the project in `dir`.
fn modules(dir: &Path) -> Vec<String> {
    let run = ok(dir, &["explain", "--json"]);
    let doc: serde_json::Value = serde_json::from_str(&run.stdout).expect("explain --json");
    doc["modules"]
        .as_array()
        .expect("a module list")
        .iter()
        .map(|m| m["key"].as_str().expect("a key").to_string())
        .collect()
}

/// `cargo test --locked` in the project, with the versions of this
/// workspace's `Cargo.lock`, as a developer runs it after each step.
fn builds_and_passes(dir: &Path, after: &str) {
    if let Err(e) = testing::pin(dir) {
        panic!("after {after}: {e}");
    }
    let mut cargo = testing::cargo();
    cargo.args(["test", "--quiet", "--locked"]).current_dir(dir);
    if let Some(target) = testing::build_target() {
        cargo.env("CARGO_TARGET_DIR", target);
    }
    let started = std::time::Instant::now();
    let out = cargo.output().expect("run cargo");
    assert!(
        out.status.success(),
        "after {after}, the project does not build or fails its tests:\n{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    eprintln!("after {after}: cargo test in {:.0?}", started.elapsed());
}

/// A project's life through the binary: `create`, `add` two modules,
/// `remove` one, then `check --deploy` on a known misconfiguration.
///
/// Catches: a step that exits 0 and leaves a project that does not build;
/// `add` and `upgrade` that disagree on what the generator writes (after
/// each step `upgrade --check` passes); a `remove` that leaves a file, a
/// key or a comment behind, or takes one of its neighbours' (the project
/// equals, byte for byte, the one the same `add` without that module
/// wrote, and at the end the one `create` wrote); and `check --deploy` that loses the project's own checks, its
/// exit code or its `--allow`.
#[test]
fn a_project_lives_through_create_add_remove_and_check() {
    let building = testing::building();
    // The whole life in one turn at the shared target: the project is on
    // disk between the builds. Its name is used by no other test.
    let _turn = building.then(testing::build_turn);
    let dir = scratch("life");
    let local = workspace().join("crates/brocanth");
    let local = local.to_str().expect("a UTF-8 path");
    let root = dir.join("e2e-life");

    let run = ok(
        &dir,
        &["create", "e2e-life", "--no-git", "--brocanth-path", local],
    );
    // The answer and the commentary: on stderr, so a script that pipes
    // stdout gets nothing it did not ask for.
    assert!(run.stdout.is_empty(), "{run:#?}");
    assert!(run.stderr.contains("created"), "{run:#?}");
    assert!(root.join("brocanth.toml").is_file());
    ok(&root, &["upgrade", "--check"]);
    if building {
        builds_and_passes(&root, "create");
    }

    // The same `add` without `robots`, beside it: what `remove robots`
    // must give back.
    let reference = dir.join("reference");
    std::fs::create_dir_all(&reference).expect("mkdir");
    ok(
        &reference,
        &["create", "e2e-life", "--no-git", "--brocanth-path", local],
    );
    ok(&reference.join("e2e-life"), &["add", "cache,cache-memory"]);

    let run = ok(&root, &["add", "cache", "cache-memory", "robots"]);
    assert!(run.stdout.is_empty(), "{run:#?}");
    for path in ["src/modules/robots.rs", "src/modules/cache_memory.rs"] {
        assert!(root.join(path).is_file(), "add wrote no {path}");
    }
    let mut want = modules(&reference.join("e2e-life"));
    want.push("robots".to_string());
    let mut have = modules(&root);
    want.sort();
    have.sort();
    assert_eq!(have, want, "explain after add");
    ok(&root, &["upgrade", "--check"]);
    if building {
        builds_and_passes(&root, "add");
    }

    ok(&root, &["remove", "robots"]);
    assert_same_tree(&root, &reference.join("e2e-life"), "remove robots");
    ok(&root, &["upgrade", "--check"]);
    if building {
        builds_and_passes(&root, "remove");
    }

    // `check --deploy` builds the project and runs its own `check`. Not
    // without a build: a cold one takes minutes.
    if building {
        let run = brocanth(&root, &["check", "--deploy"]);
        assert_eq!(run.code, 1, "{run:#?}");
        // The CLI's own finding, with what to do, then the project's.
        assert!(
            run.stderr.contains("error[deploy/development-only]")
                && run.stderr.contains("brocanth remove cache-memory"),
            "{run:#?}"
        );
        assert!(run.stderr.contains("warning[deploy/no-config]"), "{run:#?}");
        // `--allow` reaches both: the error goes, the project's
        // warnings stay and fail nothing.
        let run = brocanth(
            &root,
            &["check", "--deploy", "--allow", "deploy/development-only"],
        );
        assert_eq!(run.code, 0, "{run:#?}");
        assert!(!run.stderr.contains("development-only"), "{run:#?}");
        assert!(run.stderr.contains("warning[deploy/no-config]"), "{run:#?}");
        // `--strict` fails on a warning.
        let run = brocanth(
            &root,
            &[
                "check",
                "--deploy",
                "--strict",
                "--allow",
                "deploy/development-only",
            ],
        );
        assert_eq!(run.code, 1, "{run:#?}");
        if let Some(target) = testing::build_target() {
            testing::clean(&root, &target);
        }
    }

    // The rest goes too: the project is the one `create` wrote, byte for
    // byte. `add` once copied the comments above a new config section, and
    // `remove` took them out with it.
    ok(&root, &["remove", "cache-memory,cache"]);
    let created = dir.join("created");
    std::fs::create_dir_all(&created).expect("mkdir");
    ok(
        &created,
        &["create", "e2e-life", "--no-git", "--brocanth-path", local],
    );
    assert_same_tree(&root, &created.join("e2e-life"), "add then remove");
}

/// `upgrade` through the binary, as CI and an agent run it.
///
/// Catches: `--check` exit codes; a `--json` that no longer parses or
/// drops a field a tool reads; a manual row without its `help:` and diff;
/// and an `--apply` whose project differs from what `create` writes,
/// `brocanth.lock` included, with the commit the binary stamps (the
/// in-process tests stamp none).
#[test]
fn upgrade_checks_reports_json_and_applies_to_what_create_writes() {
    let dir = scratch("upgrade");

    // Up to date.
    ok(&dir, &["create", "e2e-fresh", "--no-git"]);
    let fresh = dir.join("e2e-fresh");
    let run = ok(&fresh, &["upgrade", "--check"]);
    assert!(
        run.stdout
            .starts_with("e2e-fresh is up to date with this brocanth"),
        "{run:#?}"
    );
    let run = ok(&fresh, &["upgrade", "--json"]);
    let doc: serde_json::Value = serde_json::from_str(&run.stdout).expect("upgrade --json");
    assert_eq!(doc["behind"], serde_json::json!([]), "{doc:#}");
    assert_eq!(doc["rows"], serde_json::json!([]), "{doc:#}");

    // Made by an older brocanth, and its Dockerfile edited since: brocanth
    // changed it too, so that row is the developer's to do.
    let old = dir.join("old");
    write_fixture("default", &old);
    std::fs::write(
        old.join("Dockerfile"),
        std::fs::read_to_string(old.join("Dockerfile")).expect("a Dockerfile") + "# mine\n",
    )
    .expect("edit");
    let before = tree(&old);
    let run = brocanth(&old, &["upgrade", "--check"]);
    assert_eq!(run.code, 1, "{run:#?}");
    assert!(run.stdout.contains("help: "), "{run:#?}");
    let run = ok(&old, &["upgrade", "--json"]);
    assert_eq!(tree(&old), before, "a report wrote something");
    let doc: serde_json::Value = serde_json::from_str(&run.stdout).expect("upgrade --json");
    // The fields of the document (docs/module-versions.md §6), each with
    // its type.
    assert_eq!(doc["version"], 1, "{doc:#}");
    assert_eq!(doc["project"], "my-blog", "{doc:#}");
    assert!(
        doc["generator"].as_str().is_some_and(|g| g.contains('+')),
        "{doc:#}"
    );
    assert_eq!(doc["written"], false, "{doc:#}");
    assert!(doc["warnings"].is_array(), "{doc:#}");
    let behind = doc["behind"].as_array().expect("behind");
    assert!(!behind.is_empty(), "{doc:#}");
    for b in behind {
        assert!(
            b["module"].is_string() && b["from"].is_u64() && b["to"].is_u64(),
            "{b:#}"
        );
        assert!(b["from"].as_u64() < b["to"].as_u64(), "{b:#}");
    }
    let rows = doc["rows"].as_array().expect("rows");
    for row in rows {
        assert!(
            row["module"].is_string()
                && row["from"].is_u64()
                && row["to"].is_u64()
                && row["what"].is_string(),
            "{row:#}"
        );
        let class = row["class"].as_str().expect("a class");
        assert!(
            [
                "auto",
                "merge",
                "manual",
                "run",
                "yours",
                "kept-deleted",
                "pending"
            ]
            .contains(&class),
            "{row:#}"
        );
    }
    let manual = rows
        .iter()
        .find(|r| r["path"] == "Dockerfile")
        .expect("a row for the Dockerfile");
    assert_eq!(manual["class"], "manual", "{manual:#}");
    assert!(
        manual["help"]
            .as_str()
            .is_some_and(|h| h.contains("brocanth upgrade --done docker@")),
        "{manual:#}"
    );
    assert!(
        manual["diff"].as_str().is_some_and(|d| !d.is_empty()),
        "{manual:#}"
    );
    assert!(
        rows.iter().any(|r| r["class"] == "auto"),
        "an unedited file is written by --apply: {doc:#}"
    );

    // Unedited: `--apply` gives what `create` writes today, byte for byte,
    // `brocanth.lock` included. The `db` fixture is from before the lock:
    // the upgrade adopts it. (An upgrade keeps the order of the recorded
    // list; this one is in the registry's order, as `create` writes it.)
    let old = dir.join("applied").join("my-blog");
    write_fixture("db", &old);
    let run = ok(&old, &["upgrade", "--apply"]);
    assert!(run.stdout.contains(" auto written. 0 manual"), "{run:#?}");
    let with = modules(&old).join(",");
    let created = dir.join("created");
    std::fs::create_dir_all(&created).expect("mkdir");
    ok(
        &created,
        &["create", "my-blog", "--no-git", "--with", &with],
    );
    assert_same_tree(&old, &created.join("my-blog"), "upgrade --apply");
    let run = ok(&old, &["upgrade", "--check"]);
    assert!(run.stdout.starts_with("my-blog is up to date"), "{run:#?}");
}

/// Each refusal through the binary: a non-zero exit, nothing on stdout,
/// an `error` and a `help:` line on stderr, and no file changed. And
/// `explain --json`, which agents read, parses and agrees with
/// `brocanth.toml`.
///
/// Catches: an error a clap parser or a command returns without the
/// `help:` line every diagnostic owes; a refusal that exits 0, or prints
/// on stdout where a script reads the answer; and a refusal that wrote
/// half its change first.
#[test]
fn refusals_exit_non_zero_with_a_help_line_and_write_nothing() {
    let dir = scratch("refusals");
    ok(&dir, &["create", "e2e-refusals", "--no-git"]);
    let root = dir.join("e2e-refusals");
    let old = dir.join("old");
    write_fixture("default", &old);

    // `explain --json`: one document, its modules those of brocanth.toml.
    let run = ok(&root, &["explain", "--json"]);
    let doc: serde_json::Value = serde_json::from_str(&run.stdout).expect("explain --json");
    assert_eq!(doc["version"], 1, "{doc:#}");
    assert_eq!(doc["project"], "e2e-refusals", "{doc:#}");
    let record = std::fs::read_to_string(root.join("brocanth.toml")).expect("brocanth.toml");
    let enabled = record
        .lines()
        .find_map(|l| l.strip_prefix("enabled = "))
        .expect("[modules] enabled");
    let listed: Vec<String> = modules(&root).iter().map(|m| format!("{m:?}")).collect();
    assert_eq!(format!("[{}]", listed.join(", ")), enabled);
    for module in doc["modules"].as_array().expect("modules") {
        assert!(
            module["why"].as_array().is_some_and(|w| !w.is_empty()),
            "a module with no reason: {module:#}"
        );
    }
    assert!(
        doc["kinds"].is_array() && doc["hooks"].is_array(),
        "{doc:#}"
    );

    let outside = dir.join("outside");
    std::fs::create_dir_all(&outside).expect("mkdir");
    let cases: [(&Path, &[&str], &str); 10] = [
        (&root, &["add", "nosuch"], "not a module"),
        (&root, &["remove", "nosuch"], "not a module"),
        (&root, &["add", "logging"], "cannot both be chosen"),
        (&root, &["add", "cache-memory"], "is part of `cache`"),
        (&root, &["upgrade", "--force"], "has no --force"),
        (&root, &["upgrade", "--done", "nosuch@1"], "no pending step"),
        (
            &dir,
            &["create", "e2e-refusals", "--no-git"],
            "already exists",
        ),
        (&outside, &["explain"], "no `brocanth.toml`"),
        (&outside, &["upgrade"], "no `brocanth.toml`"),
        (&old, &["add", "cache"], "behind this brocanth"),
    ];
    for (at, args, says) in cases {
        let (project, fixture) = (tree(&root), tree(&old));
        let run = brocanth(at, args);
        let line = format!("brocanth {}", args.join(" "));
        assert_ne!(run.code, 0, "{line} exited 0:\n{run:#?}");
        assert!(run.stdout.is_empty(), "{line} printed on stdout:\n{run:#?}");
        assert!(
            run.stderr.starts_with("error") && run.stderr.contains(says),
            "{line} did not say `{says}`:\n{run:#?}"
        );
        assert!(
            run.stderr
                .lines()
                .any(|l| l.trim_start().starts_with("= help: ")),
            "{line} has no help: line:\n{}",
            run.stderr
        );
        assert_eq!(tree(&root), project, "{line} changed the project");
        assert_eq!(tree(&old), fixture, "{line} changed the old project");
    }
}
