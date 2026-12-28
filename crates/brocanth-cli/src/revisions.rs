//! A fingerprint of what each module writes, so a revision cannot drift
//! from the output it names (`docs/module-versions.md`, MV3).
//!
//! Each module crate's `tests/revisions.toml` holds, per module of the
//! crate, the revision and this fingerprint, and its `tests/scaffold.rs`
//! compares them through `brocanth_cli::testing::fingerprints` and
//! `brocanth_scaffold::testing::revisions`, as a module crate outside this
//! repository does. `crates/brocanth-cli/tests/revisions.toml` holds the
//! core and the modules with no file of their own crate; the CLI's test
//! compares every module with the file that holds it. An output that
//! changed at the same revision fails with `help: bump .revision() and add
//! Upgrade::to(n, ..)`.
//!
//! A module's fingerprint is what the project gains when the module is in
//! it: the lines each file has with the module and not without it, and the
//! lines it loses. It is taken in the module's alone shape (itself, its
//! parent, what it needs, and the provider of each Kind it requires), and
//! in that shape plus each module it `adapts_to`, where it writes other
//! code (MV37). A multiset of lines, not a diff with positions: a change
//! of the core or of a neighbour that moves the module's lines around does
//! not change what the module wrote.
//!
//! The core's fingerprint is every file of a project with no module.
//!
//! Every fingerprint leaves out what follows from the registry and not
//! from the project: the receipt in `Cargo.toml`, and the `**Absent:**`
//! list of `AGENTS.md` with that file's digest. Each lists the modules the
//! project lacks, so each new module changes them in every project (MV36),
//! and with them a new module moved every other fingerprint (MV47).

use std::collections::{BTreeMap, BTreeSet};

use crate::commands::create::{self, Answers, Door};

/// A generated project, as `(path, text)` pairs.
type Files = Vec<(String, String)>;

/// How many threads a fan-out over the modules or the shapes uses: one per
/// core, or `BROCANTH_TEST_WORKERS` when it is set. A test that fans out
/// runs beside other tests, so a shared machine caps it there; without the
/// cap, four test threads each started a thread per core.
pub(crate) fn workers() -> usize {
    std::env::var("BROCANTH_TEST_WORKERS")
        .ok()
        .and_then(|n| n.parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or_else(|| std::thread::available_parallelism().map_or(1, usize::from))
}

/// Each module of the registry that writes something, with its revision
/// and fingerprint, then the core as `core`. A blocked module writes
/// nothing and is left out.
///
/// The registry's modules only: the modules a test adds live in one
/// thread, and this runs on [`workers`] threads.
pub fn all() -> Vec<(&'static str, u32, String)> {
    let keys = create::all();
    let cores = workers();
    let chunk = keys.len().div_ceil(cores).max(1);
    let mut out: Vec<(&'static str, u32, String)> = std::thread::scope(|scope| {
        let workers: Vec<_> = keys
            .chunks(chunk)
            .map(|keys| {
                scope.spawn(move || {
                    keys.iter()
                        .filter_map(|key| {
                            let m = create::about(key);
                            module(key).map(|fp| (m.key, m.revision, fp))
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        workers
            .into_iter()
            .flat_map(|w| w.join().expect("a fingerprint worker"))
            .collect()
    });
    out.push(("core", create::CORE_REVISION, core()));
    out
}

/// The fingerprint of the core generator: every file of a project with no
/// module, without the receipt.
pub fn core() -> String {
    let files = generate(&[]).unwrap_or_default();
    let mut text = String::new();
    for (path, body) in files {
        text.push_str(&format!("===== {path}\n{body}\n"));
    }
    crate::owned::digest(&text)
}

/// The fingerprint of `key`: what it adds and takes away in its alone
/// shape and beside each module it adapts to. `None` for a blocked module,
/// or one whose alone shape does not generate.
pub fn module(key: &str) -> Option<String> {
    let m = create::about(key);
    if m.blocked.is_some() {
        return None;
    }
    let alone = shape(&[m.key])?;
    let mut text = format!("alone\n{}", delta_of(m.key, &alone, None)?);
    for (other, _) in &m.adapts_to {
        let Some(picks) = shape(&[m.key, other]) else {
            continue;
        };
        if let Some(delta) = delta_of(m.key, &picks, Some(other)) {
            text.push_str(&format!("with {other}\n{delta}"));
        }
    }
    Some(crate::owned::digest(&text))
}

/// `keys`, with each one's parent and needs, and a provider for each Kind
/// they require, in the registry's order. `None` when the selection is not
/// a project `create` would write.
fn shape(keys: &[&str]) -> Option<Vec<&'static str>> {
    let all = create::all();
    let mut picks: Vec<&'static str> = Vec::new();
    let mut queue: Vec<&str> = keys.to_vec();
    while let Some(key) = queue.pop() {
        let key = *all.iter().find(|k| **k == key)?;
        if picks.contains(&key) {
            continue;
        }
        picks.push(key);
        let m = create::about(key);
        if m.blocked.is_some() {
            return None;
        }
        queue.extend(m.parent);
        queue.extend(m.needs.iter().map(|(need, _)| *need));
    }
    picks.sort_by_key(|p| all.iter().position(|k| k == p));
    let (picks, _) = crate::resolve::resolve(&picks, Door::Create).ok()?;
    create::selection(&picks, Door::Create).ok()?;
    Some(picks)
}

/// What the project of `picks` gains and loses with `key` in it, `beside`
/// the module it adapts to. `None` when the project without `key` is not
/// one `create` would write, or loses `beside` too.
///
/// Without `key` goes what cannot stand without it: a child (`storage-fs`
/// of `storage`), a module that needs it. In the alone shape that child's
/// lines count as the parent's, because a parent that requires its child
/// cannot be written without one (MV37). Beside a module it adapts to, a
/// shape that would lose that module says nothing about the adaptation:
/// `storage` beside its child `storage-index` would count the index's
/// files as its own.
fn delta_of(key: &str, picks: &[&'static str], beside: Option<&str>) -> Option<String> {
    let mut gone = vec![key];
    loop {
        let more: Vec<&'static str> = picks
            .iter()
            .copied()
            .filter(|k| !gone.contains(k))
            .filter(|k| {
                let m = create::about(k);
                m.parent.is_some_and(|p| gone.contains(&p))
                    || m.needs.iter().any(|(n, _)| gone.contains(n))
            })
            .collect();
        if more.is_empty() {
            break;
        }
        gone.extend(more);
    }
    if beside.is_some_and(|b| gone.contains(&b)) {
        return None;
    }
    let without: Vec<&'static str> = picks
        .iter()
        .copied()
        .filter(|k| !gone.contains(k))
        .collect();
    // A backend that lifts its parent's requirement (`cache-memory`, for
    // `cache`'s `PgPool`): without it, the parent takes the default
    // provider, as `create` would.
    let (without, _) = crate::resolve::resolve(&without, Door::Create).ok()?;
    create::selection(&without, Door::Create).ok()?;
    let with = generate(picks)?;
    let without = generate(&without)?;
    Some(delta(&with, &without))
}

/// The project of `picks`, without what follows from the registry.
fn generate(picks: &[&'static str]) -> Option<Files> {
    let files = create::scaffold_files(&Answers {
        name: "my-blog".to_string(),
        title: "My Blog".to_string(),
        picks: picks.to_vec(),
        named: Vec::new(),
        local: None,
        git: false,
    })
    .ok()?;
    Some(without_the_registry(files))
}

/// `files` without the lines that list the modules the project lacks: the
/// receipt in `Cargo.toml` (its column width follows the longest absent
/// key), and the `**Absent:**` line of `AGENTS.md` with the digest it
/// changes (MV36, MV47). Each follows from the registry, so a new module
/// changed them in every project and moved every fingerprint. An upgrade
/// rewrites all three without a step.
pub(crate) fn without_the_registry(files: Files) -> Files {
    files
        .into_iter()
        .map(|(path, body)| {
            let body = match path.as_str() {
                "Cargo.toml" => crate::commands::upgrade::with_receipt(&body, ""),
                "AGENTS.md" => body
                    .lines()
                    .filter(|line| {
                        !line.starts_with("**Absent:** ")
                            && !line.starts_with("<!-- brocanth-digest: ")
                    })
                    .map(|line| format!("{line}\n"))
                    .collect(),
                _ => body,
            };
            (path, body)
        })
        .collect()
}

/// Per file, the lines `with` has more of than `without` (`+`) and fewer
/// of (`-`), with how many, sorted.
fn delta(with: &Files, without: &Files) -> String {
    fn counts(files: &Files) -> BTreeMap<&str, BTreeMap<&str, i64>> {
        let mut out: BTreeMap<&str, BTreeMap<&str, i64>> = BTreeMap::new();
        for (path, text) in files {
            let lines = out.entry(path.as_str()).or_default();
            for line in text.lines() {
                *lines.entry(line).or_default() += 1;
            }
        }
        out
    }
    let (a, b) = (counts(with), counts(without));
    let paths: BTreeSet<&&str> = a.keys().chain(b.keys()).collect();
    let empty = BTreeMap::new();
    let mut out = String::new();
    for path in paths {
        let (have, had) = (
            a.get(*path).unwrap_or(&empty),
            b.get(*path).unwrap_or(&empty),
        );
        let lines: BTreeSet<&&str> = have.keys().chain(had.keys()).collect();
        for line in lines {
            let n = have.get(*line).copied().unwrap_or(0) - had.get(*line).copied().unwrap_or(0);
            if n != 0 {
                out.push_str(&format!("{path}\t{n:+}\t{line}\n"));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(list: &[(&str, &str)]) -> Files {
        list.iter()
            .map(|(p, t)| (p.to_string(), t.to_string()))
            .collect()
    }

    #[test]
    fn the_delta_is_the_lines_a_module_adds_and_takes_away_wherever_they_sit() {
        let without = files(&[("a.rs", "x\ny\n"), ("gone.rs", "g\n")]);
        let with = files(&[("a.rs", "x\nmine\ny\n"), ("new.rs", "n\n")]);
        let d = delta(&with, &without);
        assert_eq!(d, "a.rs\t+1\tmine\ngone.rs\t-1\tg\nnew.rs\t+1\tn\n");
        // The core moves the lines around: the module's delta stays.
        let without = files(&[("a.rs", "y\nz\nx\n"), ("gone.rs", "g\n")]);
        let with = files(&[("a.rs", "y\nz\nmine\nx\n"), ("new.rs", "n\n")]);
        assert_eq!(delta(&with, &without), d);
    }

    /// A new module in the registry joins the `**Absent:**` list of every
    /// project and changes its digest: neither moves a fingerprint.
    #[test]
    fn the_absent_list_and_the_digest_of_agents_md_count_for_no_module() {
        let agents = |absent: &str, digest: &str, mine: &str| {
            without_the_registry(files(&[(
                "AGENTS.md",
                &format!("# x\n**Absent:** {absent}\n{mine}<!-- brocanth-digest: {digest} -->\n"),
            )]))
        };
        let d = delta(&agents("`b`", "2", "mine\n"), &agents("`a`, `b`", "1", ""));
        assert_eq!(d, "AGENTS.md\t+1\tmine\n");
        // The registry grew by `c`: the delta stays.
        let grown = delta(
            &agents("`b`, `c`", "4", "mine\n"),
            &agents("`a`, `b`, `c`", "3", ""),
        );
        assert_eq!(grown, d);
    }

    /// The contract of MV3: each module's revision, and the core's, names
    /// one output. The name holds `generator_writes`, so the CLI's bless
    /// (`BROCANTH_BLESS=1 cargo test -p brocanth-cli --bin brocanth --
    /// generator_writes`) records a bumped revision with the goldens, and
    /// still fails on an output that changed without a bump.
    ///
    /// A module crate with its own `tests/revisions.toml` holds the rows of
    /// its modules there, and its test writes them (docs/tooling.md, "Two
    /// suites"): two branches that bump modules of two crates no longer
    /// meet in one file. Here those rows are compared and never written;
    /// this file holds the rest: the core and the modules with no crate
    /// file of their own.
    #[test]
    fn revision_fingerprints_generator_writes_one_output_per_revision() {
        let have = all();
        let blocked: Vec<&str> = create::all()
            .into_iter()
            .filter(|key| create::about(key).blocked.is_some())
            .collect();
        for key in create::all() {
            assert!(
                blocked.contains(&key) || have.iter().any(|(k, _, _)| *k == key),
                "`{key}` has no fingerprint: its alone shape does not generate"
            );
        }
        let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let mut files: Vec<std::path::PathBuf> = std::fs::read_dir(&crates)
            .expect("the crates directory")
            .map(|entry| entry.expect("a crate").path())
            .filter(|dir| !dir.ends_with("brocanth-cli"))
            .map(|dir| dir.join("tests/revisions.toml"))
            .filter(|file| file.is_file())
            .collect();
        files.sort();
        let mut theirs: Vec<String> = Vec::new();
        let mut wrong: Vec<String> = Vec::new();
        for file in &files {
            let recorded = std::fs::read_to_string(file).expect("a readable revisions.toml");
            let keys: Vec<String> = recorded
                .lines()
                .filter_map(|line| line.split_once(" = { revision = "))
                .map(|(key, _)| key.trim_matches('"').to_string())
                .collect();
            for key in &keys {
                if theirs.contains(key) {
                    wrong.push(format!(
                        "{}: `{key}` is in two files\n  help: keep it in its crate's file only",
                        file.display()
                    ));
                }
            }
            let mine: Vec<(&str, u32, String)> = have
                .iter()
                .filter(|(k, _, _)| keys.iter().any(|key| key == k))
                .cloned()
                .collect();
            let (problems, _) =
                brocanth_scaffold::testing::revision_problems(&recorded, &mine, false);
            wrong.extend(problems.into_iter().map(|p| {
                format!(
                    "{}: {p}\n  help: bless it in its crate: BROCANTH_BLESS=1 cargo test -p <crate> --test scaffold",
                    file.display()
                )
            }));
            theirs.extend(keys);
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
        let rest: Vec<(&str, u32, String)> = have
            .into_iter()
            .filter(|(k, _, _)| !theirs.iter().any(|key| key == k))
            .collect();
        brocanth_scaffold::testing::revisions(
            concat!(env!("CARGO_MANIFEST_DIR"), "/tests/revisions.toml"),
            &rest,
        );
    }

    /// The core declares its upgrades beside `CORE_REVISION`, by the rules
    /// a module keeps.
    #[test]
    fn the_core_declares_an_upgrade_for_each_revision() {
        let mut core = brocanth_scaffold::Manifest::new("core", "the core generator")
            .revision(create::CORE_REVISION);
        for u in create::core_upgrades() {
            core = core.upgrade(u);
        }
        let wrong = brocanth_scaffold::testing::upgrade_declarations(&core);
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    #[test]
    fn every_module_that_writes_has_a_fingerprint_and_a_change_moves_it() {
        let all = all();
        assert!(all.iter().any(|(k, _, _)| *k == "storage-index"));
        assert!(all.iter().any(|(k, _, _)| *k == "core"));
        let before = module("db").expect("db writes");
        assert_eq!(module("db").as_deref(), Some(before.as_str()), "stable");
        assert_ne!(module("cache"), Some(before));
    }
}
