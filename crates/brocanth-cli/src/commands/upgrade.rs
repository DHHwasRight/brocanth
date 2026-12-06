//! `brocanth upgrade` -- bring a project to what this brocanth writes
//! (`docs/module-versions.md`, §6).
//!
//! The project records which revision of each module wrote it
//! (`brocanth.toml`) and the text the generator wrote into each file of the
//! developer's (`brocanth.lock`). This command generates the project again
//! with the recorded modules, compares, and sorts each difference into a
//! class:
//!
//! * **auto**: a file nobody edited, an owned file with a good digest, a
//!   file that is new, or what a shared file lacks. `--apply` writes it.
//! * **manual**: an edit of the developer's that brocanth also changed, a
//!   file with no record, a migration. Printed with its diff and a `help:`
//!   line; never written.
//! * **yours** and **kept-deleted**: the developer changed or deleted a
//!   file that brocanth did not change. Nothing to do.
//! * **pending**: a manual step an earlier `--apply` recorded and nobody
//!   has marked done with `--done <module>@<rev>`.
//!
//! It is a report, and it writes nothing (MV9). `--apply`, which writes
//! the auto rows, is phase 4 of `docs/module-versions.md`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Args;
use serde::Serialize;
use toml_edit::{DocumentMut, Item};

use crate::commands::add::{self, read_error, toml_error, Record};
use crate::commands::create::{self, Answers};
use crate::commands::Outcome;
use crate::lock::Lock;
use crate::owned::{self, Kind};
use crate::ui::{Diagnostic, Ui};

#[derive(Args)]
pub struct UpgradeArgs {
    /// Print the report as JSON, one object per row
    #[arg(long)]
    pub json: bool,
    /// Exit 1 when anything is behind or pending (for CI)
    #[arg(long)]
    pub check: bool,
}

/// The name of the core generator in the report and in `[pending]`.
const CORE: &str = "core";

pub fn run(ui: &Ui, dir: Option<&Path>, args: UpgradeArgs) -> Outcome {
    let start = match dir {
        Some(dir) => dir.to_path_buf(),
        None => std::env::current_dir().map_err(|e| {
            vec![
                Diagnostic::error("cwd", format!("cannot read the current directory: {e}"))
                    .help("`cd` into the project again, or pass it with `-C <DIR>`"),
            ]
        })?,
    };
    let root = super::delegate::project_root(&start)?;
    let plan = plan(&root, crate::COMMIT)?;

    if args.json {
        ui.result(json(&plan.report));
    } else {
        ui.result(text(&plan.report).trim_end());
    }
    if args.check && plan.report.behind_or_pending() {
        return Ok(ExitCode::FAILURE);
    }
    Ok(ExitCode::SUCCESS)
}

// -- the report -------------------------------------------------------------

/// What a row asks of the developer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Class {
    /// `--apply` writes it.
    Auto,
    /// The developer does it; `--apply` records it in `[pending]`.
    Manual,
    /// The developer changed it, and brocanth did not: nothing to do.
    Yours,
    /// The developer deleted it: not written again.
    KeptDeleted,
    /// A manual step an earlier `--apply` recorded, not yet marked done.
    Pending,
}

impl Class {
    fn word(self) -> &'static str {
        match self {
            Class::Auto => "auto",
            Class::Manual => "manual",
            Class::Yours => "yours",
            Class::KeptDeleted => "kept",
            Class::Pending => "pending",
        }
    }
}

/// One row of the report.
#[derive(Debug, Clone, Serialize)]
pub struct Row {
    /// The module, or `core` for what the generator writes outside any.
    pub module: String,
    /// The revision the project records for it; 0 when it records none.
    pub from: u32,
    /// The revision this brocanth writes.
    pub to: u32,
    pub class: Class,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// `<module>@<rev>`, on a pending row.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step: Option<String>,
    /// What the row is, in a few words.
    pub what: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub help: Option<String>,
    /// The change brocanth would make, on a manual row.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diff: Option<String>,
}

/// A module, or the core, whose recorded revision is older than this
/// brocanth's.
#[derive(Debug, Clone, Serialize)]
pub struct Behind {
    pub module: String,
    pub from: u32,
    pub to: u32,
}

/// Something wrong around the project that no `--apply` fixes.
#[derive(Debug, Clone, Serialize)]
pub struct Warning {
    pub code: &'static str,
    pub message: String,
    pub help: String,
}

/// The whole report: the text and `--json` are rendered from it.
#[derive(Debug, Clone, Serialize)]
pub struct Report {
    /// The layout of this document: 1.
    pub version: u32,
    pub project: String,
    /// This CLI's version, and the commit it was built from when known.
    pub generator: String,
    pub behind: Vec<Behind>,
    pub rows: Vec<Row>,
    pub warnings: Vec<Warning>,
    /// Whether `--apply` wrote the auto rows.
    pub written: bool,
}

impl Report {
    fn count(&self, class: Class) -> usize {
        self.rows.iter().filter(|r| r.class == class).count()
    }

    /// What `--check` fails on: a revision behind, an auto or manual row,
    /// or a pending step (MV30).
    pub fn behind_or_pending(&self) -> bool {
        !self.behind.is_empty()
            || self
                .rows
                .iter()
                .any(|r| matches!(r.class, Class::Auto | Class::Manual | Class::Pending))
    }
}

pub fn json(report: &Report) -> String {
    serde_json::to_string_pretty(report).expect("the report is plain strings and numbers")
}

/// The report as text, as `brocanth upgrade` prints it.
pub fn text(report: &Report) -> String {
    let mut out = String::new();
    let modules: Vec<&Behind> = report.behind.iter().filter(|b| b.module != CORE).collect();
    let core = report.behind.iter().any(|b| b.module == CORE);
    let differ = report
        .rows
        .iter()
        .any(|r| matches!(r.class, Class::Auto | Class::Manual));
    let gen = &report.generator;
    let name = &report.project;
    let plural = |n: usize| if n == 1 { "module" } else { "modules" };
    out.push_str(&match (modules.len(), core) {
        (0, false) if differ => {
            format!("{name}: at this brocanth's revisions ({gen}), and some files differ\n")
        }
        (0, false) => format!("{name} is up to date with this brocanth ({gen})\n"),
        (0, true) => format!("{name}: the core is behind this brocanth ({gen})\n"),
        (1, false) => format!("{name}: 1 module is behind this brocanth ({gen})\n"),
        (n, false) => format!("{name}: {n} modules are behind this brocanth ({gen})\n"),
        (n, true) => format!(
            "{name}: {n} {} and the core are behind this brocanth ({gen})\n",
            plural(n)
        ),
    });

    // One group per module with a row, in the order the rows came.
    let files: Vec<&Row> = report
        .rows
        .iter()
        .filter(|r| r.class != Class::Pending)
        .collect();
    let width = files
        .iter()
        .filter_map(|r| r.path.as_deref())
        .map(str::len)
        .max()
        .unwrap_or(0)
        .min(44);
    let mut groups: Vec<&str> = Vec::new();
    for row in &files {
        if !groups.contains(&row.module.as_str()) {
            groups.push(&row.module);
        }
    }
    for group in &groups {
        let rows: Vec<&&Row> = files.iter().filter(|r| r.module == *group).collect();
        let (from, to) = (rows[0].from, rows[0].to);
        out.push('\n');
        if from == to {
            out.push_str(&format!("{group} {to}\n"));
        } else {
            out.push_str(&format!("{group} {from} -> {to}\n"));
        }
        for row in rows {
            let path = row.path.as_deref().unwrap_or_default();
            out.push_str(&format!(
                "  {:<8} {path:<width$}  {}\n",
                row.class.word(),
                row.what
            ));
            if let Some(help) = &row.help {
                out.push_str(&format!("           help: {help}\n"));
            }
            if let Some(diff) = &row.diff {
                for line in diff.lines() {
                    out.push_str(format!("           {line}").trim_end());
                    out.push('\n');
                }
            }
        }
    }

    // A module behind with no file to change: only its revision moves.
    let quiet: Vec<String> = report
        .behind
        .iter()
        .filter(|b| !groups.contains(&b.module.as_str()))
        .map(|b| format!("{} {} -> {}", b.module, b.from, b.to))
        .collect();
    if !quiet.is_empty() {
        out.push_str(&format!("\nrevision only: {}\n", quiet.join(", ")));
    }

    let pending: Vec<&Row> = report
        .rows
        .iter()
        .filter(|r| r.class == Class::Pending)
        .collect();
    if !pending.is_empty() {
        out.push_str("\npending\n");
        for row in pending {
            out.push_str(&format!(
                "  {}  {}\n",
                row.step.as_deref().unwrap_or_default(),
                row.what
            ));
            if let Some(help) = &row.help {
                out.push_str(&format!("           help: {help}\n"));
            }
        }
    }

    for warning in &report.warnings {
        out.push_str(&format!(
            "\nwarning: {}\n  help: {}\n",
            warning.message, warning.help
        ));
    }

    let (auto, manual, pending) = (
        report.count(Class::Auto),
        report.count(Class::Manual),
        report.count(Class::Pending),
    );
    out.push('\n');
    if report.written {
        out.push_str(&format!(
            "{auto} auto written. {manual} manual, {pending} pending.\n"
        ));
        if manual > 0 {
            out.push_str(
                "help: make each manual change by hand, then run \
                 `brocanth upgrade --done <module>@<rev>`; `[pending]` in brocanth.lock lists them\n",
            );
        }
    } else {
        out.push_str(&format!(
            "{auto} auto, {manual} manual, {pending} pending. Nothing written.\n"
        ));
        if auto > 0 {
            out.push_str(&format!(
                "help: run `brocanth upgrade --apply` to write the {auto} auto {}{}\n",
                if auto == 1 { "change" } else { "changes" },
                if report.behind.is_empty() {
                    ""
                } else {
                    " and record the revisions"
                }
            ));
        } else if !report.behind.is_empty() {
            out.push_str("help: run `brocanth upgrade --apply` to record the revisions\n");
        }
        if manual > 0 {
            out.push_str(
                "help: `--apply` writes none of the manual rows: it records them in `[pending]` \
                 until you make the change and run `brocanth upgrade --done <module>@<rev>`\n",
            );
        }
    }
    out
}

// -- the plan ---------------------------------------------------------------

/// What `--apply` (phase 4) does for one row.
#[allow(dead_code)]
#[derive(Debug, Clone)]
enum Action {
    Nothing,
    Write(String),
    Delete,
}

/// The report, and what `--apply` (phase 4) needs to act on it.
#[allow(dead_code)]
pub(crate) struct Plan {
    root: PathBuf,
    pub(crate) report: Report,
    /// One action per row, in the order of `report.rows`.
    actions: Vec<Action>,
    /// An old `src/flags.rs` whose values moved into the module files.
    legacy: bool,
    /// The new generation, stamped.
    fresh: BTreeMap<String, String>,
    fresh_lock: Lock,
    old_lock: Option<(String, Lock)>,
    /// Each module's recorded revision, and the core's: 0 for none.
    from: BTreeMap<String, u32>,
}

/// The project at `root`, compared with what this brocanth writes for it.
///
/// `cli` is the commit this CLI was built from, for the `Cargo.lock` check
/// (MV17).
pub(crate) fn plan(root: &Path, cli: Option<&str>) -> Result<Plan, Vec<Diagnostic>> {
    let marker = root.join("brocanth.toml");
    let recorded = std::fs::read_to_string(&marker).map_err(|e| read_error(&marker, &e))?;
    if owned::unedited(&recorded) == Some(false) {
        return Err(vec![Diagnostic::error(
            "edited",
            "brocanth.toml has been edited since brocanth wrote it",
        )
        .at("brocanth.toml")
        .note("it records what this project is made of, and the upgrade reads it before it writes")
        .help(
            "undo the edit (`git diff brocanth.toml` shows it), then run `brocanth upgrade` again",
        )]);
    }
    let record = add::read_record(&recorded)?;
    let doc: DocumentMut = recorded
        .parse()
        .map_err(|e| toml_error("brocanth.toml", &e))?;
    let revisions = Revisions::of(&doc, &record);
    if let Some(d) = revisions.ahead() {
        return Err(vec![d]);
    }

    let manifest_path = root.join("Cargo.toml");
    let manifest_text =
        std::fs::read_to_string(&manifest_path).map_err(|e| read_error(&manifest_path, &e))?;
    let manifest: DocumentMut = manifest_text
        .parse()
        .map_err(|e| toml_error("Cargo.toml", &e))?;
    let answers = Answers {
        name: record.name.clone(),
        title: record.title.clone(),
        picks: record.enabled.clone(),
        named: record.named.clone(),
        local: add::local_checkout(&manifest),
        git: false,
    };
    let fresh: BTreeMap<String, String> = create::scaffold(&answers)?.into_iter().collect();
    let fresh_lock_text = fresh.get(crate::lock::PATH).cloned().unwrap_or_default();
    let fresh_lock = Lock::parse(&fresh_lock_text)?;

    let old_lock = Lock::read(root)?;
    if let Some((text, _)) = &old_lock {
        match owned::unedited(text) {
            Some(true) => {}
            Some(false) => {
                return Err(vec![add::edited(crate::lock::PATH, text, &fresh_lock_text)
                    .help("undo the edit: the upgrade reads the lock to tell your edits from brocanth's changes")])
            }
            None => return Err(vec![add::unstamped(crate::lock::PATH)]),
        }
    }
    let rows_of = old_lock.as_ref().map(|(_, lock)| lock);

    // An old `src/flags.rs`: its values go into the module files.
    let moved = add::legacy_flags(root, &create::module_shapes(&answers)?)?;

    let owners = Owners::new(&[fresh.get("brocanth.toml"), Some(&recorded)]);
    let mut planned: Vec<(Row, Action)> = Vec::new();
    let mut refusals: Vec<Diagnostic> = Vec::new();
    let row = |path: &str, class: Class, what: &str| {
        let module = owners.of(path);
        Row {
            from: revisions.from(&module),
            to: revisions.to(&module),
            module,
            class,
            path: Some(path.to_string()),
            step: None,
            what: what.to_string(),
            help: None,
            diff: None,
        }
    };
    let done_help = |module: &str| {
        format!(
            "make this change by hand, keeping your own lines, then run \
             `brocanth upgrade --done {module}@{}`",
            revisions.to(module)
        )
    };

    // A project from before the `ObjectStore` Kind: its backend comes in.
    if let Some(key) = record.upgraded {
        let mut r = row("brocanth.toml", Class::Auto, "");
        r.module = key.to_string();
        r.from = 0;
        r.to = create::module_revision(key);
        r.what = format!("records `{key}`: `storage` requires ObjectStore, and an older brocanth recorded no backend");
        planned.push((r, Action::Nothing));
    }

    let paths: BTreeSet<&String> = fresh
        .keys()
        .chain(rows_of.into_iter().flat_map(|l| l.files.keys()))
        .collect();
    for path in paths {
        if path == "brocanth.toml" || path == crate::lock::PATH || path == owned::MIGRATOR {
            continue;
        }
        let full = root.join(path);
        let on_disk = std::fs::read_to_string(&full).ok();
        let recorded_row = rows_of.and_then(|l| l.files.get(path.as_str()));
        let Some(new) = fresh.get(path) else {
            // No longer written by this brocanth: its row is in the lock.
            let Some(current) = on_disk else { continue };
            if path.starts_with("migrations/") {
                continue;
            }
            if recorded_row.is_some_and(|r| r.hash == crate::lock::hash(&current)) {
                let r = row(
                    path,
                    Class::Auto,
                    "brocanth no longer writes it; unedited, deleted",
                );
                planned.push((r, Action::Delete));
            } else {
                let mut r = row(
                    path,
                    Class::Manual,
                    "brocanth no longer writes it, and you edited it",
                );
                r.help = Some(format!(
                    "delete it or keep it, then run `brocanth upgrade --done {}@{}`",
                    r.module, r.to
                ));
                planned.push((r, Action::Nothing));
            }
            continue;
        };
        match owned::kind(path) {
            Kind::Owned => {
                let text = owned::keep_yours(path, on_disk.as_deref().unwrap_or(""), new);
                match on_disk.as_deref() {
                    None => planned.push((
                        row(path, Class::Auto, "owned; written"),
                        Action::Write(text),
                    )),
                    Some(current) if current == text => {}
                    Some(current) => match owned::unedited(current) {
                        Some(true) => planned.push((
                            row(path, Class::Auto, "owned; rewritten"),
                            Action::Write(text),
                        )),
                        edited => {
                            let mut r = row(
                                path,
                                Class::Manual,
                                if edited.is_some() {
                                    "owned, and you edited it; brocanth changed it"
                                } else {
                                    "owned, and it carries no digest; brocanth changed it"
                                },
                            );
                            r.help = Some(
                                "move your edit into a file of your own and restore brocanth's text, \
                                 then run `brocanth upgrade --apply` again: an upgrade never discards an edit"
                                    .to_string(),
                            );
                            let body = |t: &str| {
                                owned::unstamp(t).map_or_else(|| t.to_string(), |(b, _)| b)
                            };
                            r.diff = Some(lines_diff(&body(current), &body(&text)));
                            planned.push((r, Action::Nothing));
                        }
                    },
                }
            }
            Kind::Shared => match on_disk {
                None => planned.push((
                    row(path, Class::Auto, "new; written"),
                    Action::Write(new.clone()),
                )),
                Some(current) => {
                    let merged = if path == "Cargo.toml" {
                        add::merge_manifest(path, &current, new)?
                    } else {
                        add::merge_config(path, &current, new)?
                    };
                    if merged != current {
                        let what = format!("adds {}", additions(&current, &merged).join(", "));
                        planned.push((row(path, Class::Auto, &what), Action::Write(merged)));
                    }
                }
            },
            Kind::Theirs => {
                let from_flags = crate::choices::is_module_file(path)
                    .then(|| moved.as_ref().and_then(|m| m.files.get(path.as_str())))
                    .flatten();
                let Some(current) = on_disk else {
                    if recorded_row.is_some() {
                        let r = row(
                            path,
                            Class::KeptDeleted,
                            "you deleted it; not written again",
                        );
                        planned.push((r, Action::Nothing));
                    } else if path.starts_with("migrations/") {
                        let mut r = row(
                            path,
                            Class::Manual,
                            "a migration brocanth writes, and the project lacks it",
                        );
                        r.help = Some(migration_help(&r.module, r.to));
                        planned.push((r, Action::Nothing));
                    } else if let Some(text) = from_flags {
                        let r = row(
                            path,
                            Class::Auto,
                            "new; written with the values of src/flags.rs",
                        );
                        planned.push((r, Action::Write(text.clone())));
                    } else {
                        let what = if old_lock.is_some() {
                            "new; written"
                        } else {
                            "absent; written (no record says you deleted it)"
                        };
                        planned.push((row(path, Class::Auto, what), Action::Write(new.clone())));
                    }
                    continue;
                };
                if from_flags.is_some() {
                    refusals.push(add::legacy_in_the_way(path));
                    continue;
                }
                if current == *new {
                    continue;
                }
                let unedited = recorded_row.is_some_and(|r| r.hash == crate::lock::hash(&current));
                let unchanged = recorded_row.is_some_and(|r| r.hash == crate::lock::hash(new));
                if path.starts_with("migrations/") {
                    let mut r = row(
                        path,
                        Class::Manual,
                        "a migration: `brocanth upgrade` never writes migrations/",
                    );
                    r.help = Some(migration_help(&r.module, r.to));
                    r.diff = Some(lines_diff(&current, new));
                    planned.push((r, Action::Nothing));
                } else if unedited {
                    planned.push((
                        row(path, Class::Auto, "unedited; rewritten"),
                        Action::Write(new.clone()),
                    ));
                } else if path == add::ADMIN_FILE && add::old_admin(new).contains(&current) {
                    let r = row(path, Class::Auto, "an older brocanth's text; rewritten");
                    planned.push((r, Action::Write(new.clone())));
                } else if unchanged {
                    planned.push((
                        row(
                            path,
                            Class::Yours,
                            "you edited it; brocanth did not change it",
                        ),
                        Action::Nothing,
                    ));
                } else {
                    let what = match (recorded_row, &old_lock) {
                        (Some(_), _) => "you edited it, and brocanth changed it",
                        (None, Some(_)) => "not in brocanth.lock, and not what brocanth writes",
                        (None, None) => "no record of what brocanth wrote: edited, or written by an older brocanth",
                    };
                    let mut r = row(path, Class::Manual, what);
                    r.help = Some(done_help(&r.module));
                    r.diff = Some(lines_diff(&current, new));
                    planned.push((r, Action::Nothing));
                }
            }
        }
    }
    if !refusals.is_empty() {
        refusals.push(
            Diagnostic::warning("nothing written", "the project is exactly as it was")
                .note("the upgrade moves src/flags.rs only when every value has one place to go"),
        );
        return Err(refusals);
    }
    if moved.is_some() {
        let r = row(
            crate::choices::LEGACY_FLAGS,
            Class::Auto,
            "from before src/modules/: its values move into the module files; deleted",
        );
        planned.push((r, Action::Nothing));
    }
    if old_lock.is_none() {
        let mut r = row(
            crate::lock::PATH,
            Class::Auto,
            "written: the record of what brocanth wrote into each file",
        );
        r.module = CORE.to_string();
        r.from = revisions.core;
        r.to = create::CORE_REVISION;
        planned.push((r, Action::Nothing));
    }

    // The groups in the record's order, the core last; within a group,
    // auto first, then manual, then the rest, each by path.
    let order = revisions.order();
    let rank = |m: &str| order.iter().position(|k| k == m).unwrap_or(order.len());
    planned.sort_by(|(a, _), (b, _)| {
        (rank(&a.module), a.class as u8, &a.path).cmp(&(rank(&b.module), b.class as u8, &b.path))
    });
    // Yours and kept-deleted rows say nothing new in a module that is not
    // behind: they would print on every run for as long as the edit lives.
    planned.retain(|(r, _)| !matches!(r.class, Class::Yours | Class::KeptDeleted) || r.from < r.to);

    for (step, what) in rows_of.map(|l| l.pending.clone()).unwrap_or_default() {
        let (module, rev) = step.rsplit_once('@').unwrap_or((step.as_str(), ""));
        let rev: u32 = rev.parse().unwrap_or(0);
        planned.push((
            Row {
                module: module.to_string(),
                from: rev,
                to: rev,
                class: Class::Pending,
                path: None,
                step: Some(step.clone()),
                what,
                help: Some(format!(
                    "run `brocanth upgrade --done {step}` once it is done"
                )),
                diff: None,
            },
            Action::Nothing,
        ));
    }

    let warnings = cargo_lock_warning(root, cli).into_iter().collect();
    let (rows, actions) = planned.into_iter().unzip();
    Ok(Plan {
        root: root.to_path_buf(),
        report: Report {
            version: 1,
            project: record.name.clone(),
            generator: crate::lock::generator(),
            behind: revisions.behind(),
            rows,
            warnings,
            written: false,
        },
        actions,
        legacy: moved.is_some(),
        fresh,
        fresh_lock,
        old_lock,
        from: revisions.recorded(),
    })
}

fn migration_help(module: &str, to: u32) -> String {
    format!(
        "migrations/ is the database's history: write the change as a new migration \
         (`migrate make <name>`), run `migrate up`, then `brocanth upgrade --done {module}@{to}`"
    )
}

/// The lines that change from `before` to `after`, with two lines of
/// context around each run of changes, and a screenful at most.
///
/// A longest common subsequence, not `owned::diff`'s common head and tail:
/// an upgrade compares a file the developer edited with the new text, and
/// an edit at either end would make the head-and-tail diff print the whole
/// file.
fn lines_diff(before: &str, after: &str) -> String {
    const CONTEXT: usize = 2;
    const SHOWN: usize = 40;
    let old: Vec<&str> = before.lines().collect();
    let new: Vec<&str> = after.lines().collect();
    // The common head and tail first, so the table covers only the middle.
    let head = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let tail = old[head..]
        .iter()
        .rev()
        .zip(new[head..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let (a, b) = (&old[head..old.len() - tail], &new[head..new.len() - tail]);
    // `lcs[i][j]`: the longest common subsequence of `a[i..]` and `b[j..]`.
    let mut lcs = vec![vec![0u32; b.len() + 1]; a.len() + 1];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            lcs[i][j] = if a[i] == b[j] {
                lcs[i + 1][j + 1] + 1
            } else {
                lcs[i + 1][j].max(lcs[i][j + 1])
            };
        }
    }
    // Each line of the whole file: ' ' kept, '-' gone, '+' new.
    let mut ops: Vec<(char, &str)> = old[..head].iter().map(|l| (' ', *l)).collect();
    let (mut i, mut j) = (0, 0);
    while i < a.len() || j < b.len() {
        if i < a.len() && j < b.len() && a[i] == b[j] {
            ops.push((' ', a[i]));
            i += 1;
            j += 1;
        } else if i < a.len() && (j == b.len() || lcs[i + 1][j] >= lcs[i][j + 1]) {
            ops.push(('-', a[i]));
            i += 1;
        } else {
            ops.push(('+', b[j]));
            j += 1;
        }
    }
    ops.extend(old[old.len() - tail..].iter().map(|l| (' ', *l)));
    // Keep a kept line only near a change.
    let near = |k: usize| {
        let from = k.saturating_sub(CONTEXT);
        let to = (k + CONTEXT + 1).min(ops.len());
        ops[from..to].iter().any(|(op, _)| *op != ' ')
    };
    let mut out: Vec<String> = Vec::new();
    let mut gap = false;
    for (k, (op, line)) in ops.iter().enumerate() {
        if *op == ' ' && !near(k) {
            gap = true;
            continue;
        }
        if gap && !out.is_empty() {
            out.push("  ..".to_string());
        }
        gap = false;
        out.push(format!("{op} {line}").trim_end().to_string());
    }
    if out.len() > SHOWN {
        let more = out.len() - SHOWN;
        out.truncate(SHOWN);
        out.push(format!("  .. and {more} more lines"));
    }
    let mut text = out.join("\n");
    text.push('\n');
    text
}

/// What `merged` holds that `current` does not: each new key, table and
/// array value, by its dotted name.
fn additions(current: &str, merged: &str) -> Vec<String> {
    fn walk(
        new: &dyn toml_edit::TableLike,
        old: Option<&dyn toml_edit::TableLike>,
        at: &str,
        out: &mut Vec<String>,
    ) {
        for (key, item) in new.iter() {
            let name = if at.is_empty() {
                key.to_string()
            } else {
                format!("{at}.{key}")
            };
            let was = old.and_then(|o| o.get(key));
            match (item, was) {
                (_, None) => out.push(format!("`{name}`")),
                (Item::ArrayOfTables(new), Some(Item::ArrayOfTables(old))) => {
                    for t in new.iter().skip(old.len()) {
                        let label = t.get("name").and_then(Item::as_str).unwrap_or("");
                        out.push(format!("`[[{name}]] {label}`"));
                    }
                }
                (item, Some(was)) => {
                    if let (Some(new), Some(old)) = (item.as_table_like(), was.as_table_like()) {
                        walk(new, Some(old), &name, out);
                    } else if let (Some(new), Some(old)) = (item.as_array(), was.as_array()) {
                        for v in new.iter() {
                            if !old
                                .iter()
                                .any(|o| o.to_string().trim() == v.to_string().trim())
                            {
                                out.push(format!("{} to `{name}`", v.to_string().trim()));
                            }
                        }
                    }
                }
            }
        }
    }
    let (Ok(old), Ok(new)) = (
        current.parse::<DocumentMut>(),
        merged.parse::<DocumentMut>(),
    ) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    walk(new.as_table(), Some(old.as_table()), "", &mut out);
    out
}

/// Which module a path belongs to, read off the records' `files` lists:
/// the module whose absence takes the file away. Anything else is the
/// core's.
struct Owners(Vec<(String, Vec<String>)>);

impl Owners {
    fn new(records: &[Option<&String>]) -> Self {
        let mut out: Vec<(String, Vec<String>)> = Vec::new();
        for text in records.iter().flatten() {
            let Ok(doc) = text.parse::<DocumentMut>() else {
                continue;
            };
            let Some(modules) = doc.get("modules").and_then(Item::as_table_like) else {
                continue;
            };
            for (key, item) in modules.iter() {
                let Some(files) = item.get("files").and_then(Item::as_array) else {
                    continue;
                };
                if out.iter().any(|(k, _)| k == key) {
                    continue;
                }
                let files = files
                    .iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect();
                out.push((key.to_string(), files));
            }
        }
        Self(out)
    }

    fn of(&self, path: &str) -> String {
        self.0
            .iter()
            .find(|(_, files)| {
                files
                    .iter()
                    .any(|f| f == path || (f.ends_with('/') && path.starts_with(f.as_str())))
            })
            .map_or_else(|| CORE.to_string(), |(key, _)| key.clone())
    }
}

/// The recorded revisions against this CLI's.
struct Revisions {
    /// `[project] revision`; 0 when the record has none.
    core: u32,
    /// Each module of the record, with its recorded revision (0 for none)
    /// and this CLI's.
    modules: Vec<(&'static str, u32, u32)>,
}

impl Revisions {
    fn of(doc: &DocumentMut, record: &Record) -> Self {
        let recorded = crate::commands::project::revisions(doc);
        let core = doc
            .get("project")
            .and_then(|p| p.get("revision"))
            .and_then(Item::as_integer)
            .and_then(|r| u32::try_from(r).ok())
            .unwrap_or(0);
        let listed: Vec<&str> = doc
            .get("modules")
            .and_then(|m| m.get("enabled"))
            .and_then(Item::as_array)
            .map(|a| a.iter().filter_map(|v| v.as_str()).collect())
            .unwrap_or_default();
        let mut modules = Vec::new();
        for key in create::all() {
            if listed.contains(&key) || record.enabled.contains(&key) {
                let from = recorded.get(key).copied().unwrap_or(0);
                modules.push((key, from, create::module_revision(key)));
            }
        }
        Self { core, modules }
    }

    fn from(&self, module: &str) -> u32 {
        if module == CORE {
            return self.core;
        }
        self.modules
            .iter()
            .find(|(k, _, _)| *k == module)
            .map_or(0, |(_, from, _)| *from)
    }

    fn to(&self, module: &str) -> u32 {
        if module == CORE {
            return create::CORE_REVISION;
        }
        self.modules
            .iter()
            .find(|(k, _, _)| *k == module)
            .map_or_else(|| create::module_revision(module), |(_, _, to)| *to)
    }

    fn recorded(&self) -> BTreeMap<String, u32> {
        let mut out: BTreeMap<String, u32> = self
            .modules
            .iter()
            .map(|(k, from, _)| (k.to_string(), *from))
            .collect();
        out.insert(CORE.to_string(), self.core);
        out
    }

    /// The modules in the record's order, then the core.
    fn order(&self) -> Vec<String> {
        let mut out: Vec<String> = self.modules.iter().map(|(k, _, _)| k.to_string()).collect();
        out.push(CORE.to_string());
        out
    }

    fn behind(&self) -> Vec<Behind> {
        let mut out: Vec<Behind> = self
            .modules
            .iter()
            .filter(|(_, from, to)| from < to)
            .map(|(k, from, to)| Behind {
                module: k.to_string(),
                from: *from,
                to: *to,
            })
            .collect();
        if self.core < create::CORE_REVISION {
            out.push(Behind {
                module: CORE.to_string(),
                from: self.core,
                to: create::CORE_REVISION,
            });
        }
        out
    }

    /// A module, or the core, that a newer brocanth wrote.
    fn ahead(&self) -> Option<Diagnostic> {
        let mut ahead: Vec<String> = self
            .modules
            .iter()
            .filter(|(_, from, to)| from > to)
            .map(|(k, from, to)| format!("`{k}` is at {from}, and this brocanth writes {to}"))
            .collect();
        if self.core > create::CORE_REVISION {
            ahead.push(format!(
                "the core is at {}, and this brocanth writes {}",
                self.core,
                create::CORE_REVISION
            ));
        }
        if ahead.is_empty() {
            return None;
        }
        let mut d =
            Diagnostic::error("ahead", "a newer brocanth wrote this project").at("brocanth.toml");
        for line in ahead {
            d = d.note(line);
        }
        Some(d.help("install a brocanth at least as new as the one that wrote this project"))
    }
}

/// A warning when `Cargo.lock` builds another brocanth commit than `cli`,
/// the commit this CLI was built from (MV17). Nothing without a git
/// dependency, a lock or a known commit.
fn cargo_lock_warning(root: &Path, cli: Option<&str>) -> Option<Warning> {
    let cli = cli.filter(|c| !c.is_empty() && *c != "unknown")?;
    let text = std::fs::read_to_string(root.join("Cargo.lock")).ok()?;
    let doc: DocumentMut = text.parse().ok()?;
    let packages = doc.get("package")?.as_array_of_tables()?;
    let source = packages
        .iter()
        .find(|p| p.get("name").and_then(Item::as_str) == Some("brocanth"))?
        .get("source")?
        .as_str()?;
    let (_, commit) = source.strip_prefix("git+")?.rsplit_once('#')?;
    if commit.starts_with(cli) {
        return None;
    }
    let short = &commit[..commit.len().min(cli.len())];
    Some(Warning {
        code: "upgrade/cargo-lock",
        message: format!("Cargo.lock builds brocanth at {short}; this CLI writes for {cli}"),
        help: "run `cargo update -p brocanth` before you build, so the code matches what the CLI writes"
            .to_string(),
    })
}

#[cfg(test)]
fn relative(root: &Path, full: &Path) -> Option<String> {
    full.strip_prefix(root)
        .ok()
        .map(|p| p.to_string_lossy().replace('\\', "/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ui() -> Ui {
        Ui::new(crate::ui::Face::Plain, true, false)
    }

    fn said(diagnostics: &[Diagnostic]) -> String {
        diagnostics.iter().map(Diagnostic::render).collect()
    }

    /// An empty directory for one test.
    fn dir(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "brocanth-upgrade-{}-{name}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("mkdir");
        root
    }

    fn write_all(root: &Path, files: &[(String, String)]) {
        for (path, text) in files {
            let full = root.join(path);
            std::fs::create_dir_all(full.parent().expect("a directory")).expect("mkdir");
            std::fs::write(&full, text).expect("write");
        }
    }

    /// The files of a golden: `===== <path> =====` above each.
    fn files_of(golden: &str) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = Vec::new();
        for line in golden.split_inclusive('\n') {
            if let Some(path) = line
                .strip_prefix("===== ")
                .and_then(|l| l.strip_suffix(" =====\n"))
            {
                out.push((path.to_string(), String::new()));
            } else if let Some((_, text)) = out.last_mut() {
                text.push_str(line);
            }
        }
        out
    }

    /// An old golden from git history (`tests/upgrade/<name>.txt`), on disk.
    fn fixture(name: &str) -> PathBuf {
        let file = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/upgrade/{name}.txt"));
        let golden = std::fs::read_to_string(&file).expect("the fixture");
        let root = dir(name);
        write_all(&root, &files_of(&golden));
        root
    }

    /// A project on disk, made the way `brocanth create` makes one.
    fn project(name: &str, picks: &[&'static str]) -> PathBuf {
        let root = dir(name);
        write_all(
            &root,
            &create::scaffold(&answers(picks)).expect("the modules agree"),
        );
        root
    }

    fn answers(picks: &[&'static str]) -> Answers {
        Answers {
            name: "my-blog".to_string(),
            title: "My Blog".to_string(),
            picks: create::all()
                .into_iter()
                .filter(|key| picks.contains(key))
                .collect(),
            named: Vec::new(),
            local: None,
            git: false,
        }
    }

    /// Every file under `root`, as `path -> text`.
    fn tree(root: &Path) -> BTreeMap<String, String> {
        fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, String>) {
            for entry in std::fs::read_dir(dir).expect("a directory").flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(root, &path, out);
                } else {
                    let rel = relative(root, &path).expect("under root");
                    out.insert(rel, std::fs::read_to_string(&path).unwrap_or_default());
                }
            }
        }
        let mut out = BTreeMap::new();
        walk(root, root, &mut out);
        out
    }

    fn read(root: &Path, path: &str) -> String {
        std::fs::read_to_string(root.join(path)).unwrap_or_default()
    }

    fn plan_of(root: &Path) -> Plan {
        plan(root, None).unwrap_or_else(|e| panic!("{}", said(&e)))
    }

    fn rows(plan: &Plan, class: Class) -> Vec<&str> {
        plan.report
            .rows
            .iter()
            .filter(|r| r.class == class)
            .filter_map(|r| r.path.as_deref())
            .collect()
    }

    fn lock(root: &Path) -> Lock {
        Lock::parse(&read(root, crate::lock::PATH)).expect("a lock")
    }

    /// The report of the `db` fixture from `ddf45a7a`: what it printed
    /// yesterday, in text and JSON. The name holds `generator_writes`, so
    /// the CLI's bless (`BROCANTH_BLESS=1 cargo test -p brocanth-cli --bin
    /// brocanth -- generator_writes`) rewrites both.
    #[test]
    fn upgrade_report_generator_writes_what_it_wrote_yesterday() {
        let root = fixture("db");
        let before = tree(&root);
        let plan = plan_of(&root);
        assert_eq!(tree(&root), before, "the report wrote something");
        for (file, have) in [
            ("upgrade.txt", text(&plan.report)),
            ("upgrade.json", json(&plan.report) + "\n"),
        ] {
            let path = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/golden")
                .join(file);
            if std::env::var_os("BROCANTH_BLESS").is_some() {
                std::fs::write(&path, &have).expect("write the golden");
                continue;
            }
            let want = std::fs::read_to_string(&path).unwrap_or_default();
            assert!(
                want == have,
                "`brocanth upgrade` changed for {}.\nRun with BROCANTH_BLESS=1 and read the diff.\n{have}",
                path.display()
            );
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// `path` as an older template wrote it: one more line, recorded in the
    /// lock as the generator's text. Answers the older text.
    fn written_by_an_older_template(root: &Path, path: &str) -> String {
        let old = format!("// An older template.\n{}", read(root, path));
        std::fs::write(root.join(path), &old).expect("write");
        let mut l = lock(root);
        l.files.get_mut(path).expect("a row").hash = crate::lock::hash(&old);
        std::fs::write(
            root.join(crate::lock::PATH),
            owned::stamp(crate::lock::PATH, &l.render()),
        )
        .expect("write the lock");
        old
    }

    /// Each class of §6.2, on one project: an unedited file brocanth
    /// changed, an edit brocanth also changed, an edit brocanth did not
    /// change, a deleted file, an edited owned file, a file brocanth no
    /// longer writes (unedited and edited), and a missing config key. The
    /// report writes nothing.
    #[test]
    fn each_class_is_found_and_nothing_is_written() {
        let root = project("classes", &["config", "db"]);
        // Brocanth changed these since it wrote them.
        written_by_an_older_template(&root, "src/pages/mod.rs");
        let edited_old = written_by_an_older_template(&root, "src/pages/about.rs");
        let mine = format!("{edited_old}// mine\n");
        std::fs::write(root.join("src/pages/about.rs"), &mine).expect("edit");
        // Brocanth did not change this one.
        let index = format!("{}// mine\n", read(&root, "src/pages/index.rs"));
        std::fs::write(root.join("src/pages/index.rs"), &index).expect("edit");
        // Deleted.
        std::fs::remove_file(root.join("src/pages/users/[id].rs")).expect("delete");
        // An owned file, edited.
        let main = format!("{}// mine\n", read(&root, "src/main.rs"));
        std::fs::write(root.join("src/main.rs"), &main).expect("edit");
        // Two files brocanth no longer writes, one of them edited.
        let mut l = lock(&root);
        for (path, text) in [("src/old.rs", "old\n"), ("src/older.rs", "older\n")] {
            l.files.insert(
                path.to_string(),
                crate::lock::Row {
                    hash: crate::lock::hash(text),
                    by: vec!["brocanth".into()],
                },
            );
            std::fs::write(root.join(path), text).expect("write");
        }
        std::fs::write(root.join("src/older.rs"), "older, and mine\n").expect("edit");
        std::fs::write(
            root.join(crate::lock::PATH),
            owned::stamp(crate::lock::PATH, &l.render()),
        )
        .expect("write the lock");
        // A config key the developer's file lacks, and one of theirs.
        let config = read(&root, "config/development.toml");
        let line = config
            .lines()
            .find(|l| l.starts_with("url = "))
            .expect("a [db] url")
            .to_string();
        let config = config
            .replace(&format!("{line}\n"), "")
            .replace("[db]\n", "[db]\nmine = 1\n");
        std::fs::write(root.join("config/development.toml"), &config).expect("edit");
        // The core is behind, so its yours and kept rows show.
        let record = read(&root, "brocanth.toml");
        let body = owned::unstamp(&record).expect("stamped").0;
        let older = body.replacen("revision = 1\n", "revision = 0\n", 1);
        std::fs::write(
            root.join("brocanth.toml"),
            owned::stamp("brocanth.toml", &older),
        )
        .expect("write");

        let before = tree(&root);
        let plan = plan_of(&root);
        assert_eq!(tree(&root), before, "the report wrote something");
        let report = text(&plan.report);
        assert_eq!(
            rows(&plan, Class::Auto),
            ["config/development.toml", "src/old.rs", "src/pages/mod.rs"],
            "{report}"
        );
        assert_eq!(
            rows(&plan, Class::Manual),
            ["src/main.rs", "src/older.rs", "src/pages/about.rs"],
            "{report}"
        );
        assert_eq!(
            rows(&plan, Class::Yours),
            ["src/pages/index.rs"],
            "{report}"
        );
        assert_eq!(
            rows(&plan, Class::KeptDeleted),
            ["src/pages/users/[id].rs"],
            "{report}"
        );
        assert!(report.contains("adds `db.url`"), "{report}");
        assert!(
            report.starts_with("my-blog: the core is behind"),
            "{report}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_edited_record_or_lock_and_a_newer_project_are_refused() {
        let root = project("refusals", &["config"]);
        let lock_text = read(&root, crate::lock::PATH);
        std::fs::write(
            root.join(crate::lock::PATH),
            lock_text.replace("format = 1", "format = 1\n# mine"),
        )
        .expect("edit");
        let refused = said(&super::plan(&root, None).err().expect("an edited lock"));
        assert!(refused.contains("brocanth.lock"), "{refused}");
        std::fs::write(root.join(crate::lock::PATH), &lock_text).expect("restore");

        let record = read(&root, "brocanth.toml");
        std::fs::write(
            root.join("brocanth.toml"),
            record.replace("[modules]", "# mine\n[modules]"),
        )
        .expect("edit");
        let refused = said(&super::plan(&root, None).err().expect("an edited record"));
        assert!(
            refused.contains("brocanth.toml has been edited"),
            "{refused}"
        );
        std::fs::write(root.join("brocanth.toml"), &record).expect("restore");

        // A newer brocanth wrote it.
        let body = owned::unstamp(&record).expect("stamped").0;
        let newer = body.replacen("revision = 1\n", "revision = 99\n", 1);
        std::fs::write(
            root.join("brocanth.toml"),
            owned::stamp("brocanth.toml", &newer),
        )
        .expect("write");
        let refused = said(&super::plan(&root, None).err().expect("ahead"));
        assert!(
            refused.contains("a newer brocanth wrote this project"),
            "{refused}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn check_exits_one_while_anything_is_behind() {
        let root = fixture("db");
        let check = |root: &Path| {
            run(
                &ui(),
                Some(root),
                UpgradeArgs {
                    json: false,
                    check: true,
                },
            )
            .unwrap_or_else(|e| panic!("{}", said(&e)))
        };
        assert_eq!(check(&root), ExitCode::FAILURE);
        // A project created by this brocanth: nothing behind.
        let current = project("checkcurrent", &["config", "db"]);
        assert_eq!(check(&current), ExitCode::SUCCESS);
        let _ = std::fs::remove_dir_all(&current);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn cargo_lock_at_another_commit_is_a_warning() {
        let root = dir("cargolock");
        let lock = |sha: &str| {
            format!(
                "version = 4\n\n[[package]]\nname = \"brocanth\"\nversion = \"0.1.0\"\n\
                 source = \"git+https://github.com/DHHwasRight/brocanth.git#{sha}\"\n"
            )
        };
        std::fs::write(root.join("Cargo.lock"), lock("77ab12c0aaaaaaaaaaaa")).expect("write");
        let warning = cargo_lock_warning(&root, Some("ddf45a7a")).expect("a warning");
        assert_eq!(
            warning.message,
            "Cargo.lock builds brocanth at 77ab12c0; this CLI writes for ddf45a7a"
        );
        assert!(warning.help.contains("cargo update -p brocanth"));
        // The same commit, an unknown CLI commit, or no lock: nothing.
        std::fs::write(root.join("Cargo.lock"), lock("ddf45a7a0123456789")).expect("write");
        assert!(cargo_lock_warning(&root, Some("ddf45a7a")).is_none());
        assert!(cargo_lock_warning(&root, Some("unknown")).is_none());
        assert!(cargo_lock_warning(&root, None).is_none());
        std::fs::remove_file(root.join("Cargo.lock")).expect("remove");
        assert!(cargo_lock_warning(&root, Some("ddf45a7a")).is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_diff_shows_the_changed_lines_and_little_else() {
        let before = "a\nb\nc\nd\ne\nf\ng\nh\ni\nmine\n";
        let after = "a\nb\nc\nD\ne\nf\ng\nh\ni\n";
        assert_eq!(
            lines_diff(before, after),
            "  b\n  c\n- d\n+ D\n  e\n  f\n  ..\n  h\n  i\n- mine\n"
        );
    }

    #[test]
    fn additions_name_each_new_key_table_and_value() {
        let current = "[a]\nx = 1\n[dependencies]\nb = { version = \"1\", features = [\"one\"] }\n";
        let merged = "[a]\nx = 1\ny = 2\n[c]\nz = 3\n[dependencies]\nb = { version = \"1\", features = [\"one\", \"two\"] }\n";
        assert_eq!(
            additions(current, merged),
            ["`a.y`", "`c`", "\"two\" to `dependencies.b.features`"]
        );
    }
}
