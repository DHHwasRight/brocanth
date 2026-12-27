//! Tests for a module crate: format a generated project, compare it with a
//! golden file, and build and test it.
//!
//! On under the `testing` feature. A module crate takes it as a
//! dev-dependency:
//!
//! ```toml
//! [dev-dependencies]
//! brocanth-scaffold = { version = "0.1", features = ["testing"] }
//! brocanth-cli = { version = "0.1" }
//! ```
//!
//! The generator lives in the CLI, so the project comes from
//! `brocanth_cli::testing::generate`, which takes the module under test as a
//! `&dyn Module` beside the keys the CLI has. This module holds the checks,
//! so they need nothing but `std`, `rustfmt` and `cargo`:
//!
//! ```ignore
//! use brocanth_scaffold::testing;
//!
//! #[test]
//! fn the_module_writes_this_project() {
//!     let files = brocanth_cli::testing::generate(
//!         "my-blog",
//!         &["config", "robots"],
//!         &[&brocanth_robots::scaffold::Robots],
//!     )
//!     .expect("the project generates");
//!     testing::assert_formatted(&files);
//!     testing::golden(
//!         concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden/robots.txt"),
//!         &testing::snapshot(&files),
//!     );
//!     if testing::building() {
//!         // Path dependencies on the checkout, so it builds the code under
//!         // test.
//!         let files = brocanth_cli::testing::generate_for_build(
//!             "my-blog",
//!             &["config", "robots"],
//!             &[&brocanth_robots::scaffold::Robots],
//!         )
//!         .expect("the project generates");
//!         testing::build(&files).expect("the project builds and passes its tests");
//!     }
//! }
//! ```
//!
//! These environment variables steer it:
//!
//! * `BROCANTH_BLESS=1` writes the golden file instead of comparing.
//! * `BROCANTH_BUILD=1` makes [`building`] true, so a test builds the
//!   project and runs its own tests. Off by default: a build fetches and
//!   compiles the framework, which takes minutes.
//! * `BROCANTH_BUILD_TARGET=<dir>` gives every build one target directory,
//!   so the framework compiles once for all of them. Unset, each project
//!   has its own, deleted with it. The builds of one process then run one
//!   at a time; do not point two processes at the same directory. A
//!   project that passes leaves nothing there: its own artifacts go (see
//!   [`clean`]), and its dependencies stay for the next build.
//! * `BROCANTH_BUILD_DEBUG=<level>` sets the debug info of the generated
//!   builds (`CARGO_PROFILE_DEV_DEBUG` and `CARGO_PROFILE_TEST_DEBUG`).
//!   `mise run generated` sets `0`: a third less disk than
//!   `line-tables-only`, and no object files kept beside the libraries on
//!   macOS. A panic still names its `file:line`; a backtrace loses its
//!   lines.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

/// The manifest rules every module must keep, checked on `module`: what
/// `brocanth create` would refuse, and what it cannot see.
///
/// It runs the module twice, once in a project of every key in `known`
/// (pass the keys the CLI has, and the module's own) and once with only the
/// module, what it needs and its parent, so each `has` branch is reached.
/// Then it checks that the manifest names a category, that each slot written
/// is open to one ([`crate::Scaffold::check_slots`]), that each `has` asked
/// is declared with `adapts_to`, `needs` or `parent`, and that each
/// `adapts_to` is asked. The same two-way rule holds for Kinds: each
/// `project.provider::<K>()` asked is declared with `uses` or `requires`,
/// and each `uses` is asked. In the first run every Kind the module names
/// is bound; in the second only what it requires.
///
/// Contributions keep the rule too. For a Kind a module collects, each
/// `project.collector::<K>()` asked is declared with `contributes`, and
/// each contribution is asked. A module that adds a tab to the admin
/// declares it, with a valid RBAC resource, and a declared tab is written
/// when the admin collects tabs. For a Kind the generator collects
/// ([`crate::kind::Kind::COLLECTED_BY`]), a module that writes its slot
/// ([`crate::Slot::contribution`], such as `AGENTS.md` sections) declares
/// `contributes` for it, and a declared contribution is written in one of
/// the two runs. Each returned line is one broken rule; empty means none.
///
/// ```ignore
/// let known: Vec<&str> = brocanth_cli::testing::modules()
///     .iter()
///     .map(|m| m.manifest())
///     .filter(|m| m.blocked.is_none())
///     .map(|m| m.key)
///     .collect();
/// let wrong = brocanth_scaffold::testing::check_module(&MyModule, &known);
/// assert!(wrong.is_empty(), "{}", wrong.join("\n"));
/// ```
pub fn check_module(module: &dyn crate::Module, known: &[&str]) -> Vec<String> {
    let m = module.manifest();
    let mut wrong = Vec::new();
    if m.categories.is_empty() {
        wrong.push(format!(
            "`{}` has no category: add `.category(Category::..)` to its manifest",
            m.key
        ));
    }
    if m.revision == 0 {
        wrong.push(format!(
            "`{}` is at revision 0: revisions start at 1, and 0 means a project written \
             before revisions; remove `.revision(0)` from its manifest",
            m.key
        ));
    }
    wrong.extend(upgrade_declarations(&m));
    if m.blocked.is_some() {
        return wrong;
    }
    let mut everything: Vec<&str> = known.to_vec();
    if !everything.contains(&m.key) {
        everything.push(m.key);
    }
    let mut alone = vec![m.key];
    alone.extend(m.needs.iter().map(|(need, _)| *need));
    alone.extend(m.parent);

    wrong.extend(kind_declarations(&m, &everything));
    // The provider's key is not known here, and a module must not depend on
    // it: it asks whether the Kind is bound, not who binds it.
    const SOME_PROVIDER: &str = "(provider)";
    let mut all_bound: Vec<(&str, &str)> = m
        .may_ask_kinds()
        .into_iter()
        .map(|kind| (kind, SOME_PROVIDER))
        .collect();
    let mut required: Vec<(&str, &str)> = m
        .requirements(&alone)
        .map(|r| (r.kind.name, SOME_PROVIDER))
        .collect();
    // The scaffold reads the file layer for every module, declared or not:
    // bound in the first run and not in the second, so both registrations
    // are checked.
    {
        use crate::kind::Kind as _;
        if !all_bound
            .iter()
            .any(|(kind, _)| *kind == crate::kind::ConfigSource::NAME)
        {
            all_bound.push((crate::kind::ConfigSource::NAME, SOME_PROVIDER));
        }
    }
    for (kind, _) in &m.provides {
        all_bound.push((kind.name, m.key));
        required.push((kind.name, m.key));
    }

    let mut asked: Vec<String> = Vec::new();
    let mut asked_kinds: Vec<&str> = Vec::new();
    let mut contributed: Vec<&str> = Vec::new();
    let tabs = m
        .contributions
        .iter()
        .filter(|(k, _, _)| k.name == <crate::AdminPanel as crate::kind::Kind>::NAME)
        .count();
    for (pass, (on, bound)) in [(&everything, &all_bound), (&alone, &required)]
        .into_iter()
        .enumerate()
    {
        let project =
            crate::Project::new("my-blog", "My Blog", on, &everything).with_bindings(bound);
        let mut s = crate::Scaffold::new();
        s.now_writing(m.key);
        module.contribute(&project, &mut s);
        s.check_slots(m.key, &m.categories);
        wrong.extend(s.problems().iter().cloned());
        asked.extend(project.asked_keys());
        asked_kinds.extend(project.asked_kinds());
        // A tab is declared, with its RBAC resource, by the module that
        // writes it; and a declared tab is written when the admin is there.
        let panels: String = s.slot(crate::Slot::AdminPanels).collect();
        if panels.contains(".panel(") && tabs == 0 {
            wrong.push(format!(
                "`{}` adds a tab to the admin and declares none: add \
                 `.contributes::<AdminPanel>(Tab::new(\"<resource>\", \"<what>\"), true)` \
                 to its manifest",
                m.key
            ));
        }
        if pass == 0 && tabs > 0 && panels.is_empty() {
            wrong.push(format!(
                "`{}` declares a tab and writes nothing into `Slot::AdminPanels` \
                 when the admin collects tabs",
                m.key
            ));
        }
        for slot in crate::Slot::ALL {
            if let Some(kind) = slot.contribution() {
                if s.slot_owners(slot).any(|owner| owner == m.key) {
                    contributed.push(kind);
                }
            }
        }
    }
    contributed.sort_unstable();
    contributed.dedup();
    for kind in &contributed {
        if !m.adds_to(kind) {
            wrong.push(format!(
                "`{}` writes the slot of {kind} and does not declare it: \
                 add `.contributes::<{kind}>(Contribution::new(\"{}\", \"<what it adds>\"), true)` \
                 to its manifest",
                m.key, m.key
            ));
        }
    }
    for (kind, _, _) in &m.contributions {
        if kind.collected_by.is_some() && !contributed.contains(&kind.name) {
            wrong.push(format!(
                "`{}` declares `contributes::<{kind}>()` and never writes its slot",
                m.key
            ));
        }
    }
    asked_kinds.sort_unstable();
    asked_kinds.dedup();
    let may_kinds = m.may_ask_kinds();
    for kind in &asked_kinds {
        if !may_kinds.contains(kind) && !m.gives(kind) {
            wrong.push(format!(
                "`{}` asks `project.provider::<{kind}>()` and does not declare it: \
                 add `.uses::<{kind}>(\"<what changes>\")` to its manifest",
                m.key
            ));
        }
    }
    // A Kind the generator collects is held by its slot above; it has no
    // collector to ask about.
    for (kind, _, _) in &m.contributions {
        if kind.collected_by.is_none() && !asked_kinds.contains(&kind.name) {
            wrong.push(format!(
                "`{}` contributes to {kind} and never asks `project.collector::<{kind}>()`",
                m.key
            ));
        }
    }
    for (kind, _) in &m.uses {
        if !asked_kinds.contains(&kind.name) {
            wrong.push(format!(
                "`{}` declares `uses::<{kind}>()` and never asks `project.provider::<{kind}>()`",
                m.key
            ));
        }
    }
    asked.sort();
    asked.dedup();
    let may = m.may_ask();
    for key in &asked {
        if key != m.key && !may.contains(&key.as_str()) {
            wrong.push(format!(
                "`{}` asks `project.has(\"{key}\")` and does not declare it: \
                 add `.adapts_to(\"{key}\", \"<what changes>\")` to its manifest",
                m.key
            ));
        }
    }
    for (key, _) in &m.adapts_to {
        if !asked.iter().any(|k| k == key) {
            wrong.push(format!(
                "`{}` declares `adapts_to(\"{key}\")` and never asks about it",
                m.key
            ));
        }
    }
    wrong.dedup();
    wrong
}

/// The rules on a manifest's Kinds that need no run: each reason is
/// written, a Kind is declared once per module, and a requirement is lifted
/// only by a key that exists.
/// The `Upgrade` declarations of `m` against its revision
/// (`docs/module-versions.md`, §5): one per revision from 2 to
/// `m.revision`, none past it or twice, a `why` on each, and each
/// `only_with` key declared with `adapts_to`, `needs` or `parent`.
pub fn upgrade_declarations(m: &crate::Manifest) -> Vec<String> {
    let mut wrong = Vec::new();
    let key = m.key;
    for n in 2..=m.revision {
        if !m.upgrades.iter().any(|u| u.to == n) {
            wrong.push(format!(
                "`{key}` is at revision {} and declares no upgrade to {n}: add \
                 `.upgrade(Upgrade::to({n}, \"<what changed>\"))` to its manifest; its \
                 `why` heads `brocanth upgrade`'s report for that revision",
                m.revision
            ));
        }
    }
    let mut seen: Vec<u32> = Vec::new();
    for u in &m.upgrades {
        if u.to == 0 || u.to > m.revision {
            wrong.push(format!(
                "`{key}` declares `Upgrade::to({})` and is at revision {}: an upgrade \
                 brings a revision from 1 to the module's own; bump `.revision()` or \
                 fix the number",
                u.to, m.revision
            ));
        }
        if seen.contains(&u.to) {
            wrong.push(format!(
                "`{key}` declares `Upgrade::to({})` twice: put every step of one \
                 revision in one upgrade",
                u.to
            ));
        }
        seen.push(u.to);
        if u.why.trim().is_empty() {
            wrong.push(format!(
                "`{key}`'s `Upgrade::to({})` has no `why`: say in one line what changed",
                u.to
            ));
        }
        for step in &u.steps {
            if let Some(with) = step.when() {
                let declared = m.adapts_to.iter().any(|(k, _)| *k == with)
                    || m.needs.iter().any(|(k, _)| *k == with)
                    || m.parent == Some(with);
                if !declared {
                    wrong.push(format!(
                        "`{key}`'s `Upgrade::to({})` has a step only with `{with}`, which \
                         its manifest does not name: add `.adapts_to(\"{with}\", ..)`",
                        u.to
                    ));
                }
            }
            if let crate::Step::Moved { from, to, .. } = step {
                if from == to || from.starts_with('/') || to.starts_with('/') {
                    wrong.push(format!(
                        "`{key}`'s `Upgrade::to({})` moves `{from}` to `{to}`: name two \
                         different paths relative to the project",
                        u.to
                    ));
                }
            }
        }
    }
    wrong
}

fn kind_declarations(m: &crate::Manifest, known: &[&str]) -> Vec<String> {
    let mut wrong = Vec::new();
    let mut named: Vec<(&str, &str)> = Vec::new();
    let declared = m
        .provides
        .iter()
        .map(|(k, why)| ("provides", *k, *why))
        .chain(m.requires.iter().map(|r| ("requires", r.kind, r.why)))
        .chain(m.uses.iter().map(|(k, why)| ("uses", *k, *why)));
    for (how, kind_ref, why) in declared {
        let kind = kind_ref.name;
        // A reader of a contribution point declares `uses` (robots reads
        // every `Mount`); only a provider of one is a mistake.
        if kind_ref.cardinality == crate::kind::Cardinality::Many && how != "uses" {
            wrong.push(format!(
                "`{}` declares `{how}::<{kind}>`, and {kind} takes many contributors: \
                 use `contributes::<{kind}>`",
                m.key
            ));
        }
        if why.is_empty() {
            wrong.push(format!(
                "`{}` declares `{how}::<{kind}>` and does not say why",
                m.key
            ));
        }
        if let Some((first, _)) = named.iter().find(|(_, k)| *k == kind) {
            wrong.push(format!(
                "`{}` declares `{first}::<{kind}>` and `{how}::<{kind}>`: keep one",
                m.key
            ));
        }
        named.push((how, kind));
    }
    let mut items: Vec<(&str, &str)> = Vec::new();
    for (kind, item, on) in &m.contributions {
        if kind.cardinality != crate::kind::Cardinality::Many {
            wrong.push(format!(
                "`{}` declares `contributes::<{kind}>`, and {kind} takes one provider: \
                 use `provides::<{kind}>`",
                m.key
            ));
        }
        if let Some((first, _)) = named.iter().find(|(_, k)| *k == kind.name) {
            wrong.push(format!(
                "`{}` declares `{first}::<{kind}>` and `contributes::<{kind}>`: keep one",
                m.key
            ));
        }
        if item.what.is_empty() {
            wrong.push(format!(
                "`{}` contributes `{}` to {kind} and does not say what it is",
                m.key, item.name
            ));
        }
        if !crate::Contribution::valid_name(item.name) {
            wrong.push(format!(
                "`{}` contributes `{}` to {kind}: a name (a tab's RBAC resource) is lower \
                 case letters, digits, `-` and `_`, so `<resource>.<level>` reads one way",
                m.key, item.name
            ));
        }
        if kind.collected_by.is_some() {
            // The generator collects it: one entry per module, its own,
            // always on.
            if item.name != m.key {
                wrong.push(format!(
                    "`{}` contributes `{}` to {kind}: name the entry after the module, \
                     `Contribution::new(\"{}\", ..)`, since a module adds only its own",
                    m.key, item.name, m.key
                ));
            }
            if !on {
                wrong.push(format!(
                    "`{}` contributes to {kind} with its toggle off: {} collects it in \
                     every project and the module file holds no toggle, so pass `true`",
                    m.key,
                    kind.collected_by.unwrap_or_default()
                ));
            }
        }
        if items.contains(&(kind.name, item.name)) {
            wrong.push(format!(
                "`{}` contributes `{}` to {kind} twice: each tab is one RBAC resource",
                m.key, item.name
            ));
        }
        items.push((kind.name, item.name));
    }
    let mut exported: Vec<&str> = Vec::new();
    for export in &m.exports {
        if export.what.is_empty() || export.values.is_empty() {
            wrong.push(format!(
                "`{}` exports `{}` with no values or no description",
                m.key, export.name
            ));
        }
        if exported.contains(&export.name) {
            wrong.push(format!("`{}` exports `{}` twice", m.key, export.name));
        }
        exported.push(export.name);
    }
    for r in &m.requires {
        for key in r.unless {
            if !known.contains(key) {
                wrong.push(format!(
                    "`{}` requires {} unless `{key}`, which no module declares",
                    m.key, r.kind
                ));
            }
        }
    }
    wrong
}

/// A generated project: `(path, contents)` per file, in the order the
/// generator wrote them.
pub type Files = [(String, String)];

/// One project as one string: every file, with its path above it.
///
/// The same shape as the CLI's own goldens, so a diff of one file shows a
/// line that moves between two generated files as one change.
pub fn snapshot(files: &Files) -> String {
    let mut out = String::new();
    for (path, contents) in files {
        out.push_str(&format!("===== {path} =====\n{contents}"));
        if !contents.ends_with('\n') {
            out.push('\n');
        }
    }
    out
}

/// Whether this run blesses goldens: `BROCANTH_BLESS` is set and not empty.
pub fn blessing() -> bool {
    std::env::var("BROCANTH_BLESS").is_ok_and(|v| !v.is_empty())
}

/// Whether this run builds and tests generated projects: `BROCANTH_BUILD`
/// is set and not empty.
pub fn building() -> bool {
    std::env::var("BROCANTH_BUILD").is_ok_and(|v| !v.is_empty())
}

/// Compares `actual` with the golden file at `path`, or writes it when
/// [`blessing`].
///
/// # Panics
///
/// When the file is missing or differs. The message names the first line
/// that differs and says how to bless.
pub fn golden(path: impl AsRef<Path>, actual: &str) {
    let path = path.as_ref();
    if blessing() {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)
                .unwrap_or_else(|e| panic!("cannot create {}: {e}", dir.display()));
        }
        std::fs::write(path, actual)
            .unwrap_or_else(|e| panic!("cannot write {}: {e}", path.display()));
        return;
    }
    let Ok(expected) = std::fs::read_to_string(path) else {
        panic!(
            "error: the golden file {} does not exist\n\
             help: run the test again with BROCANTH_BLESS=1, then read the file",
            path.display()
        );
    };
    if expected == actual {
        return;
    }
    panic!("{}", mismatch(path, &expected, actual));
}

/// Hold each module's revision to its output (`docs/module-versions.md`,
/// MV3): compare `have`, one `(key, revision, fingerprint)` per module
/// from `brocanth_cli::testing::fingerprints`, with the file at `path`
/// (`tests/revisions.toml`).
///
/// A fingerprint that changed at the same revision fails, bless or not:
/// the output changed, so a project at that revision no longer holds what
/// the generator writes. Bump `.revision()`, add `Upgrade::to(n, ..)`, then
/// run the test with `BROCANTH_BLESS=1`, which writes the new fingerprint
/// of each module whose revision moved, and of each new module.
///
/// # Panics
///
/// On each module whose output changed without a bump, whose revision went
/// back, or, without a bless, that the file does not hold as it is.
pub fn revisions(path: impl AsRef<Path>, have: &[(&str, u32, String)]) {
    let path = path.as_ref();
    let recorded = std::fs::read_to_string(path).unwrap_or_default();
    let (wrong, text) = revision_problems(&recorded, have, blessing());
    if blessing() && text != recorded {
        std::fs::write(path, &text)
            .unwrap_or_else(|e| panic!("cannot write {}: {e}", path.display()));
    }
    assert!(
        wrong.is_empty(),
        "{}:\n{}",
        path.display(),
        wrong.join("\n")
    );
}

/// The header of a `tests/revisions.toml`.
const REVISIONS_HEADER: &str = "\
# The revision of each module and a fingerprint of what it writes
# (docs/module-versions.md, MV3). A test compares them; do not edit.
# After an output change: bump `.revision()`, add `Upgrade::to(n, ..)`,
# then run the test with BROCANTH_BLESS=1, which records the fingerprint.
";

/// What [`revisions`] finds wrong, and the file a bless writes. With
/// `bless`, a moved revision or a new module is written and not wrong; an
/// unbumped change and a revision that went back stay wrong, and keep
/// their recorded line.
pub fn revision_problems(
    recorded: &str,
    have: &[(&str, u32, String)],
    bless: bool,
) -> (Vec<String>, String) {
    let mut old: Vec<(String, u32, String)> = Vec::new();
    for line in recorded.lines() {
        let Some((key, rest)) = line.split_once(" = { revision = ") else {
            continue;
        };
        let Some((rev, rest)) = rest.split_once(", fingerprint = \"") else {
            continue;
        };
        let (Ok(rev), Some(fp)) = (rev.parse::<u32>(), rest.strip_suffix("\" }")) else {
            continue;
        };
        old.push((key.trim_matches('"').to_string(), rev, fp.to_string()));
    }
    let bless_help = "run the test again with BROCANTH_BLESS=1 to record it";
    let mut wrong = Vec::new();
    let mut next: Vec<(String, u32, String)> = Vec::new();
    for (key, revision, fingerprint) in have {
        let was = old.iter().find(|(k, _, _)| k == key);
        let keep = match was {
            None => {
                if !bless {
                    wrong.push(format!("`{key}` has no fingerprint\n  help: {bless_help}"));
                }
                false
            }
            Some((_, rev, fp)) if rev == revision && fp == fingerprint => false,
            Some((_, rev, _)) if rev == revision => {
                wrong.push(format!(
                    "`{key}` writes other output at revision {revision}\n  help: bump \
                     `.revision({})` and add `Upgrade::to({}, \"<what changed>\")` (with a \
                     step for what a regeneration cannot do), then {bless_help}",
                    revision + 1,
                    revision + 1
                ));
                true
            }
            Some((_, rev, _)) if rev > revision => {
                wrong.push(format!(
                    "`{key}` went back from revision {rev} to {revision}\n  help: a revision \
                     only goes up; set `.revision()` to {} or more",
                    rev + 1
                ));
                true
            }
            Some((_, rev, _)) => {
                if !bless {
                    wrong.push(format!(
                        "`{key}` moved from revision {rev} to {revision}\n  help: {bless_help}"
                    ));
                }
                false
            }
        };
        next.push(match (keep, was) {
            (true, Some(was)) => was.clone(),
            _ => (key.to_string(), *revision, fingerprint.clone()),
        });
    }
    for (key, _, _) in &old {
        if !have.iter().any(|(k, _, _)| k == key) && !bless {
            wrong.push(format!(
                "`{key}` is in the file and writes nothing now\n  help: {bless_help}, \
                 which drops its line"
            ));
        }
    }
    next.sort();
    let mut text = REVISIONS_HEADER.to_string();
    text.push('\n');
    for (key, revision, fingerprint) in next {
        text.push_str(&format!(
            "{key} = {{ revision = {revision}, fingerprint = \"{fingerprint}\" }}\n"
        ));
    }
    (wrong, text)
}

/// The message for a golden file that differs from what was generated.
fn mismatch(path: &Path, expected: &str, actual: &str) -> String {
    let first = expected
        .lines()
        .map(Some)
        .chain(std::iter::repeat(None))
        .zip(actual.lines().map(Some).chain(std::iter::repeat(None)))
        .take_while(|(a, b)| a.is_some() || b.is_some())
        .enumerate()
        .find(|(_, (a, b))| a != b)
        .map(|(at, (a, b))| (at + 1, a.unwrap_or("<end>"), b.unwrap_or("<end>")));
    // `lines()` hides a final newline and a `\r`, so two texts can differ
    // with every line equal. Say so, rather than "line 0" and two blanks.
    let Some((line, want, got)) = first else {
        let what = if expected.contains('\r') != actual.contains('\r') {
            "the line endings (CRLF against LF)"
        } else {
            "the newline at the end of the file"
        };
        return format!(
            "error: the generated project differs from {} only in {what}\n\
             \x20 golden:    {} bytes\n\
             \x20 generated: {} bytes\n\
             help: if the change is intended, run with BROCANTH_BLESS=1 and read the diff \
             before you commit it",
            path.display(),
            expected.len(),
            actual.len()
        );
    };
    format!(
        "error: the generated project differs from {} at line {line}\n\
         \x20 golden:    {want}\n\
         \x20 generated: {got}\n\
         help: if the change is intended, run with BROCANTH_BLESS=1 and read the diff \
         before you commit it",
        path.display()
    )
}

/// The Rust files in `files` that rustfmt would change, or cannot parse.
///
/// `None` when rustfmt is not on `PATH`.
///
/// Through `--emit stdout` and a comparison, not `--check`: `--check` exits
/// 0 with an empty output for a file it cannot parse, which reads as a
/// formatted file.
pub fn unformatted(files: &Files) -> Option<Vec<String>> {
    Command::new("rustfmt").arg("--version").output().ok()?;
    let mut wrong = Vec::new();
    for (path, source) in files {
        if !path.ends_with(".rs") {
            continue;
        }
        match rustfmt(source) {
            Ok(formatted) if formatted == *source => {}
            Ok(_) => wrong.push(path.clone()),
            Err(()) => wrong.push(format!("{path} (rustfmt cannot parse it)")),
        }
    }
    Some(wrong)
}

/// `source` through rustfmt, with the edition the generated projects use.
fn rustfmt(source: &str) -> Result<String, ()> {
    let mut child = Command::new("rustfmt")
        .args(["--edition", "2021", "--emit", "stdout"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| ())?;
    child
        .stdin
        .take()
        .ok_or(())?
        .write_all(source.as_bytes())
        .map_err(|_| ())?;
    let done = child.wait_with_output().map_err(|_| ())?;
    if !done.status.success() {
        return Err(());
    }
    let out = String::from_utf8_lossy(&done.stdout);
    // Some rustfmt builds label the stream with `<stdin>:` first.
    Ok(out.strip_prefix("<stdin>:\n").unwrap_or(&out).to_string())
}

/// Checks that every Rust file in `files` passes its first `cargo fmt`
/// unchanged.
///
/// Prints a line and passes when rustfmt is not on `PATH`, so a machine
/// without it still runs the other checks.
///
/// # Panics
///
/// When a file is not formatted. The message names each file.
pub fn assert_formatted(files: &Files) {
    match unformatted(files) {
        None => eprintln!("skipped: rustfmt is not on PATH"),
        Some(wrong) if wrong.is_empty() => {}
        Some(wrong) => panic!(
            "error: rustfmt changes these generated files:\n  {}\n\
             help: write the text in the shape rustfmt gives it; for a hooking \
             plugin, use `snippet::hooking_line`",
            wrong.join("\n  ")
        ),
    }
}

/// Writes `files` under `dir`, creating the directories they need.
pub fn write(dir: &Path, files: &Files) -> std::io::Result<()> {
    for (path, contents) in files {
        let full = dir.join(path);
        if let Some(parent) = full.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(full, contents)?;
    }
    Ok(())
}

/// A test's own directory, deleted when the test passes.
///
/// A test that writes a server, a backup or a project under
/// `CARGO_TARGET_TMPDIR` holds one from the start of the test. At the end
/// of the test it deletes the directory. When the test panics (it failed)
/// it keeps the directory for a look and prints its path. Without it,
/// each run left gigabytes in `target/tmp`.
///
/// Declare it before the servers and children that use the directory:
/// locals drop in reverse order, so they stop before the delete.
///
/// ```
/// let dir = brocanth_scaffold::testing::ScratchDir::new(
///     std::env::temp_dir().join("brocanth-scratch-doc"),
/// );
/// std::fs::create_dir_all(dir.join("data")).unwrap();
/// assert!(dir.join("data").is_dir());
/// ```
#[derive(Debug)]
pub struct ScratchDir(PathBuf);

impl ScratchDir {
    /// Takes `path` in charge. It creates nothing: the test does.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self(path.into())
    }

    /// The directory.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl std::ops::Deref for ScratchDir {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl AsRef<Path> for ScratchDir {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!(
                "kept {} (the test failed)\nhelp: read it, then delete it",
                self.0.display()
            );
        } else if let Err(e) = std::fs::remove_dir_all(&self.0) {
            if e.kind() != std::io::ErrorKind::NotFound {
                eprintln!("could not delete {}: {e}", self.0.display());
            }
        }
    }
}

/// A `cargo` command for a generated project, run from a test.
///
/// `cargo test` gives the test process the variables of the crate under
/// test: `CARGO_MANIFEST_DIR`, `CARGO_PKG_NAME` and others. A cargo started
/// from that process inherits them, and a build script that reruns when one
/// changes (`ring` does, for `CARGO_MANIFEST_DIR`) reruns at each test of
/// another crate, with every crate above it. In a shared target directory,
/// that rebuilt `ring`, `rustls` and `sqlx` again and again. This command
/// leaves those variables out, so each project sees the same environment.
/// It also leaves out `CARGO_TARGET_DIR`: the caller names the target
/// directory. `BROCANTH_BUILD_DEBUG`, when set, becomes the debug info of
/// the dev and test profiles of the generated project only: the test
/// binaries of this workspace keep theirs.
#[must_use]
pub fn cargo() -> Command {
    command(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
}

/// A command for `program` with the environment of [`cargo`]: the test's
/// own cargo variables left out, and `BROCANTH_BUILD_DEBUG` as the debug
/// info of the dev and test profiles. For a program that starts cargo on
/// a generated project itself, such as the `brocanth` binary: `brocanth
/// check` builds the project to run its `check` command.
#[must_use]
pub fn command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut command = Command::new(program);
    if let Some(debug) = std::env::var_os("BROCANTH_BUILD_DEBUG").filter(|d| !d.is_empty()) {
        command
            .env("CARGO_PROFILE_DEV_DEBUG", &debug)
            .env("CARGO_PROFILE_TEST_DEBUG", &debug);
    }
    for (name, _) in std::env::vars_os() {
        let name = name.to_string_lossy();
        let of_the_test = [
            "CARGO_MANIFEST_",
            "CARGO_PKG_",
            "CARGO_BIN_",
            "CARGO_CRATE_",
            "CARGO_PRIMARY_PACKAGE",
            "CARGO_TARGET_DIR",
            "CARGO_TARGET_TMPDIR",
        ]
        .iter()
        .any(|prefix| name.starts_with(prefix));
        if of_the_test {
            command.env_remove(&*name);
        }
    }
    command
}

/// Deletes what the project in `dir` built for itself in `target`: every
/// artifact of its package, by `cargo clean --package`. Its dependencies
/// stay.
///
/// The project's own crates rebuild at each build anyway: its files are
/// new each time. Left in a shared target directory they pile up, tens to
/// hundreds of megabytes per project, and in a copy-on-write clone of that
/// directory each one is new disk. Cargo deletes the package under every
/// hash, so an older project of the same name goes too.
///
/// Call it only while no other build of a project of that name uses
/// `target`: [`build`] calls it inside its turn.
pub fn clean(dir: &Path, target: &Path) {
    let Ok(manifest) = std::fs::read_to_string(dir.join("Cargo.toml")) else {
        return;
    };
    let Some(name) = package_name(&manifest) else {
        return;
    };
    // Best effort: a failure costs disk, not correctness.
    let _ = cargo()
        .args(["clean", "--quiet", "--package", &name])
        .env("CARGO_TARGET_DIR", target)
        .current_dir(dir)
        .output();
}

/// The `name` of a project's package: the first `name = "..."` line of its
/// manifest, which the generator writes under `[package]`.
fn package_name(manifest: &str) -> Option<String> {
    manifest
        .lines()
        .find_map(|line| line.strip_prefix("name = \""))
        .and_then(|rest| rest.strip_suffix('"'))
        .map(str::to_string)
}

/// Gives the project in `dir` the versions of the workspace whose test
/// builds it: the first `Cargo.lock` above `CARGO_MANIFEST_DIR`, which
/// `cargo test` sets for the test process. For a brocanth crate that is
/// this repository's `Cargo.lock`; for a module crate elsewhere, its own.
/// With no such file it does nothing, and cargo resolves as before.
///
/// Without a lock, each build resolved the newest crates.io versions: a
/// new `syn` release during one run rebuilt every crate above it in every
/// worker, and two runs of the same code could build different versions.
/// With one, the versions change only when the workspace's `Cargo.lock`
/// does, and a warm target directory stays warm.
///
/// Cargo keeps every locked version the project uses, drops the rest and
/// adds the project's own package. It resolves offline first, from the
/// registry index the workspace's own builds left on the machine, and
/// online only when that index lacks an entry. Then the project's lock is
/// checked: a package that the workspace's lock does not hold fails the
/// build, so a version is never picked in silence. Build with `--locked`
/// after it: the lock is then complete, and cargo may not change it.
///
/// # Errors
///
/// When the lock cannot be copied, cargo cannot resolve the project, or
/// the project needs a package that the workspace's lock does not hold.
pub fn pin(dir: &Path) -> Result<(), String> {
    let Some(lock) = std::env::var_os("CARGO_MANIFEST_DIR").and_then(|start| {
        Path::new(&start)
            .ancestors()
            .map(|d| d.join("Cargo.lock"))
            .find(|p| p.is_file())
    }) else {
        return Ok(());
    };
    let workspace =
        std::fs::read_to_string(&lock).map_err(|e| format!("{}: {e}", lock.display()))?;
    let ours = dir.join("Cargo.lock");
    std::fs::write(&ours, &workspace).map_err(|e| format!("{}: {e}", ours.display()))?;
    let resolve = |offline: bool| {
        let mut command = cargo();
        command
            .args(["update", "--workspace", "--quiet"])
            .current_dir(dir);
        if offline {
            command.arg("--offline");
        }
        command.output().map_err(|e| format!("cargo: {e}"))
    };
    let mut out = resolve(true)?;
    if !out.status.success() {
        out = resolve(false)?;
    }
    if !out.status.success() {
        return Err(format!(
            "error: cargo cannot resolve the generated project in {} from {}\n{}\n\
             help: run `cargo update --workspace` there to read the error in place",
            dir.display(),
            lock.display(),
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    let resolved =
        std::fs::read_to_string(&ours).map_err(|e| format!("{}: {e}", ours.display()))?;
    let known = locked_packages(&workspace);
    // A package with no source is on disk by path: the project's own, a
    // brocanth crate, or a local checkout a test points a git dependency
    // to (jt, zod). A lock cannot pin files on disk, so only the packages
    // with a source (a registry or a git commit) are checked; the path
    // packages' own dependencies have one and are checked with them.
    let added: Vec<String> = locked_packages(&resolved)
        .into_iter()
        .filter(|p| !known.contains(p))
        .filter(|(_, _, source)| !source.is_empty())
        .map(|(name, version, source)| format!("  {name} {version} {source}"))
        .collect();
    if added.is_empty() {
        return Ok(());
    }
    Err(format!(
        "error: the generated project in {} needs packages that {} does not hold:\n{}\n\
         help: add each crate, with the version requirement the module writes, to the \
         [dev-dependencies] of the crate whose module writes it, and commit the new \
         Cargo.lock (docs/tooling.md \"Pinned versions of the generated projects\")",
        dir.display(),
        lock.display(),
        added.join("\n")
    ))
}

/// Each `[[package]]` of a `Cargo.lock`, as `(name, version, source)`; the
/// source is empty for a path package.
fn locked_packages(lock: &str) -> std::collections::BTreeSet<(String, String, String)> {
    let mut out = std::collections::BTreeSet::new();
    for block in lock.split("[[package]]").skip(1) {
        let field = |key: &str| {
            block
                .lines()
                .find_map(|l| l.strip_prefix(key))
                .and_then(|rest| rest.strip_prefix(" = \""))
                .and_then(|rest| rest.strip_suffix('"'))
                .unwrap_or_default()
                .to_string()
        };
        out.insert((field("name"), field("version"), field("source")));
    }
    out
}

/// The shared target directory of the generated builds:
/// `BROCANTH_BUILD_TARGET`, or `None` when each project builds in its own.
#[must_use]
pub fn build_target() -> Option<PathBuf> {
    std::env::var_os("BROCANTH_BUILD_TARGET")
        .filter(|t| !t.is_empty())
        .map(PathBuf::from)
}

/// This process's turn at the shared target directory, held until the
/// guard drops; `None` when there is no shared target ([`build_target`]).
/// [`build`] takes it for each project. A test that builds a project on
/// disk by itself takes it around its cargo runs.
///
/// Cargo leaves a root package's path out of its hash, so two projects
/// named alike share one test binary in a shared target directory, and
/// cargo judges it fresh by the mtimes of the sources. A project written
/// outside the turn needs a package name that no other test of the
/// process builds.
pub fn build_turn() -> Option<std::sync::MutexGuard<'static, ()>> {
    static SHARED: Mutex<()> = Mutex::new(());
    build_target().map(|_| SHARED.lock().unwrap_or_else(PoisonError::into_inner))
}

/// Writes the project into a fresh directory under the system's temporary
/// directory and runs `cargo test` in it: cargo builds the project, then
/// runs the tests the generator wrote into it. A build alone proves the
/// code compiles, not that the project passes its own tests. The directory
/// is deleted when the tests pass, and kept for a look when they fail.
/// The project builds the versions of the workspace's `Cargo.lock`: see
/// [`pin`].
///
/// The project must name its brocanth crates by path or by a source cargo
/// can reach. `brocanth_cli::testing::generate_for_build` writes path
/// dependencies on the checkout it was compiled in.
///
/// # Errors
///
/// When a file cannot be written, the project does not build, or a test
/// fails. The error holds cargo's output.
pub fn build(files: &Files) -> Result<(), String> {
    let name = files
        .iter()
        .find(|(path, _)| path == "Cargo.toml")
        .and_then(|(_, text)| package_name(text))
        .unwrap_or_else(|| "project".to_string());
    // Tests run in parallel in one process, so the process id alone names
    // one directory for all of them: a counter keeps each call apart.
    static CALLS: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "brocanth-testing-{name}-{}-{}",
        std::process::id(),
        CALLS.fetch_add(1, Ordering::Relaxed)
    ));
    // Cargo leaves a root package's path out of its hash, so two projects
    // named alike share one test binary in a shared target directory, and
    // cargo judges it fresh by the mtimes of the sources. One shared build
    // at a time, with the files written inside the turn: files written
    // while another build ran are older than its binary, and cargo would
    // run that binary for this project.
    let shared = build_target();
    let _turn = build_turn();
    if dir.exists() {
        std::fs::remove_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    write(&dir, files).map_err(|e| format!("{}: {e}", dir.display()))?;
    pin(&dir)?;
    // Not the target directory of the test that runs it, so the build does
    // not wait on that lock: the project's own, or `BROCANTH_BUILD_TARGET`.
    let run = |args: &[&str]| {
        let mut command = cargo();
        command.args(args).current_dir(&dir);
        if let Some(target) = &shared {
            command.env("CARGO_TARGET_DIR", target);
        }
        command.output().map_err(|e| format!("cargo: {e}"))
    };
    // `--locked`: `pin` gave the project a complete lock.
    let mut out = run(&["test", "--quiet", "--locked"])?;
    // `cargo test` builds no binary whose tests it does not run: a second
    // binary that runs the application (`Scaffold::app_binary`) has
    // `test = false`. Built here, so it compiles at least once.
    let untested = files
        .iter()
        .any(|(path, text)| path == "Cargo.toml" && text.contains("\ntest = false\n"));
    if out.status.success() && untested {
        out = run(&["build", "--bins", "--quiet", "--locked"])?;
    }
    if out.status.success() {
        // Inside the turn: no other build of this process uses the target.
        if let Some(target) = &shared {
            clean(&dir, Path::new(target));
        }
        // A target directory of a few gigabytes per project.
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    } else {
        Err(format!(
            "error: the generated project in {} does not build or fails its tests\n{}{}\n\
             help: open the directory and run `cargo test` to read the error in place",
            dir.display(),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Category, Manifest, Module, PgPool, Project, Scaffold};

    #[test]
    fn a_lock_reads_as_name_version_and_source() {
        let lock = "version = 4\n\n\
            [[package]]\nname = \"my-blog\"\nversion = \"0.1.0\"\ndependencies = [\n \"qrcode\",\n]\n\n\
            [[package]]\nname = \"qrcode\"\nversion = \"0.14.1\"\n\
            source = \"registry+https://github.com/rust-lang/crates.io-index\"\nchecksum = \"d6\"\n";
        let got: Vec<_> = locked_packages(lock).into_iter().collect();
        let own = |a: &str, b: &str, c: &str| (a.to_string(), b.to_string(), c.to_string());
        assert_eq!(
            got,
            [
                own("my-blog", "0.1.0", ""),
                own(
                    "qrcode",
                    "0.14.1",
                    "registry+https://github.com/rust-lang/crates.io-index"
                ),
            ]
        );
    }

    #[test]
    fn an_upgrade_chain_with_a_hole_a_stray_or_an_undeclared_module_is_wrong() {
        use crate::Upgrade;
        let m = Manifest::new("x", "x")
            .revision(3)
            .adapts_to("rls", "with rls")
            .upgrade(Upgrade::to(3, "three").run("make", "why").only_with("rls"));
        let wrong = upgrade_declarations(&m);
        assert_eq!(wrong.len(), 1, "{wrong:?}");
        assert!(wrong[0].contains("declares no upgrade to 2"), "{wrong:?}");

        let m = m.upgrade(Upgrade::to(2, "two"));
        assert!(upgrade_declarations(&m).is_empty());

        let m = m
            .upgrade(Upgrade::to(4, "four"))
            .upgrade(Upgrade::to(2, "again").manual("x", "y").only_with("auth"));
        let wrong = upgrade_declarations(&m).join("\n");
        assert!(
            wrong.contains("`Upgrade::to(4)` and is at revision 3"),
            "{wrong}"
        );
        assert!(wrong.contains("`Upgrade::to(2)` twice"), "{wrong}");
        assert!(wrong.contains("only with `auth`"), "{wrong}");
        // A step to 1, for a project from before revisions, is allowed.
        let one = Manifest::new("y", "y").upgrade(Upgrade::to(1, "before revisions"));
        assert!(upgrade_declarations(&one).is_empty());
    }

    #[test]
    fn an_output_change_without_a_bump_fails_even_with_a_bless() {
        let have = [("a", 1, "1111".to_string()), ("b", 2, "2222".to_string())];
        let (wrong, text) = revision_problems("", &have, true);
        assert!(wrong.is_empty(), "{wrong:?}");
        let (wrong, again) = revision_problems(&text, &have, false);
        assert!(wrong.is_empty(), "{wrong:?}");
        assert_eq!(again, text);
        assert!(text.contains("a = { revision = 1, fingerprint = \"1111\" }\n"));

        // `a` changed its output and kept its revision: wrong, and a bless
        // keeps the old line.
        let changed = [("a", 1, "9999".to_string()), ("b", 2, "2222".to_string())];
        for bless in [false, true] {
            let (wrong, out) = revision_problems(&text, &changed, bless);
            assert_eq!(wrong.len(), 1, "{wrong:?}");
            assert!(wrong[0].contains("bump `.revision(2)`"), "{}", wrong[0]);
            assert!(wrong[0].contains("Upgrade::to(2,"), "{}", wrong[0]);
            assert!(out.contains("fingerprint = \"1111\""));
        }

        // Bumped: wrong until a bless records it.
        let bumped = [("a", 2, "9999".to_string()), ("b", 2, "2222".to_string())];
        let (wrong, _) = revision_problems(&text, &bumped, false);
        assert!(wrong[0].contains("moved from revision 1 to 2"), "{wrong:?}");
        let (wrong, out) = revision_problems(&text, &bumped, true);
        assert!(wrong.is_empty(), "{wrong:?}");
        assert!(out.contains("a = { revision = 2, fingerprint = \"9999\" }"));

        // Back down, or gone.
        let (wrong, _) = revision_problems(&out, &[("a", 1, "9999".to_string())], false);
        let wrong = wrong.join("\n");
        assert!(wrong.contains("went back from revision 2 to 1"), "{wrong}");
        assert!(
            wrong.contains("`b` is in the file and writes nothing now"),
            "{wrong}"
        );
    }

    /// A module for the Kind rules: a manifest, and a `contribute` that asks
    /// for the pool or not.
    struct Asks {
        manifest: fn() -> Manifest,
        asks: bool,
    }

    impl Module for Asks {
        fn manifest(&self) -> Manifest {
            (self.manifest)()
        }
        fn contribute(&self, project: &Project, _: &mut Scaffold) {
            if self.asks {
                let _ = project.provider::<PgPool>();
            }
        }
    }

    fn base() -> Manifest {
        Manifest::new("thing", "a test module").category(Category::Enhancer)
    }

    fn check(manifest: fn() -> Manifest, asks: bool) -> Vec<String> {
        check_module(&Asks { manifest, asks }, &["thing", "thing-memory"])
    }

    #[test]
    fn a_kind_asked_must_be_declared_and_a_kind_used_must_be_asked() {
        let wrong = check(base, true);
        assert!(
            wrong[0].contains("asks `project.provider::<PgPool>()` and does not declare it"),
            "{wrong:?}"
        );
        let wrong = check(|| base().uses::<PgPool>("rows"), false);
        assert!(wrong[0].contains("never asks"), "{wrong:?}");
        assert!(check(|| base().uses::<PgPool>("rows"), true).is_empty());
        // A requirement may be asked, and need not be.
        assert!(check(|| base().requires::<PgPool>("rows"), true).is_empty());
        assert!(check(|| base().requires::<PgPool>("rows"), false).is_empty());
    }

    #[test]
    fn a_kind_is_declared_once_with_a_reason_and_lifted_by_a_known_key() {
        let wrong = check(
            || base().requires::<PgPool>("rows").uses::<PgPool>("rows"),
            true,
        );
        assert!(wrong.iter().any(|w| w.contains("keep one")), "{wrong:?}");
        let wrong = check(|| base().requires::<PgPool>(""), false);
        assert!(
            wrong.iter().any(|w| w.contains("does not say why")),
            "{wrong:?}"
        );
        let wrong = check(
            || base().requires_unless::<PgPool>(&["nope"], "rows"),
            false,
        );
        assert!(
            wrong.iter().any(|w| w.contains("unless `nope`")),
            "{wrong:?}"
        );
        assert!(check(
            || base().requires_unless::<PgPool>(&["thing-memory"], "rows"),
            false
        )
        .is_empty());
    }

    /// The pool is bound in the second run only when it is required there,
    /// so a module sees both branches of a `uses`.
    #[test]
    fn a_used_kind_is_seen_bound_and_unbound() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static BOUND: AtomicUsize = AtomicUsize::new(0);
        static UNBOUND: AtomicUsize = AtomicUsize::new(0);
        struct Counts;
        impl Module for Counts {
            fn manifest(&self) -> Manifest {
                base().uses::<PgPool>("rows")
            }
            fn contribute(&self, project: &Project, _: &mut Scaffold) {
                match project.provider::<PgPool>() {
                    Some(_) => BOUND.fetch_add(1, Ordering::SeqCst),
                    None => UNBOUND.fetch_add(1, Ordering::SeqCst),
                };
            }
        }
        assert!(check_module(&Counts, &["thing"]).is_empty());
        assert_eq!(BOUND.load(Ordering::SeqCst), 1);
        assert_eq!(UNBOUND.load(Ordering::SeqCst), 1);
    }

    /// A module that writes an AGENTS.md section, declared or not.
    struct Writes {
        manifest: fn() -> Manifest,
        writes: bool,
    }

    impl Module for Writes {
        fn manifest(&self) -> Manifest {
            (self.manifest)()
        }
        fn contribute(&self, _: &Project, s: &mut Scaffold) {
            if self.writes {
                s.at(crate::Slot::AgentsSections).block("## Thing\n");
            }
        }
    }

    #[test]
    fn a_contribution_slot_written_must_be_declared_and_a_declared_one_written() {
        use crate::AgentsSection;
        let wrong = check_module(
            &Writes {
                manifest: base,
                writes: true,
            },
            &["thing"],
        );
        assert!(
            wrong[0].contains("writes the slot of AgentsSection and does not declare it"),
            "{wrong:?}"
        );
        let declared = || {
            base().contributes::<AgentsSection>(crate::Contribution::new("thing", "a rule"), true)
        };
        let wrong = check_module(
            &Writes {
                manifest: declared,
                writes: false,
            },
            &["thing"],
        );
        assert!(wrong[0].contains("never writes its slot"), "{wrong:?}");
        assert!(check_module(
            &Writes {
                manifest: declared,
                writes: true
            },
            &["thing"]
        )
        .is_empty());
        // A Kind that takes one provider is not a contribution point.
        let wrong = check(
            || base().contributes::<PgPool>(crate::Contribution::new("pool", "a pool"), true),
            false,
        );
        assert!(
            wrong.iter().any(|w| w.contains("takes one provider")),
            "{wrong:?}"
        );
        let wrong = check(|| base().provides::<AgentsSection>("a rule"), false);
        assert!(wrong.iter().any(|w| w.contains("takes many")), "{wrong:?}");
        // The generator collects it: the entry is the module's own, and on.
        let wrong = check(
            || {
                base().contributes::<AgentsSection>(
                    crate::Contribution::new("other", "a rule"),
                    false,
                )
            },
            false,
        );
        assert!(
            wrong
                .iter()
                .any(|w| w.contains("name the entry after the module")),
            "{wrong:?}"
        );
        assert!(
            wrong.iter().any(|w| w.contains("with its toggle off")),
            "{wrong:?}"
        );
    }

    #[test]
    fn an_export_has_values_a_description_and_one_name() {
        let wrong = check(|| base().exports("paths", &[], "the paths"), false);
        assert!(wrong.iter().any(|w| w.contains("no values")), "{wrong:?}");
        let wrong = check(
            || {
                base()
                    .exports("paths", &["/a"], "a")
                    .exports("paths", &["/b"], "b")
            },
            false,
        );
        assert!(wrong.iter().any(|w| w.contains("twice")), "{wrong:?}");
        assert!(check(|| base().exports("paths", &["/a"], "the paths"), false).is_empty());
    }

    fn files(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(p, c)| (p.to_string(), c.to_string()))
            .collect()
    }

    #[test]
    fn a_mismatch_in_the_final_newline_or_line_endings_is_named() {
        let path = Path::new("g.txt");
        let newline = mismatch(path, "a\nb\n", "a\nb");
        assert!(newline.contains("newline at the end"), "{newline}");
        assert!(
            newline.contains("4 bytes") && newline.contains("3 bytes"),
            "{newline}"
        );
        let crlf = mismatch(path, "a\nb\n", "a\r\nb\r\n");
        assert!(crlf.contains("CRLF"), "{crlf}");
        assert!(mismatch(path, "a\n", "b\n").contains("at line 1"));
    }

    #[test]
    fn a_snapshot_puts_each_path_above_its_file() {
        let text = snapshot(&files(&[("a.rs", "fn a() {}"), ("b.toml", "x = 1\n")]));
        assert_eq!(
            text,
            "===== a.rs =====\nfn a() {}\n===== b.toml =====\nx = 1\n"
        );
    }

    #[test]
    fn the_formatting_check_names_a_file_rustfmt_changes_or_cannot_read() {
        let Some(wrong) = unformatted(&files(&[
            ("good.rs", "fn main() {}\n"),
            ("bad.rs", "fn main(){}\n"),
            ("broken.rs", "fn main() { }}\n"),
            ("not-rust.toml", "fn main(){}\n"),
        ])) else {
            eprintln!("skipped: rustfmt is not on PATH");
            return;
        };
        assert_eq!(wrong, ["bad.rs", "broken.rs (rustfmt cannot parse it)"]);
    }

    #[test]
    fn every_hooking_line_shape_is_what_rustfmt_writes() {
        // The statement lands inside a function body at 8 columns, so it is
        // checked there. A short type takes the folded form, a long one
        // the broken form, and a chain keeps its own breaks.
        for (ty, config) in [
            ("a::B", "a::BConfig::default()"),
            (
                "brocanth_correlation::Correlation",
                "brocanth_correlation::CorrelationConfig::default()",
            ),
            (
                "brocanth_correlation::Correlation",
                "brocanth_correlation::CorrelationConfig::default()\n    \
                 .header(\"x-request-id-from-the-proxy\")\n    \
                 .generate(true)",
            ),
        ] {
            let source = format!(
                "fn f() {{\n    {{\n{}    }}\n}}\n",
                crate::snippet::hooking_line(ty, config)
            );
            if let Some(wrong) = unformatted(&files(&[("f.rs", &source)])) {
                assert!(wrong.is_empty(), "rustfmt changes:\n{source}");
            }
        }
    }

    #[test]
    fn every_plugin_registration_shape_is_what_rustfmt_writes() {
        // The one registration form, for a short key, a long one, and a
        // plugin with no declared setting.
        for (key, ty, settings) in [
            ("db", "Database", true),
            ("oauth_client", "OauthClient", true),
            ("observability", "Observe", true),
            ("model", "Model", false),
        ] {
            let mut s = crate::Scaffold::new();
            s.now_writing(key);
            let everything = [key];
            let project = crate::Project::new("my-blog", "My Blog", &everything, &everything);
            let declared = if settings {
                vec![crate::Setting::bool("on", true, "On.")]
            } else {
                Vec::new()
            };
            crate::snippet::configurable(&mut s, &project, key, ty, declared);
            let source = format!(
                "fn f() {{\n    {{\n{}    }}\n}}\n",
                s.slot(crate::Slot::AppPlugins).collect::<String>()
            );
            if let Some(wrong) = unformatted(&files(&[("f.rs", &source)])) {
                assert!(wrong.is_empty(), "rustfmt changes:\n{source}");
            }
        }
    }
}
