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
//! The default is a report, and it writes nothing (MV9). `--apply` writes
//! the auto rows, records the revisions, and moves each manual row into
//! `[pending]` (MV34). It never rewrites an edit or a config key, and has
//! no `--force` (MV12, MV13).
//!
//! The record upgrades of older brocanths run here, and only here (MV19):
//! a `storage` with no backend gets one, and an old `src/flags.rs` moves
//! into `src/modules/`. `add` and `remove` refuse a project that needs
//! either, or whose revisions are behind (MV18).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Args;
use serde::Serialize;
use toml_edit::{DocumentMut, Item};

use brocanth_scaffold::Step;

use crate::commands::add::{self, read_error, toml_error, Record};
use crate::commands::create::{self, Answers};
use crate::commands::{remove, Outcome};
use crate::lock::Lock;
use crate::owned::{self, Kind};
use crate::ui::{Diagnostic, Ui};

#[derive(Args)]
pub struct UpgradeArgs {
    /// Write the auto changes, and record the revisions; manual steps go to `[pending]`
    #[arg(long, conflicts_with_all = ["check", "done"])]
    pub apply: bool,
    /// With --apply: three-way merge each edited file whose base the lock proves in git
    #[arg(long, requires = "apply")]
    pub merge: bool,
    /// Print the report as JSON, one object per row
    #[arg(long)]
    pub json: bool,
    /// Write nothing, and exit 1 when anything is behind or pending (for CI)
    #[arg(long, conflicts_with = "done")]
    pub check: bool,
    /// Mark the pending manual steps of `<module>@<revision>` done
    #[arg(long, value_name = "MODULE@REV")]
    pub done: Option<String>,
    /// Refused: an upgrade never discards an edit
    #[arg(long, hide = true)]
    pub force: bool,
}

/// The name of the core generator in the report and in `[pending]`.
const CORE: &str = "core";

pub fn run(ui: &Ui, dir: Option<&Path>, args: UpgradeArgs) -> Outcome {
    if args.force {
        return Err(vec![Diagnostic::error(
            "upgrade",
            "`brocanth upgrade` has no --force: an upgrade never discards an edit",
        )
        .note("an upgrade spans many files, and a flag that discards every edit in them loses work")
        .help(
            "make each manual change by hand, or restore the file to the text brocanth wrote \
             (`git checkout <commit> -- <path>`) so the upgrade rewrites it",
        )]);
    }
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

    if let Some(step) = &args.done {
        let lock = done(&plan, step)?;
        let full = root.join(crate::lock::PATH);
        std::fs::write(&full, lock).map_err(|e| add::write_error(&full, &e))?;
        ui.done(format!(
            "{} {}",
            crate::ui::paint(crate::ui::PLAIN, "done"),
            crate::ui::paint(crate::ui::ACCENT, step)
        ));
        return Ok(ExitCode::SUCCESS);
    }

    if args.apply {
        apply_with(&plan, args.merge)?;
        let mut report = plan.report;
        report.written = true;
        if args.merge {
            for (row, action) in report.rows.iter_mut().zip(&plan.actions) {
                if let Action::Merge { text, conflicts } = action {
                    (row.what, row.help) = match conflicts {
                        0 => ("merged: your edit and brocanth's change".to_string(), None),
                        n => (
                            format!(
                                "merged with {}; resolve the markers",
                                conflicts_at(text, *n)
                            ),
                            Some(format!(
                                "resolve each marker, then run `brocanth upgrade --done {}@{}`",
                                row.module, row.to
                            )),
                        ),
                    };
                }
            }
        }
        if args.json {
            ui.result(json(&report));
        } else {
            ui.result(text(&report).trim_end());
        }
        return Ok(ExitCode::SUCCESS);
    }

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
    /// An edit of the developer's that brocanth also changed, with the
    /// base proved in git: `--apply --merge` merges it (§6.4).
    Merge,
    /// The developer does it; `--apply` records it in `[pending]`.
    Manual,
    /// A command the developer runs, declared by the module; `--apply`
    /// records it in `[pending]`. The CLI never runs it (MV14).
    Run,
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
            Class::Merge => "merge",
            Class::Manual => "manual",
            Class::Run => "run",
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
    /// The command to run, on a `run` row.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// `<module>@<rev>`: on a pending row, and on a step the module
    /// declared, where `--apply` records it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step: Option<String>,
    /// What the row is, in a few words.
    pub what: String,
    /// Why the step is needed, on a step the module declared.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub help: Option<String>,
    /// The change brocanth would make, on a manual row; brocanth's own
    /// change since the base, on a merge row.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diff: Option<String>,
    /// The commit that holds the base, on a merge row.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
}

/// A module, or the core, whose recorded revision is older than this
/// brocanth's.
#[derive(Debug, Clone, Serialize)]
pub struct Behind {
    pub module: String,
    pub from: u32,
    pub to: u32,
    /// The `why` of each revision it passes that the module declares,
    /// oldest first.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub why: Vec<String>,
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
            || self.rows.iter().any(|r| {
                matches!(
                    r.class,
                    Class::Auto | Class::Merge | Class::Manual | Class::Run | Class::Pending
                )
            })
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
    let differ = report.rows.iter().any(|r| {
        matches!(
            r.class,
            Class::Auto | Class::Merge | Class::Manual | Class::Run
        )
    });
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
            out.push_str(&format!("{group} {from} -> {to}"));
            let why = report
                .behind
                .iter()
                .find(|b| b.module == *group)
                .map(|b| b.why.join("; "))
                .unwrap_or_default();
            if !why.is_empty() {
                out.push_str(&format!(": {why}"));
            }
            out.push('\n');
        }
        for row in rows {
            match row.path.as_deref() {
                Some(path) => out.push_str(&format!(
                    "  {:<8} {path:<width$}  {}\n",
                    row.class.word(),
                    row.what
                )),
                None => out.push_str(&format!("  {:<8} {}\n", row.class.word(), row.what)),
            }
            if let Some(why) = &row.why {
                out.push_str(&format!("           why: {why}\n"));
            }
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
        .map(|b| {
            if b.why.is_empty() {
                format!("{} {} -> {}", b.module, b.from, b.to)
            } else {
                format!("{} {} -> {} ({})", b.module, b.from, b.to, b.why.join("; "))
            }
        })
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
    let run = report.count(Class::Run);
    let merge = report.count(Class::Merge);
    let runs = if run > 0 {
        format!(", {run} run")
    } else {
        String::new()
    };
    let merges = if merge > 0 {
        format!(", {merge} merge")
    } else {
        String::new()
    };
    out.push('\n');
    if report.written {
        out.push_str(&format!(
            "{auto} auto written{merges}. {manual} manual{runs}, {pending} pending.\n"
        ));
        if manual + run > 0 {
            out.push_str(
                "help: make each manual change by hand, then run \
                 `brocanth upgrade --done <module>@<rev>`; `[pending]` in brocanth.lock lists them\n",
            );
        }
    } else {
        out.push_str(&format!(
            "{auto} auto{merges}, {manual} manual{runs}, {pending} pending. Nothing written.\n"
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
        if merge > 0 {
            out.push_str(&format!(
                "help: add `--merge` to `--apply` to merge the {merge} edited {}; a conflict \
                 leaves markers for you to resolve, and without `--merge` the module keeps its revision\n",
                if merge == 1 { "file" } else { "files" }
            ));
        }
        if manual + run > 0 {
            out.push_str(
                "help: `--apply` writes none of the manual rows and runs no command: it records \
                 them in `[pending]` until you make the change and run `brocanth upgrade --done \
                 <module>@<rev>`\n",
            );
        }
    }
    out
}

// -- the plan ---------------------------------------------------------------

/// What `--apply` does for one row.
#[derive(Debug, Clone)]
enum Action {
    Nothing,
    Write(String),
    Delete,
    /// `git merge-file`'s result, written only with `--merge`.
    Merge {
        text: String,
        conflicts: usize,
    },
}

/// The report, and what `--apply` and `--done` need to act on it.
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
    // The commits that wrote the record, newest first: where a base lives.
    let history = old_lock.as_ref().and_then(|_| record_history(root));

    // An old `src/flags.rs`: its values go into the module files.
    let moved = legacy_flags(root, &create::module_shapes(&answers)?)?;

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
            command: None,
            step: None,
            what: what.to_string(),
            why: None,
            help: None,
            diff: None,
            base: None,
        }
    };
    let done_help = |module: &str| {
        format!(
            "make this change by hand, keeping your own lines, then run \
             `brocanth upgrade --done {module}@{}`",
            revisions.to(module)
        )
    };

    // The steps the modules behind declare (`Manifest::upgrade`), for the
    // modules this project has.
    let declared = revisions.steps(|key| record.enabled.contains(&key));
    let moves: BTreeMap<&str, (&str, &str)> = declared
        .iter()
        .filter_map(|(module, _, step)| match step {
            Step::Moved { from, to, .. } => Some((*from, (*to, module.as_str()))),
            _ => None,
        })
        .collect();
    let moved_away: Vec<String> = moves
        .keys()
        .filter(|from| root.join(from).is_file())
        .map(|from| from.to_string())
        .collect();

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
        .chain(&moved_away)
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
            let moved = moves.get(path.as_str()).map(|(to, _)| *to);
            // A moved file is the row of the module that moved it.
            let row = |path: &str, class: Class, what: &str| {
                let mut r = row(path, class, what);
                if let Some((_, module)) = moves.get(path) {
                    r.module = module.to_string();
                    r.from = revisions.from(module);
                    r.to = revisions.to(module);
                }
                r
            };
            if recorded_row.is_some_and(|r| r.hash == crate::lock::hash(&current)) {
                let what = match moved {
                    Some(to) => format!("moved to {to}; unedited, deleted"),
                    None => "brocanth no longer writes it; unedited, deleted".to_string(),
                };
                planned.push((row(path, Class::Auto, &what), Action::Delete));
            } else {
                let what = match (moved, recorded_row) {
                    (Some(to), Some(_)) => format!("moved to {to}, and you edited it"),
                    (Some(to), None) => {
                        format!("moved to {to}; no record of what brocanth wrote")
                    }
                    (None, _) => "brocanth no longer writes it, and you edited it".to_string(),
                };
                let mut r = row(path, Class::Manual, &what);
                r.help = Some(match moved {
                    Some(to) => format!(
                        "move your lines into {to}, delete {path}, then run \
                         `brocanth upgrade --done {}@{}`",
                        r.module, r.to
                    ),
                    None => format!(
                        "delete it or keep it, then run `brocanth upgrade --done {}@{}`",
                        r.module, r.to
                    ),
                });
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
                    // The receipt is the generator's text, not the
                    // developer's: it takes brocanth's lines (MV36).
                    let written = with_receipt(&merged, new);
                    if written != current {
                        let mut what: Vec<String> = Vec::new();
                        let added = additions(&current, &merged);
                        if !added.is_empty() {
                            what.push(format!("adds {}", added.join(", ")));
                        }
                        if written != merged {
                            what.push(format!("rewrites the `{RECEIPT}` list"));
                        }
                        planned.push((
                            row(path, Class::Auto, &what.join("; ")),
                            Action::Write(written),
                        ));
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
                    refusals.push(legacy_in_the_way(path));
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
                } else if let Some((commit, base)) = recorded_row
                    .zip(history.as_deref())
                    .and_then(|(r, history)| base_in_git(root, history, path, &r.hash))
                {
                    let short = &commit[..commit.len().min(8)];
                    let mut r = row(path, Class::Merge, "");
                    let action = match merge_file(&current, &base, new) {
                        Some((text, 0)) => {
                            r.what = format!("you edited it, and brocanth changed it; base in git ({short}); merges cleanly");
                            Action::Merge { text, conflicts: 0 }
                        }
                        Some((text, n)) => {
                            r.what = format!(
                                "you edited it, and brocanth changed it; base in git ({short}); {}",
                                conflicts_at(&text, n)
                            );
                            Action::Merge { text, conflicts: n }
                        }
                        None => {
                            r.class = Class::Manual;
                            r.what =
                                "you edited it, and brocanth changed it; `git merge-file` failed"
                                    .to_string();
                            r.help = Some(done_help(&r.module));
                            r.diff = Some(lines_diff(&current, new));
                            planned.push((r, Action::Nothing));
                            continue;
                        }
                    };
                    r.help = Some(
                        "run `brocanth upgrade --apply --merge`; the diff is brocanth's change since the base"
                            .to_string(),
                    );
                    r.diff = Some(lines_diff(&base, new));
                    r.base = Some(short.to_string());
                    planned.push((r, action));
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
    for (module, step, declared) in declared {
        let (class, what, why, command, help) = match declared {
            Step::Run { command, why, .. } => (
                Class::Run,
                command.to_string(),
                why,
                Some(command.to_string()),
                format!(
                    "run it yourself when it is safe: `brocanth upgrade` runs no command; \
                     then run `brocanth upgrade --done {step}`"
                ),
            ),
            Step::Manual { what, why, .. } => (
                Class::Manual,
                what.to_string(),
                why,
                None,
                format!("make this change by hand, then run `brocanth upgrade --done {step}`"),
            ),
            Step::DefaultChanged {
                section,
                key,
                was,
                now,
                why,
                ..
            } => (
                Class::Manual,
                format!("`[{section}] {key}` now defaults to {now}, was {was}; your config keeps its value"),
                why,
                None,
                format!(
                    "set `{key} = {now}` under `[{section}]` in config/<env>.toml if you want it, \
                     then run `brocanth upgrade --done {step}`"
                ),
            ),
            Step::Moved { .. } => continue,
        };
        planned.push((
            Row {
                from: revisions.from(&module),
                to: revisions.to(&module),
                module,
                class,
                path: None,
                command,
                step: Some(step),
                what,
                why: Some(why.to_string()),
                help: Some(help),
                diff: None,
                base: None,
            },
            Action::Nothing,
        ));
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
                command: None,
                step: Some(step.clone()),
                what,
                why: None,
                help: Some(format!(
                    "run `brocanth upgrade --done {step}` once it is done"
                )),
                diff: None,
                base: None,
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

/// The first line of the receipt `create` writes above `[dependencies]`:
/// one line per capability the project does not have.
const RECEIPT: &str = "# Not here";

/// The receipt's lines in `text`: the bare `#` line above it, its first
/// line, and each `#   ` line after it. `None` when `text` has none.
fn receipt_lines(lines: &[&str]) -> Option<std::ops::Range<usize>> {
    let first = lines.iter().position(|l| l.starts_with(RECEIPT))?;
    let start = if first > 0 && lines[first - 1].trim_end() == "#" {
        first - 1
    } else {
        first
    };
    let end = first
        + 1
        + lines[first + 1..]
            .iter()
            .take_while(|l| l.starts_with("#   "))
            .count();
    Some(start..end)
}

/// `current` with the receipt `generated` holds, every other line where
/// it was (MV36). The receipt is the generator's text: it follows from the
/// module list, and a new module adds a line to it. It replaces the
/// receipt `current` holds, or goes in right above `[dependencies]`, where
/// `create` writes it; a generation with none takes it out.
pub(crate) fn with_receipt(current: &str, generated: &str) -> String {
    let lines: Vec<&str> = current.split_inclusive('\n').collect();
    let fresh: Vec<&str> = generated.split_inclusive('\n').collect();
    let want: &[&str] = match receipt_lines(&fresh) {
        Some(range) => &fresh[range],
        None => &[],
    };
    let at = match receipt_lines(&lines) {
        Some(range) => range,
        None if want.is_empty() => return current.to_string(),
        None => match lines.iter().position(|l| l.trim_end() == "[dependencies]") {
            Some(at) => at..at,
            None => return current.to_string(),
        },
    };
    let mut out = String::with_capacity(current.len());
    for line in lines[..at.start].iter().chain(want).chain(&lines[at.end..]) {
        out.push_str(line);
    }
    out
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
        self.passing()
            .into_iter()
            .map(|(module, from, to)| Behind {
                why: create::upgrades_of(&module)
                    .1
                    .iter()
                    .filter(|u| u.to > from && u.to <= to)
                    .map(|u| (u.to, u.why.to_string()))
                    .collect::<BTreeMap<u32, String>>()
                    .into_values()
                    .collect(),
                module,
                from,
                to,
            })
            .collect()
    }

    /// Each module, then the core, whose recorded revision is behind, with
    /// the two revisions.
    fn passing(&self) -> Vec<(String, u32, u32)> {
        let mut out: Vec<(String, u32, u32)> = self
            .modules
            .iter()
            .filter(|(_, from, to)| from < to)
            .map(|(k, from, to)| (k.to_string(), *from, *to))
            .collect();
        if self.core < create::CORE_REVISION {
            out.push((CORE.to_string(), self.core, create::CORE_REVISION));
        }
        out
    }

    /// The steps the modules behind declare for the revisions they pass,
    /// those whose `only_with` module the project has: each with its
    /// module and `<module>@<rev>`, oldest revision first.
    fn steps(&self, has: impl Fn(&str) -> bool) -> Vec<(String, String, brocanth_scaffold::Step)> {
        let mut out = Vec::new();
        for (module, from, to) in self.passing() {
            let (_, upgrades) = create::upgrades_of(&module);
            let mut passed: Vec<&brocanth_scaffold::Upgrade> = upgrades
                .iter()
                .filter(|u| u.to > from && u.to <= to)
                .collect();
            passed.sort_by_key(|u| u.to);
            for u in passed {
                for step in u.steps.iter().filter(|s| s.applies(&has)) {
                    out.push((module.clone(), format!("{module}@{}", u.to), step.clone()));
                }
            }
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

// -- --merge ----------------------------------------------------------------

/// The commits that changed `brocanth.toml` or `brocanth.lock`, newest
/// first: each is a run of brocanth that may hold a base. `None` outside a
/// git repository, or where git is missing.
fn record_history(root: &Path) -> Option<Vec<String>> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["log", "--format=%H", "--", "brocanth.lock", "brocanth.toml"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let commits: Vec<String> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::to_string)
        .collect();
    (!commits.is_empty()).then_some(commits)
}

/// The base of `path`: the text at the newest commit of `history` whose
/// hash is `hash`, the lock's record of what the old generator wrote
/// (MV10). A commit whose text does not match proves nothing, so the
/// search goes on; none matching is `None`.
fn base_in_git(
    root: &Path,
    history: &[String],
    path: &str,
    hash: &str,
) -> Option<(String, String)> {
    history.iter().find_map(|commit| {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(root)
            .arg("show")
            .arg(format!("{commit}:./{path}"))
            .output()
            .ok()?;
        let text = String::from_utf8(out.stdout).ok()?;
        (out.status.success() && crate::lock::hash(&text) == hash).then(|| (commit.clone(), text))
    })
}

/// `git merge-file -p` of the developer's text, the base and brocanth's
/// new text (MV11): the merged text and its number of conflicts. `None`
/// when git cannot run the merge.
fn merge_file(yours: &str, base: &str, brocanth: &str) -> Option<(String, usize)> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "brocanth-merge-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).ok()?;
    let files = [("yours", yours), ("base", base), ("brocanth", brocanth)];
    for (name, text) in files {
        if std::fs::write(dir.join(name), text).is_err() {
            let _ = std::fs::remove_dir_all(&dir);
            return None;
        }
    }
    let out = std::process::Command::new("git")
        .current_dir(&dir)
        .args([
            "merge-file",
            "-p",
            "-L",
            "yours",
            "-L",
            "base",
            "-L",
            "brocanth",
            "yours",
            "base",
            "brocanth",
        ])
        .output();
    let _ = std::fs::remove_dir_all(&dir);
    let out = out.ok()?;
    // 0: clean; 1 to 127: that many conflicts; above: an error.
    let code = out.status.code()?;
    if !(0..=127).contains(&code) {
        return None;
    }
    let text = String::from_utf8(out.stdout).ok()?;
    let conflicts = usize::try_from(code).ok()?;
    Some((text, conflicts))
}

/// "2 conflicts (lines 4, 18)": the count, and the line of each
/// `<<<<<<< yours` marker in the merged text.
fn conflicts_at(merged: &str, n: usize) -> String {
    let lines: Vec<String> = merged
        .lines()
        .enumerate()
        .filter(|(_, l)| *l == "<<<<<<< yours")
        .map(|(i, _)| (i + 1).to_string())
        .collect();
    let (word, at) = if n == 1 {
        ("conflict", "line")
    } else {
        ("conflicts", "lines")
    };
    format!("{n} {word} ({at} {})", lines.join(", "))
}

// -- --apply ----------------------------------------------------------------

/// Write the plan's auto rows, `brocanth.toml` with the revisions of each
/// settled module, and `brocanth.lock` with its rows and `[pending]`.
///
/// Every module settles: a manual row goes into `[pending]` (MV34). The
/// core does not while an owned file is edited: the digest refuses `add`
/// and `remove` too until the edit moves out. The tests' `--apply`
/// without `--merge`; the command calls [`apply_with`].
#[cfg(test)]
pub(crate) fn apply(plan: &Plan) -> Result<(), Vec<Diagnostic>> {
    apply_with(plan, false)
}

/// [`apply`], and with `merge` each merge row written with `git
/// merge-file`'s result (§6.4). Without `merge`, a module with a merge row
/// keeps its revision (MV15). A merge with conflicts is written with its
/// markers, and a `[pending]` row says to resolve them. Either way the
/// lock records the new generator's text, so the merged file reads as an
/// edit against the new base.
pub(crate) fn apply_with(plan: &Plan, merge: bool) -> Result<(), Vec<Diagnostic>> {
    let root = &plan.root;
    let mut writes: Vec<(PathBuf, String, &'static str)> = Vec::new();
    let mut deletes: Vec<PathBuf> = Vec::new();
    let mut unsettled: BTreeSet<&str> = BTreeSet::new();
    let mut manual: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (row, action) in plan.report.rows.iter().zip(&plan.actions) {
        let path = row.path.as_deref().unwrap_or_default();
        match action {
            Action::Write(text) => writes.push((root.join(path), text.clone(), "rewritten")),
            Action::Delete => deletes.push(root.join(path)),
            Action::Merge { text, conflicts } if merge => {
                writes.push((root.join(path), text.clone(), "merged"));
                if *conflicts > 0 {
                    manual
                        .entry(format!("{}@{}", row.module, row.to))
                        .or_default()
                        .push(format!(
                            "resolve the conflict markers `git merge-file` left in {path}"
                        ));
                }
            }
            Action::Merge { .. } => {
                unsettled.insert(&row.module);
            }
            Action::Nothing => {}
        }
        if matches!(row.class, Class::Manual | Class::Run) && row.path.is_none() {
            // A step the module declared: one `[pending]` row per revision.
            manual
                .entry(row.step.clone().unwrap_or_default())
                .or_default()
                .push(step_of(row));
        } else if row.class == Class::Manual {
            if owned::kind(path) == Kind::Owned {
                unsettled.insert(&row.module);
            } else {
                manual
                    .entry(format!("{}@{}", row.module, row.to))
                    .or_default()
                    .push(step_of(row));
            }
        }
    }

    // The record: each module at this CLI's revision, but an unsettled
    // one, which keeps the revision it had.
    let fresh_record = plan.fresh.get("brocanth.toml").cloned().unwrap_or_default();
    let record = if unsettled.is_empty() {
        fresh_record
    } else {
        let body = owned::unstamp(&fresh_record).map_or(fresh_record.clone(), |(b, _)| b);
        let keep: BTreeMap<&str, u32> = unsettled
            .iter()
            .map(|m| (*m, plan.from.get(*m).copied().unwrap_or(0)))
            .collect();
        owned::stamp("brocanth.toml", &with_revisions(&body, &keep))
    };
    let marker = root.join("brocanth.toml");
    if std::fs::read_to_string(&marker).ok().as_deref() != Some(record.as_str()) {
        writes.push((marker, record, "rewritten"));
    }

    // The lock: a row moves where the file got the new text (`Lock::next`).
    let texts: BTreeMap<String, String> = writes
        .iter()
        .filter_map(|(full, text, _)| Some((relative(root, full)?, text.clone())))
        .collect();
    let written: BTreeSet<String> = texts.keys().cloned().collect();
    let gone: BTreeSet<String> = deletes.iter().filter_map(|f| relative(root, f)).collect();
    let mut next = Lock::next(
        plan.old_lock.as_ref().map(|(_, l)| l),
        &plan.fresh_lock,
        &written,
        |path| match texts.get(path) {
            Some(text) => Some(text.clone()),
            None if gone.contains(path) => None,
            None => std::fs::read_to_string(root.join(path)).ok(),
        },
    );
    for (step, what) in manual {
        next.pending.insert(step, what.join("; "));
    }
    let lock = owned::stamp(crate::lock::PATH, &next.render());
    if plan.old_lock.as_ref().map(|(t, _)| t.as_str()) != Some(lock.as_str()) {
        writes.push((root.join(crate::lock::PATH), lock, "rewritten"));
    }

    let legacy = plan.legacy.then(|| root.join(crate::choices::LEGACY_FLAGS));
    remove::apply(root, &writes, legacy.as_deref(), &deletes, "upgrade")?;
    for full in &deletes {
        remove::prune(root, full);
    }
    Ok(())
}

/// The `[pending]` text of a manual row.
fn step_of(row: &Row) -> String {
    let Some(path) = row.path.as_deref() else {
        return row.what.clone();
    };
    if row.what.starts_with("moved to") {
        format!("move your lines from {path} into its new file, then delete {path}")
    } else if row.what.starts_with("brocanth no longer writes") {
        format!("delete {path} or keep it: brocanth no longer writes it")
    } else if path.starts_with("migrations/") {
        format!("write brocanth's change to {path} as a new migration")
    } else {
        format!("make brocanth's change to {path} by hand (`brocanth upgrade` prints it)")
    }
}

/// `body`, a `brocanth.toml` without its stamp, with the `revision` of each
/// table in `keep` set to its value: `core` for `[project]`, a module key
/// for `[modules.<key>]`.
fn with_revisions(body: &str, keep: &BTreeMap<&str, u32>) -> String {
    let mut out = String::with_capacity(body.len());
    let mut table: Option<String> = None;
    for line in body.split_inclusive('\n') {
        let bare = line.trim_end();
        if let Some(name) = bare.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            table = Some(match name {
                "project" => CORE.to_string(),
                other => other.strip_prefix("modules.").unwrap_or("").to_string(),
            });
        } else if bare.starts_with("revision = ") {
            if let Some(rev) = table.as_deref().and_then(|t| keep.get(t)) {
                out.push_str(&format!("revision = {rev}\n"));
                continue;
            }
        }
        out.push_str(line);
    }
    out
}

fn relative(root: &Path, full: &Path) -> Option<String> {
    full.strip_prefix(root)
        .ok()
        .map(|p| p.to_string_lossy().replace('\\', "/"))
}

// -- --done -----------------------------------------------------------------

/// The lock after `--done <step>`: the pending row gone, and each manual
/// file of that module recorded at the text this brocanth writes, so it
/// reads as yours from now on. Refused when no such step is pending.
pub(crate) fn done(plan: &Plan, step: &str) -> Result<String, Vec<Diagnostic>> {
    let pending: Vec<&String> = plan
        .old_lock
        .iter()
        .flat_map(|(_, l)| l.pending.keys())
        .collect();
    let Some((_, old)) = plan
        .old_lock
        .as_ref()
        .filter(|(_, l)| l.pending.contains_key(step))
    else {
        let help = if pending.is_empty() {
            "nothing is pending; `brocanth upgrade` lists what is behind".to_string()
        } else {
            let listed: Vec<String> = pending.iter().map(|s| format!("`{s}`")).collect();
            format!("pass one of {}", listed.join(", "))
        };
        return Err(vec![Diagnostic::error(
            "upgrade",
            format!("no pending step is called `{step}`"),
        )
        .at(crate::lock::PATH)
        .help(help)]);
    };
    let module = step.rsplit_once('@').map_or(step, |(m, _)| m);
    let mut next = old.clone();
    next.pending.remove(step);
    for row in &plan.report.rows {
        if row.class != Class::Manual || row.module != module {
            continue;
        }
        let Some(path) = row.path.as_deref() else {
            continue;
        };
        if owned::kind(path) == Kind::Owned {
            continue;
        }
        match plan.fresh_lock.files.get(path) {
            Some(fresh) => {
                next.files.insert(path.to_string(), fresh.clone());
            }
            None => {
                next.files.remove(path);
            }
        }
    }
    Ok(owned::stamp(crate::lock::PATH, &next.render()))
}

// -- add and remove on a project that is behind -----------------------------

/// Refuse `add` or `remove` (`command`) on a project this brocanth must
/// upgrade first: a revision behind, a record from before the
/// `ObjectStore` Kind, or an old `src/flags.rs` (MV18, MV19). One kind of
/// change per command: a reviewer sees an add, not an add and an upgrade.
pub(crate) fn refuse_behind(
    root: &Path,
    recorded: &str,
    record: &Record,
    command: &str,
) -> Result<(), Vec<Diagnostic>> {
    let doc: DocumentMut = recorded
        .parse()
        .map_err(|e| toml_error("brocanth.toml", &e))?;
    let revisions = Revisions::of(&doc, record);
    if let Some(d) = revisions.ahead() {
        return Err(vec![d]);
    }
    let mut why: Vec<String> = revisions
        .behind()
        .iter()
        .map(|b| format!("{} {} -> {}", b.module, b.from, b.to))
        .collect();
    if let Some(key) = record.upgraded {
        why.push(format!(
            "`storage` has no backend recorded; the upgrade records `{key}`"
        ));
    }
    if root.join(crate::choices::LEGACY_FLAGS).exists() {
        why.push("src/flags.rs is from before src/modules/; the upgrade moves its values".into());
    }
    if why.is_empty() {
        return Ok(());
    }
    let mut d = Diagnostic::error("behind", "this project is behind this brocanth")
        .at("brocanth.toml")
        .note(format!(
            "`brocanth {command}` regenerates every module, and would mix the upgrade into its own change"
        ));
    for line in why {
        d = d.note(line);
    }
    Err(vec![d.help(format!(
        "run brocanth upgrade first (`brocanth upgrade`, then `--apply`), then `brocanth {command}` again"
    ))])
}

// -- a project from before src/modules/ -------------------------------------

/// The old `src/flags.rs` of the project at `root`, moved into the module
/// files of `shapes`. `None` when there is no such file.
///
/// The file is read as text. It must hold only what the generator wrote:
/// `WITH_CONFIG` and `RENAMES` entries of two string literals. Anything
/// else is the developer's, and an edit is never overwritten, so the
/// command writes nothing and prints the lines to move by hand.
pub(crate) fn legacy_flags(
    root: &Path,
    shapes: &[crate::choices::Shape],
) -> Result<Option<crate::choices::Moved>, Vec<Diagnostic>> {
    let path = root.join(crate::choices::LEGACY_FLAGS);
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Ok(None);
    };
    let help = "move these lines to src/modules/<module>.rs, then delete src/flags.rs";
    let legacy = crate::choices::read_legacy(&text).map_err(|lines| {
        let mut d = Diagnostic::error(
            "flags",
            "src/flags.rs holds lines that `brocanth` did not write",
        )
        .at(crate::choices::LEGACY_FLAGS)
        .note("the flag choices now live in src/modules/, one file per module");
        for line in &lines {
            d = d.note(format!("not moved: {}", line.trim()));
        }
        vec![d.help(help)]
    })?;
    let moved = crate::choices::move_legacy(&legacy, shapes);
    if !moved.stranded.is_empty() {
        let mut d = Diagnostic::error(
            "flags",
            "src/flags.rs renames a flag that no module of this project declares",
        )
        .at(crate::choices::LEGACY_FLAGS)
        .note("the flag choices now live in src/modules/, one file per module");
        for line in &moved.stranded {
            d = d.note(format!("not moved: {line}"));
        }
        return Err(vec![d.help(
            "delete these lines from src/flags.rs, then run `brocanth upgrade` again",
        )]);
    }
    Ok(Some(moved))
}

/// A module file that exists while an old `src/flags.rs` holds a choice for
/// it: both cannot be right, so the person decides.
fn legacy_in_the_way(path: &str) -> Diagnostic {
    Diagnostic::error(
        "flags",
        format!("src/flags.rs holds a choice for {path}, which already exists"),
    )
    .at(crate::choices::LEGACY_FLAGS)
    .help(format!(
        "move the choice into {path} by hand, then delete src/flags.rs"
    ))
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

    /// What `create` writes for the modules `root` records, as a tree.
    fn fresh_of(root: &Path) -> BTreeMap<String, String> {
        let record = add::read_record(&read(root, "brocanth.toml")).expect("a record");
        let answers = Answers {
            name: record.name,
            title: record.title,
            picks: record.enabled,
            named: record.named,
            local: None,
            git: false,
        };
        create::scaffold(&answers)
            .expect("the modules agree")
            .into_iter()
            .collect()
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

    fn add_cache(root: &Path, force: bool) -> Outcome {
        add::run(
            &ui(),
            Some(root),
            add::AddArgs {
                modules: vec!["cache".into()],
                force,
                questions: false,
                json: false,
                options: Vec::new(),
            },
        )
    }

    /// The contract of `docs/module-versions.md` §8: an old golden,
    /// upgraded with `--apply`, equals a fresh generation of its modules,
    /// byte for byte, `brocanth.lock` included. `db` is from `ddf45a7a`,
    /// before the lock (the adoption path); `everything` is from
    /// `8dc37e6f`, with a lock, and two module files and `AGENTS.md` that
    /// later commits changed (MV33); `default` is from `f1d99a00`, with a
    /// lock, and the Dockerfile and ci.yml that the pins changed (MV48).
    fn upgrades_to_a_fresh_generation_byte_for_byte(name: &str) {
        {
            let root = fixture(name);
            let before = tree(&root);
            let plan = plan_of(&root);
            assert_eq!(tree(&root), before, "{name}: the report wrote something");
            assert!(
                rows(&plan, Class::Manual).is_empty(),
                "{name}: {}",
                text(&plan.report)
            );
            assert!(plan.report.behind_or_pending(), "{name}: nothing to do?");
            apply(&plan).unwrap_or_else(|e| panic!("{name}: {}", said(&e)));
            let have = tree(&root);
            let want = fresh_of(&root);
            for (path, text) in &want {
                let got = have.get(path).map_or("", String::as_str);
                assert!(
                    got == text,
                    "{name}: {path} differs from a fresh generation:\n{}",
                    lines_diff(got, text)
                );
            }
            assert_eq!(have.len(), want.len(), "{name}: other files on disk");

            // Again: up to date, and `--check` passes.
            let again = plan_of(&root);
            assert!(
                !again.report.behind_or_pending(),
                "{name}: {}",
                text(&again.report)
            );
            assert!(text(&again.report).starts_with("my-blog is up to date"));
            let _ = std::fs::remove_dir_all(&root);
        }
    }

    #[test]
    fn the_default_golden_of_f1d99a00_upgrades_to_a_fresh_generation() {
        upgrades_to_a_fresh_generation_byte_for_byte("default");
    }

    #[test]
    fn the_db_golden_of_ddf45a7a_upgrades_to_a_fresh_generation() {
        upgrades_to_a_fresh_generation_byte_for_byte("db");
    }

    #[test]
    fn the_everything_golden_of_8dc37e6f_upgrades_to_a_fresh_generation() {
        upgrades_to_a_fresh_generation_byte_for_byte("everything");
    }

    /// The two module files `8dc37e6f` wrote that brocanth since changed:
    /// rewritten with the lock, unknown without it (MV20). Without the
    /// lock each is a manual row, the rest applies, and `--done` records
    /// the new text for each.
    #[test]
    fn a_project_without_a_lock_treats_each_changed_file_as_edited() {
        let root = fixture("everything");
        std::fs::remove_file(root.join(crate::lock::PATH)).expect("no lock");
        // Each file of the developer's that brocanth changed since: two
        // module files at least, and whatever later work changed.
        let fresh = fresh_of(&root);
        let disk = tree(&root);
        let changed: Vec<&str> = fresh
            .iter()
            .filter(|(path, text)| {
                owned::kind(path) == Kind::Theirs
                    && disk.get(*path).is_some_and(|have| have != *text)
            })
            .map(|(path, _)| path.as_str())
            .collect();
        for path in ["src/modules/middleware_csrf.rs", "src/modules/i18n.rs"] {
            assert!(changed.contains(&path), "{path}: {changed:?}");
        }
        let old: Vec<String> = changed.iter().map(|p| read(&root, p)).collect();
        let plan = plan_of(&root);
        let mut manual = rows(&plan, Class::Manual);
        manual.sort_unstable();
        assert_eq!(manual, changed);
        let i18n = plan
            .report
            .rows
            .iter()
            .find(|r| r.path.as_deref() == Some("src/modules/i18n.rs"))
            .expect("a row for i18n.rs");
        assert_eq!(i18n.module, "i18n");
        assert!(i18n.what.contains("no record"), "{i18n:?}");
        assert!(i18n.diff.as_deref().unwrap_or("").contains("Variance"));
        assert!(rows(&plan, Class::Auto).contains(&"AGENTS.md"));
        assert!(rows(&plan, Class::Auto).contains(&crate::lock::PATH));
        // One pending step per module with a manual row.
        let steps: BTreeSet<String> = plan
            .report
            .rows
            .iter()
            .filter(|r| r.class == Class::Manual)
            .map(|r| format!("{}@{}", r.module, r.to))
            .collect();
        apply(&plan).unwrap_or_else(|e| panic!("{}", said(&e)));
        for (path, was) in changed.iter().zip(&old) {
            assert_eq!(&read(&root, path), was, "{path} was written");
        }
        let written = lock(&root);
        assert_eq!(
            written.pending.keys().cloned().collect::<BTreeSet<_>>(),
            steps
        );
        let i18n_step = format!("i18n@{}", create::module_revision("i18n"));
        assert!(written.pending[&i18n_step].contains("src/modules/i18n.rs"));
        for (path, text) in tree(&root) {
            if path == crate::lock::PATH || changed.contains(&path.as_str()) {
                continue;
            }
            assert_eq!(Some(&text), fresh.get(&path), "{path}");
        }

        // The report still shows each row, with its diff, and each step.
        let again = plan_of(&root);
        let mut manual = rows(&again, Class::Manual);
        manual.sort_unstable();
        assert_eq!(manual, changed);
        let pending = again
            .report
            .rows
            .iter()
            .filter(|r| r.class == Class::Pending)
            .count();
        assert_eq!(pending, steps.len());
        assert!(again.report.behind_or_pending());

        // `--done` clears one step, and its file reads as yours.
        let done_lock = done(&again, &i18n_step).unwrap_or_else(|e| panic!("{}", said(&e)));
        std::fs::write(root.join(crate::lock::PATH), done_lock).expect("write");
        let after = plan_of(&root);
        let mut manual = rows(&after, Class::Manual);
        manual.sort_unstable();
        // Every file of the step reads as yours now: `i18n.rs`, and each
        // other file a later `i18n` revision changed.
        let step = &written.pending[&i18n_step];
        let left: Vec<&str> = changed
            .iter()
            .copied()
            .filter(|p| !step.contains(p))
            .collect();
        assert_eq!(manual, left);
        let pending: BTreeSet<String> = after
            .report
            .rows
            .iter()
            .filter_map(|r| r.step.clone())
            .collect();
        let mut want = steps.clone();
        want.remove(&i18n_step);
        assert_eq!(pending, want);
        assert_eq!(
            lock(&root).files["src/modules/i18n.rs"].hash,
            crate::lock::hash(&fresh["src/modules/i18n.rs"])
        );

        // A step that is not pending is refused, with the ones that are.
        let refused = said(&done(&after, &i18n_step).expect_err("done already"));
        assert!(refused.contains("`middleware-csrf@1`"), "{refused}");
        let _ = std::fs::remove_dir_all(&root);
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
    /// longer writes (unedited and edited), and a missing config key.
    #[test]
    fn each_class_is_found_and_only_the_auto_rows_are_written() {
        let root = project("classes", &["config", "db"]);
        let fresh = tree(&root);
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
        let older = body.replacen(
            &format!("revision = {}\n", create::CORE_REVISION),
            "revision = 0\n",
            1,
        );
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

        apply(&plan).unwrap_or_else(|e| panic!("{}", said(&e)));
        assert_eq!(read(&root, "src/pages/mod.rs"), fresh["src/pages/mod.rs"]);
        assert_eq!(read(&root, "src/pages/about.rs"), mine);
        assert_eq!(read(&root, "src/pages/index.rs"), index);
        assert_eq!(read(&root, "src/main.rs"), main);
        assert!(!root.join("src/pages/users/[id].rs").exists());
        assert!(!root.join("src/old.rs").exists());
        assert_eq!(read(&root, "src/older.rs"), "older, and mine\n");
        // The key comes in; the developer's key stays.
        let config = read(&root, "config/development.toml");
        assert!(config.contains(&line), "{config}");
        assert!(config.contains("mine = 1"), "{config}");
        // An edited owned file holds the core's revision; the manual rows
        // of the developer's files are pending.
        let record = read(&root, "brocanth.toml");
        assert!(
            record.contains("[project]\nname = \"my-blog\"\ntitle = \"My Blog\"\nrevision = 0\n"),
            "{record}"
        );
        assert_eq!(owned::unedited(&record), Some(true));
        let l = lock(&root);
        let core = format!("core@{}", create::CORE_REVISION);
        assert_eq!(l.pending.keys().collect::<Vec<_>>(), [&core]);
        assert!(l.pending[&core].contains("src/pages/about.rs"));
        assert!(l.pending[&core].contains("src/older.rs"));
        assert!(!l.pending[&core].contains("src/main.rs"));
        assert!(!l.files.contains_key("src/old.rs"));

        // The next report: the core still behind, for the owned edit.
        let again = plan_of(&root);
        assert_eq!(again.report.behind.len(), 1);
        assert_eq!(
            rows(&again, Class::Manual),
            ["src/main.rs", "src/older.rs", "src/pages/about.rs"]
        );
        assert!(
            rows(&again, Class::Auto).is_empty(),
            "{}",
            text(&again.report)
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A project with no lock gets back a file it lacks: nothing records
    /// that the developer deleted it. With a lock, a deleted file stays
    /// deleted.
    #[test]
    fn a_deleted_file_stays_deleted_where_the_lock_says_so() {
        let root = fixture("db");
        std::fs::remove_file(root.join("src/pages/about.rs")).expect("delete");
        let plan = plan_of(&root);
        assert!(rows(&plan, Class::Auto).contains(&"src/pages/about.rs"));
        apply(&plan).unwrap_or_else(|e| panic!("{}", said(&e)));
        assert!(root.join("src/pages/about.rs").exists());

        std::fs::remove_file(root.join("src/pages/about.rs")).expect("delete");
        let plan = plan_of(&root);
        assert!(!plan.report.behind_or_pending(), "{}", text(&plan.report));
        apply(&plan).unwrap_or_else(|e| panic!("{}", said(&e)));
        assert!(!root.join("src/pages/about.rs").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// `add` and `remove` refuse a project that is behind, `--force` or
    /// not, and say to run the upgrade; after it, both go through.
    #[test]
    fn add_and_remove_refuse_a_project_that_is_behind() {
        let root = fixture("db");
        let before = tree(&root);
        let remove = |root: &Path| {
            remove::run(
                &ui(),
                Some(root),
                remove::RemoveArgs {
                    modules: vec!["cache".into()],
                    force: true,
                },
            )
        };
        let refused = said(&add_cache(&root, true).expect_err("behind"));
        assert!(refused.contains("run brocanth upgrade first"), "{refused}");
        assert!(refused.contains("db 0 -> 1"), "{refused}");
        let core = format!("core 0 -> {}", create::CORE_REVISION);
        assert!(refused.contains(&core), "{refused}");
        let refused = said(&remove(&root).expect_err("behind"));
        assert!(refused.contains("brocanth remove"), "{refused}");
        assert_eq!(tree(&root), before, "a refused command wrote something");

        apply(&plan_of(&root)).unwrap_or_else(|e| panic!("{}", said(&e)));
        if let Err(e) = add_cache(&root, false) {
            panic!("{}", said(&e));
        }
        if let Err(e) = remove(&root) {
            panic!("{}", said(&e));
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A record from before the `ObjectStore` Kind: `add` refuses, and the
    /// upgrade records the backend.
    #[test]
    fn a_storage_without_a_backend_is_recorded_by_the_upgrade() {
        let root = project("storagerecord", &["storage", "storage-fs"]);
        let want = tree(&root);
        // The record as an older brocanth wrote it: no backend.
        let record = read(&root, "brocanth.toml");
        let mut doc: DocumentMut = owned::unstamp(&record)
            .expect("stamped")
            .0
            .parse()
            .expect("toml");
        doc["modules"]["enabled"]
            .as_array_mut()
            .expect("a list")
            .retain(|v| v.as_str() != Some("storage-fs"));
        doc["modules"]
            .as_table_mut()
            .expect("a table")
            .remove("storage-fs");
        std::fs::write(
            root.join("brocanth.toml"),
            owned::stamp("brocanth.toml", &doc.to_string()),
        )
        .expect("write");
        let refused = said(&add_cache(&root, false).expect_err("a record upgrade"));
        assert!(refused.contains("records `storage-fs`"), "{refused}");

        let plan = plan_of(&root);
        let row = plan
            .report
            .rows
            .iter()
            .find(|r| r.module == "storage-fs")
            .expect("a row for the backend");
        assert!(row.what.contains("records `storage-fs`"), "{row:?}");
        apply(&plan).unwrap_or_else(|e| panic!("{}", said(&e)));
        assert_eq!(read(&root, "brocanth.toml"), want["brocanth.toml"]);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// An old `src/flags.rs` moves into the module files on `--apply`, and
    /// `add` refuses until it has. A line the generator did not write
    /// stops the upgrade.
    #[test]
    fn an_old_flags_file_moves_into_the_module_files() {
        let root = project("legacy", &["config", "sessions"]);
        // The project as the generator wrote it before src/modules/ and
        // before the lock.
        for path in ["src/modules", "src/plugins/shape.rs", crate::lock::PATH] {
            let full = root.join(path);
            let _ = std::fs::remove_dir_all(&full);
            let _ = std::fs::remove_file(&full);
        }
        std::fs::write(
            root.join("src/flags.rs"),
            "pub const WITH_CONFIG: bool = true;\n\
             pub const RENAMES: &[(&str, &str)] = &[\n    (\"sessions.cookie\", \"cookie\"),\n];\n",
        )
        .expect("write");
        let refused = said(&add_cache(&root, false).expect_err("src/flags.rs"));
        assert!(
            refused.contains("src/flags.rs is from before src/modules/"),
            "{refused}"
        );

        let plan = plan_of(&root);
        assert!(rows(&plan, Class::Auto).contains(&"src/flags.rs"));
        apply(&plan).unwrap_or_else(|e| panic!("{}", said(&e)));
        assert!(!root.join("src/flags.rs").exists());
        // `WITH_CONFIG` has nowhere to go: the flags are on beside a file.
        assert!(!read(&root, "src/modules/brocanth.rs").contains("flags_with_config"));
        assert!(read(&root, "src/modules/sessions.rs")
            .contains("rename: &[(Key::Cookie, Flag::As(\"cookie\"))],"));
        assert!(root.join("src/plugins/shape.rs").exists());
        // The choice is the developer's: the lock holds the generator's
        // text, so nothing is left to write.
        assert!(rows(&plan_of(&root), Class::Auto).is_empty());
        let _ = std::fs::remove_dir_all(&root);

        // A line the generator did not write: nothing moves.
        let root = project("legacy2", &["config", "sessions"]);
        let _ = std::fs::remove_dir_all(root.join("src/modules"));
        std::fs::write(
            root.join("src/flags.rs"),
            "pub const WITH_CONFIG: bool = false;\npub const MINE: u8 = 1;\n",
        )
        .expect("write");
        let before = tree(&root);
        let refused = said(&super::plan(&root, None).err().expect("a line of theirs"));
        assert!(refused.contains("pub const MINE: u8 = 1;"), "{refused}");
        assert!(
            refused
                .contains("move these lines to src/modules/<module>.rs, then delete src/flags.rs"),
            "{refused}"
        );
        assert_eq!(tree(&root), before);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_edited_record_or_lock_force_and_a_newer_project_are_refused() {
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

        let refused = said(
            &run(
                &ui(),
                Some(&root),
                UpgradeArgs {
                    apply: true,
                    merge: false,
                    json: false,
                    check: false,
                    done: None,
                    force: true,
                },
            )
            .expect_err("no --force"),
        );
        assert!(refused.contains("never discards an edit"), "{refused}");

        // A newer brocanth wrote it.
        let body = owned::unstamp(&record).expect("stamped").0;
        let newer = body.replacen(
            &format!("revision = {}\n", create::CORE_REVISION),
            "revision = 99\n",
            1,
        );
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
                    apply: false,
                    merge: false,
                    json: false,
                    check: true,
                    done: None,
                    force: false,
                },
            )
            .unwrap_or_else(|e| panic!("{}", said(&e)))
        };
        assert_eq!(check(&root), ExitCode::FAILURE);
        apply(&plan_of(&root)).unwrap_or_else(|e| panic!("{}", said(&e)));
        assert_eq!(check(&root), ExitCode::SUCCESS);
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

    /// The project at `root` as an older brocanth recorded it: each module
    /// of `keep` at its revision there.
    fn record_revisions(root: &Path, keep: &[(&str, u32)]) {
        let record = read(root, "brocanth.toml");
        let body = owned::unstamp(&record).expect("stamped").0;
        let keep: BTreeMap<&str, u32> = keep.iter().copied().collect();
        std::fs::write(
            root.join("brocanth.toml"),
            owned::stamp("brocanth.toml", &with_revisions(&body, &keep)),
        )
        .expect("write");
    }

    /// The steps a module declares (`Manifest::upgrade`) show for a project
    /// at an older revision, with their `only_with` module, and hide
    /// without it; `--apply` moves them into `[pending]`, and `--done`
    /// clears them.
    #[test]
    fn a_declared_step_shows_with_its_module_and_hides_without_it() {
        let picks = [
            "config",
            "db",
            "commands",
            "policy",
            "rls",
            "storage",
            "storage-fs",
            "storage-index",
            "storage-routes",
            "middleware",
            "middleware-csrf",
        ];
        let root = project("steps", &picks);
        record_revisions(&root, &[("storage-index", 0), ("storage-routes", 0)]);
        let plan = plan_of(&root);
        let report = text(&plan.report);
        let runs: Vec<&Row> = plan
            .report
            .rows
            .iter()
            .filter(|r| r.class == Class::Run)
            .collect();
        assert_eq!(runs.len(), 2, "{report}");
        assert_eq!(runs[0].command.as_deref(), Some("brocanth rls make <name>"));
        assert_eq!(runs[0].step.as_deref(), Some("storage-index@1"));
        assert!(runs[0].why.as_deref().unwrap_or("").contains("D68, D69"));
        assert_eq!(runs[1].command.as_deref(), Some("migrate up"));
        assert!(
            report.contains("storage-index 0 -> 1: claims, the change of owner"),
            "{report}"
        );
        assert!(
            report.contains("  run      brocanth rls make <name>\n"),
            "{report}"
        );
        let manual = plan
            .report
            .rows
            .iter()
            .find(|r| r.module == "storage-routes" && r.class == Class::Manual)
            .expect("the storage-routes step");
        assert!(manual.what.contains("server_max_body"), "{report}");
        assert_eq!(manual.step.as_deref(), Some("storage-routes@1"));
        let json = json(&plan.report);
        assert!(
            json.contains("\"command\": \"brocanth rls make <name>\""),
            "{json}"
        );
        assert!(plan.report.behind_or_pending());

        apply(&plan).unwrap_or_else(|e| panic!("{}", said(&e)));
        let l = lock(&root);
        assert!(
            l.pending["storage-index@1"].contains("brocanth rls make <name>; migrate up"),
            "{:?}",
            l.pending
        );
        assert!(l.pending["storage-routes@1"].contains("server_max_body"));
        let again = plan_of(&root);
        assert!(again.report.behind.is_empty(), "{}", text(&again.report));
        assert_eq!(rows(&again, Class::Run), Vec::<&str>::new());
        assert_eq!(
            again
                .report
                .rows
                .iter()
                .filter(|r| r.class == Class::Pending)
                .count(),
            2
        );
        let cleared = done(&again, "storage-index@1").unwrap_or_else(|e| panic!("{}", said(&e)));
        assert!(!cleared.contains("storage-index@1"));
        let _ = std::fs::remove_dir_all(&root);

        // Without `rls`: the run steps of storage-index do not apply.
        let picks: Vec<&'static str> = picks.iter().copied().filter(|k| *k != "rls").collect();
        let root = project("steps-no-rls", &picks);
        record_revisions(&root, &[("storage-index", 0)]);
        let plan = plan_of(&root);
        assert!(
            !plan.report.rows.iter().any(|r| r.class == Class::Run),
            "{}",
            text(&plan.report)
        );
        assert_eq!(plan.report.behind.len(), 1);
        assert_eq!(
            plan.report.behind[0].why,
            ["claims, the change of owner and the unclaimed-upload sweep"]
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// `db` at revision 2, where an older `src/db_old.rs` moved into its
    /// plugin, and a changed default.
    struct MovedDb;

    impl brocanth_scaffold::Module for MovedDb {
        fn manifest(&self) -> brocanth_scaffold::Manifest {
            brocanth_db::scaffold::Database
                .manifest()
                .revision(2)
                .upgrade(
                    brocanth_scaffold::Upgrade::to(2, "the pool moved into its plugin")
                        .moved("src/db_old.rs", "src/plugins/db/mod.rs")
                        .default_changed("db", "max_connections", "5", "10", "a busier default"),
                )
        }
        fn contribute(
            &self,
            project: &brocanth_scaffold::Project,
            s: &mut brocanth_scaffold::Scaffold,
        ) {
            brocanth_db::scaffold::Database.contribute(project, s);
        }
    }

    /// A `Moved` step: the old file, unedited, is deleted; edited, it is a
    /// manual row that names the new path. A `DefaultChanged` step is a
    /// manual row with both values, and the config keeps its value.
    #[test]
    fn a_moved_file_and_a_changed_default_are_reported() {
        crate::modules::with_extra(&[&MovedDb], || {
            let root = project("moved", &["config", "db"]);
            record_revisions(&root, &[("db", 1)]);
            let old = "// the pool, as an older brocanth wrote it\n";
            std::fs::write(root.join("src/db_old.rs"), old).expect("write");
            let mut l = lock(&root);
            l.files.insert(
                "src/db_old.rs".to_string(),
                crate::lock::Row {
                    hash: crate::lock::hash(old),
                    by: vec!["db".into()],
                },
            );
            std::fs::write(
                root.join(crate::lock::PATH),
                owned::stamp(crate::lock::PATH, &l.render()),
            )
            .expect("write the lock");

            let plan = plan_of(&root);
            let report = text(&plan.report);
            let moved = plan
                .report
                .rows
                .iter()
                .find(|r| r.path.as_deref() == Some("src/db_old.rs"))
                .expect("a row for the old file");
            assert_eq!(moved.class, Class::Auto, "{report}");
            assert_eq!(
                moved.what,
                "moved to src/plugins/db/mod.rs; unedited, deleted"
            );
            let default = plan
                .report
                .rows
                .iter()
                .find(|r| r.what.contains("max_connections"))
                .expect("the default row");
            assert_eq!(default.class, Class::Manual);
            assert!(
                default.what.contains("now defaults to 10, was 5"),
                "{report}"
            );
            assert!(
                report.contains("db 1 -> 2: the pool moved into its plugin"),
                "{report}"
            );

            // Edited: a manual row that says where the lines go.
            std::fs::write(root.join("src/db_old.rs"), format!("{old}// mine\n")).expect("edit");
            let plan = plan_of(&root);
            let moved = plan
                .report
                .rows
                .iter()
                .find(|r| r.path.as_deref() == Some("src/db_old.rs"))
                .expect("a row for the old file");
            assert_eq!(moved.class, Class::Manual);
            assert_eq!(
                moved.what,
                "moved to src/plugins/db/mod.rs, and you edited it"
            );
            assert!(
                moved
                    .help
                    .as_deref()
                    .unwrap_or("")
                    .contains("move your lines into src/plugins/db/mod.rs"),
                "{moved:?}"
            );
            apply(&plan).unwrap_or_else(|e| panic!("{}", said(&e)));
            assert!(root.join("src/db_old.rs").exists());
            let pending = &lock(&root).pending["db@2"];
            assert!(
                pending.contains("move your lines from src/db_old.rs"),
                "{pending}"
            );
            assert!(pending.contains("max_connections"), "{pending}");
            let _ = std::fs::remove_dir_all(&root);
        });
    }

    /// `git` in `root`, with an identity and no hooks or signing of the
    /// person running the tests.
    fn git(root: &Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(root)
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
    }

    /// A project whose `src/pages/about.rs` an older template wrote, with
    /// the core one revision behind; in one git commit when `in_git`.
    /// Answers the older text.
    fn merge_project(name: &str, in_git: bool) -> (PathBuf, String) {
        let root = project(name, &["config", "db"]);
        let old = written_by_an_older_template(&root, "src/pages/about.rs");
        record_revisions(&root, &[("core", 0)]);
        if in_git {
            git(&root, &["init", "-q"]);
            git(&root, &["add", "-A"]);
            git(&root, &["commit", "-q", "-m", "brocanth create"]);
        }
        (root, old)
    }

    fn about(plan: &Plan) -> &Row {
        plan.report
            .rows
            .iter()
            .find(|r| r.path.as_deref() == Some("src/pages/about.rs"))
            .expect("a row for about.rs")
    }

    /// §6.4: an edit brocanth also changed merges with the base the lock
    /// proves in git. A clean merge is written with `--merge` only, and
    /// until then the core keeps its revision (MV15).
    #[test]
    fn an_edit_merges_cleanly_with_its_base_from_git() {
        let (root, old) = merge_project("merge-clean", true);
        let fresh = fresh_of(&root)["src/pages/about.rs"].clone();
        let mine = format!("{old}// mine\n");
        std::fs::write(root.join("src/pages/about.rs"), &mine).expect("edit");

        let plan = plan_of(&root);
        let row = about(&plan);
        assert_eq!(row.class, Class::Merge, "{}", text(&plan.report));
        assert!(row.what.contains("merges cleanly"), "{row:?}");
        assert_eq!(row.base.as_deref().map(str::len), Some(8));
        assert!(row
            .diff
            .as_deref()
            .unwrap_or("")
            .contains("- // An older template."));
        let report = text(&plan.report);
        assert!(report.contains("1 merge"), "{report}");
        assert!(report.contains("add `--merge` to `--apply`"), "{report}");
        assert!(json(&plan.report).contains("\"class\": \"merge\""));

        // `--apply` alone: the file stays, and so does the core's revision.
        apply_with(&plan, false).unwrap_or_else(|e| panic!("{}", said(&e)));
        assert_eq!(read(&root, "src/pages/about.rs"), mine);
        assert!(read(&root, "brocanth.toml").contains("revision = 0"));

        let plan = plan_of(&root);
        apply_with(&plan, true).unwrap_or_else(|e| panic!("{}", said(&e)));
        assert_eq!(
            read(&root, "src/pages/about.rs"),
            format!("{fresh}// mine\n")
        );
        assert!(!read(&root, "brocanth.toml").contains("revision = 0"));
        let l = lock(&root);
        assert_eq!(
            l.files["src/pages/about.rs"].hash,
            crate::lock::hash(&fresh)
        );
        assert!(l.pending.is_empty(), "{:?}", l.pending);
        let again = plan_of(&root);
        assert!(!again.report.behind_or_pending(), "{}", text(&again.report));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A conflicting edit is written with its markers, and `[pending]`
    /// says to resolve them.
    #[test]
    fn a_conflicting_edit_is_written_with_markers_and_pends() {
        let (root, old) = merge_project("merge-conflict", true);
        let mine = old.replacen("// An older template.", "// An older template, mine.", 1);
        std::fs::write(root.join("src/pages/about.rs"), &mine).expect("edit");

        let plan = plan_of(&root);
        let row = about(&plan);
        assert_eq!(row.class, Class::Merge);
        assert!(row.what.contains("1 conflict (line "), "{row:?}");
        apply_with(&plan, true).unwrap_or_else(|e| panic!("{}", said(&e)));
        let merged = read(&root, "src/pages/about.rs");
        assert!(
            merged.contains("<<<<<<< yours\n// An older template, mine.\n"),
            "{merged}"
        );
        assert!(merged.contains(">>>>>>> brocanth\n"), "{merged}");
        let l = lock(&root);
        assert!(
            l.pending[&format!("core@{}", create::CORE_REVISION)].contains(
                "resolve the conflict markers `git merge-file` left in src/pages/about.rs"
            ),
            "{:?}",
            l.pending
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// No git, or a commit whose text is not the one the lock records: no
    /// base, so a manual row with the two-way diff.
    #[test]
    fn without_git_or_a_proved_base_an_edit_is_manual() {
        let (root, old) = merge_project("merge-nogit", false);
        std::fs::write(root.join("src/pages/about.rs"), format!("{old}// mine\n")).expect("edit");
        let plan = plan_of(&root);
        let row = about(&plan);
        assert_eq!(row.class, Class::Manual, "{row:?}");
        assert!(row.base.is_none());
        let _ = std::fs::remove_dir_all(&root);

        // The edit was committed with the lock: the committed text does not
        // match the recorded hash, so it is no base.
        let root = project("merge-mismatch", &["config", "db"]);
        let old = written_by_an_older_template(&root, "src/pages/about.rs");
        std::fs::write(root.join("src/pages/about.rs"), format!("{old}// mine\n")).expect("edit");
        git(&root, &["init", "-q"]);
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "-q", "-m", "brocanth create, edited"]);
        let plan = plan_of(&root);
        let row = about(&plan);
        assert_eq!(row.class, Class::Manual, "{row:?}");
        assert!(row.base.is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_kept_revision_is_written_into_its_own_table() {
        let body = "[project]\nname = \"x\"\nrevision = 3\n\n[modules.db]\nrevision = 3\n\n[modules.config]\nrevision = 3\n";
        let keep: BTreeMap<&str, u32> = [("core", 1), ("config", 0)].into();
        assert_eq!(
            with_revisions(body, &keep),
            "[project]\nname = \"x\"\nrevision = 1\n\n[modules.db]\nrevision = 3\n\n[modules.config]\nrevision = 0\n"
        );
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
    fn the_receipt_takes_the_generators_lines_and_nothing_else_moves() {
        let current = "[package]\n# mine\n#\n# Not here, because nothing asked for it:\n#   a  no a\n#   b  no b\n[dependencies]\nx = 1\n";
        let generated = "[package]\n#\n# Not here, because nothing asked for it:\n#   a  no a\n#   c  no c\n#   b  no b\n[dependencies]\n";
        assert_eq!(
            with_receipt(current, generated),
            "[package]\n# mine\n#\n# Not here, because nothing asked for it:\n#   a  no a\n#   c  no c\n#   b  no b\n[dependencies]\nx = 1\n"
        );
        // No receipt in the generation: it goes, with its `#` line.
        assert_eq!(
            with_receipt(current, "[dependencies]\n"),
            "[package]\n# mine\n[dependencies]\nx = 1\n"
        );
        // None in the project, which had every module: it comes in above
        // `[dependencies]`.
        assert_eq!(
            with_receipt("# mine\n[dependencies]\nx = 1\n", generated),
            "# mine\n#\n# Not here, because nothing asked for it:\n#   a  no a\n#   c  no c\n#   b  no b\n[dependencies]\nx = 1\n"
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
