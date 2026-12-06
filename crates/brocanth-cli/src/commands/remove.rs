//! `brocanth remove` -- take a module out of a project that already exists.
//!
//! The inverse of [`crate::commands::add`], and the same machine. It takes
//! the module off the list in `brocanth.toml`, asks the generator for the
//! project again, and writes the difference. No list of a module's files is
//! read: the generator is asked what the project is with the module and
//! without it, so `add` and `remove` cannot disagree about what a module
//! wrote.
//!
//! # What it may do
//!
//! The rules of `add`, read in the other direction:
//!
//! * **Owned** files are rewritten whole, or deleted when the module was the
//!   reason for them. A digest that does not match stops the command.
//! * **Shared** files lose what the module put in them and nothing else: its
//!   dependencies and features in `Cargo.toml`, its sections in
//!   `config/<env>.toml`. A section the developer has changed stops the
//!   command, because its values are theirs.
//! * **The developer's** files are rewritten or deleted only while they
//!   hold, byte for byte, what the generator wrote. An edited file stops
//!   the command, and the refusal shows the edit.
//!
//! Every other module is generated again too, so a module that adapted to
//! the one leaving writes its code without it.
//!
//! # What it keeps
//!
//! Three things a remove followed by an add must find again:
//!
//! * **The module file, once it is edited.** `src/modules/<key>.rs` holds
//!   the module's choices: its renames, its hooks, its integrations. An
//!   unedited one is deleted. An edited one stays, out of
//!   `src/modules/mod.rs`, so nothing compiles it, and `add` finds it: it
//!   writes a module file only when it is missing. A rename survives a
//!   remove and an add.
//! * **Ejected admin screens.** The copies under
//!   `src/plugins/admin/screens/` and their wiring stay. They are the
//!   developer's work, and nothing compiles them once the admin plugin is
//!   gone. `add admin` installs them again.
//! * **Migrations.** `migrations/` is the history of a database that still
//!   has the tables. Nothing deletes it, and `add` writes around it.
//! * **The tables.** `remove` drops no data. It prints one `DROP TABLE`
//!   statement for the tables the module declares
//!   ([`brocanth_scaffold::Manifest::tables`]), with a help line. In a
//!   project with `model`, it also writes the statement into a new
//!   migration under `migrations/`, commented out: the migration fails
//!   until the developer uncomments it or deletes the file. A dropped
//!   table cannot come back, and a re-add finds the rows again.
//!
//! # When it refuses
//!
//! A module that another module needs, or that is the parent of a module
//! that stays: the help line names the modules to remove with it. And a
//! file it would change or delete that the developer has edited.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Args;
use toml_edit::{DocumentMut, Item, Value};

use crate::commands::add::{self, read_error, toml_error, write_error};
use crate::commands::create::{self, Answers};
use crate::commands::Outcome;
use crate::owned::{self, Kind};
use crate::ui::{Cell, Diagnostic, Table, Ui, ACCENT, DIM, STRONG};

#[derive(Args)]
pub struct RemoveArgs {
    /// Modules to remove; repeat the argument or separate with commas
    #[arg(
        value_name = "MODULE",
        required = true,
        value_delimiter = ',',
        value_parser = create::offered()
    )]
    pub modules: Vec<String>,
    /// Rewrite or delete a generated file that was edited, discarding the edit
    #[arg(long)]
    pub force: bool,
}

pub fn run(ui: &Ui, dir: Option<&Path>, args: RemoveArgs) -> Outcome {
    let start = match dir {
        Some(dir) => dir.to_path_buf(),
        None => std::env::current_dir().map_err(|e| {
            vec![Diagnostic::error(
                "cwd",
                format!("cannot read the current directory: {e}"),
            )]
        })?,
    };
    let root = super::delegate::project_root(&start)?;

    let marker = root.join("brocanth.toml");
    let recorded = std::fs::read_to_string(&marker).map_err(|e| read_error(&marker, &e))?;
    if owned::unedited(&recorded) == Some(false) && !args.force {
        return Err(vec![Diagnostic::error(
            "edited",
            "brocanth.toml has been edited since brocanth wrote it",
        )
        .at("brocanth.toml")
        .note("it records what this project is made of, and `remove` reads it before it writes")
        .help("undo the edit, or pass --force to let `remove` rewrite it")]);
    }
    let project = add::read_record(&recorded)?;
    let old_lock = crate::lock::Lock::read(&root)?;

    let (wanted, wanted_named) = crate::resolve::split_words(&args.modules)?;
    let removing: Vec<&'static str> = wanted
        .iter()
        .copied()
        .filter(|key| project.enabled.contains(key))
        .collect();
    let removing_named: Vec<crate::resolve::NamedBinding> = wanted_named
        .iter()
        .filter(|n| project.named.contains(n))
        .cloned()
        .collect();
    if removing.is_empty() && removing_named.is_empty() {
        let mut said: Vec<String> = wanted.iter().map(|key| key.to_string()).collect();
        said.extend(wanted_named.iter().map(|n| n.word()));
        ui.done(format!("{} is not in this project", said.join(", ")));
        return Ok(ExitCode::SUCCESS);
    }
    let after_named: Vec<crate::resolve::NamedBinding> = project
        .named
        .iter()
        .filter(|n| !removing_named.contains(n))
        .cloned()
        .collect();
    let mut said: Vec<String> = removing.iter().map(|key| key.to_string()).collect();
    said.extend(removing_named.iter().map(|n| n.word()));
    let after_picks: Vec<&'static str> = create::all()
        .into_iter()
        .filter(|key| project.enabled.contains(key) && !removing.contains(key))
        .collect();
    still_needed(&after_picks, &removing)?;
    // A backend-choice Kind left with no provider gets its default back:
    // `added storage-fs: storage requires ObjectStore`.
    let (after_picks, added) =
        crate::resolve::resolve_named(&after_picks, &after_named, create::Door::Add)?;
    create::selection(&after_picks, create::Door::Add)?;
    create::named_selection(&after_picks, &after_named, create::Door::Add)?;

    let manifest_path = root.join("Cargo.toml");
    let manifest_text =
        std::fs::read_to_string(&manifest_path).map_err(|e| read_error(&manifest_path, &e))?;
    let manifest: DocumentMut = manifest_text.parse().map_err(|e| {
        vec![Diagnostic::error("Cargo.toml", format!("{e}"))
            .at("Cargo.toml")
            .help("fix the TOML at the line above, then run `brocanth remove` again")]
    })?;
    let local = add::local_checkout(&manifest);
    let answers = |picks: Vec<&'static str>, named: &[crate::resolve::NamedBinding]| Answers {
        name: project.name.clone(),
        title: project.title.clone(),
        picks,
        named: named.to_vec(),
        local: local.clone(),
        git: false,
    };
    let before_answers = answers(project.enabled.clone(), &project.named);
    let after_answers = answers(after_picks.clone(), &after_named);
    // The modules that leave the project: a provider a named binding still
    // uses stays, and its tables with it.
    let after_enabled = after_answers.enabled();
    let gone: Vec<&'static str> = before_answers
        .enabled()
        .into_iter()
        .filter(|key| !after_enabled.contains(key))
        .collect();
    let before: BTreeMap<String, String> = create::scaffold(&before_answers)?.into_iter().collect();
    let after: BTreeMap<String, String> = create::scaffold(&after_answers)?.into_iter().collect();

    ui.heading("remove", said.join(", "));
    for line in &added {
        ui.note(format!("  {}", line.line()));
    }

    // A project from before `src/modules/`: its `src/flags.rs` moves into
    // the module files, those of the leaving modules included, which stay.
    let before_shapes = create::module_shapes(&before_answers)?;
    let after_shapes = create::module_shapes(&after_answers)?;
    let moved = add::legacy_flags(&root, &before_shapes)?;

    // Nothing is written until every file has been accounted for, as in
    // `add`: half a remove is a project nobody can reason about.
    let mut writes: Vec<(PathBuf, String, &'static str)> = Vec::new();
    let mut deletes: Vec<PathBuf> = Vec::new();
    let mut refusals: Vec<Diagnostic> = Vec::new();
    let mut kept: Vec<(String, String)> = Vec::new();
    let mut shared: Vec<(String, String, String, String)> = Vec::new();
    let mut by_hand: Vec<(String, String)> = Vec::new();

    let paths: BTreeSet<&String> = before.keys().chain(after.keys()).collect();
    for path in paths {
        // Written last, from what this remove does to the other files.
        if path == crate::lock::PATH {
            continue;
        }
        let full = root.join(path);
        let on_disk = std::fs::read_to_string(&full).ok();
        let was = before.get(path);
        let now = after.get(path);

        let legacy = crate::choices::is_module_file(path)
            .then(|| moved.as_ref().and_then(|m| m.files.get(path)))
            .flatten();
        // A file the generator no longer writes. `add` applies the same
        // rule to a provider it replaces. A legacy flags file still moves
        // its values into the leaving module's file, below.
        if now.is_none() && legacy.is_none() {
            if let Some(current) = &on_disk {
                let locked = crate::lock::unedited(old_lock.as_ref(), path, current, None);
                match leaving(
                    path,
                    was.map(String::as_str),
                    current,
                    locked,
                    args.force,
                    &removing,
                ) {
                    Leaving::Delete => deletes.push(full),
                    Leaving::Keep(why) => kept.push((path.clone(), why)),
                    Leaving::Refuse(d) => refusals.extend(d),
                }
            }
            continue;
        }

        match owned::kind(path) {
            // The project's choices. A staying module's file is never
            // rewritten. A leaving module's file goes while it is what the
            // generator wrote, and stays once it holds a choice.
            Kind::Theirs if crate::choices::is_module_file(path) => {
                match (now, on_disk.as_deref()) {
                    (Some(text), None) => {
                        writes.push((full, legacy.unwrap_or(text).clone(), "written"));
                    }
                    (Some(_), Some(current)) => {
                        refusals.extend(stranded_keys(
                            path,
                            current,
                            &before_shapes,
                            &after_shapes,
                        ));
                        if legacy.is_some() {
                            refusals.push(add::legacy_in_the_way(path));
                        }
                    }
                    // The module leaves, and its values move out of the
                    // legacy flags file into its module file, which stays.
                    (None, None) => {
                        if let Some(text) = legacy {
                            writes.push((full, text.clone(), "written"));
                            kept.push((path.clone(), returns(path, &removing)));
                        }
                    }
                    (None, Some(_)) => kept.push((path.clone(), returns(path, &removing))),
                }
            }
            Kind::Owned => {
                if let Some(text) = now {
                    let text = owned::keep_yours(path, on_disk.as_deref().unwrap_or(""), text);
                    if let Some(current) = &on_disk {
                        match owned::unedited(current) {
                            Some(true) => {}
                            _ if args.force => {}
                            Some(false) => refusals.push(add::edited(
                                path,
                                current,
                                was.map_or(text.as_str(), String::as_str),
                            )),
                            None => refusals.push(add::unstamped(path)),
                        }
                    }
                    if on_disk.as_deref() != Some(text.as_str()) {
                        let what = if on_disk.is_some() {
                            "rewritten"
                        } else {
                            "written"
                        };
                        writes.push((full, text, what));
                    }
                }
            }
            Kind::Shared => match (now, on_disk) {
                (Some(text), Some(current)) => shared.push((
                    path.clone(),
                    current,
                    was.cloned().unwrap_or_default(),
                    text.clone(),
                )),
                // New with this remove: nothing of the developer's in it.
                (Some(text), None) if was.is_none() => {
                    writes.push((full, text.clone(), "written"));
                }
                // Gone, and the developer deleted it.
                _ => {}
            },
            Kind::Theirs => match (now, was, on_disk.as_deref()) {
                (Some(text), None, None) => writes.push((full, text.clone(), "written")),
                // The developer deleted it; a remove does not bring it back.
                (_, _, None) => {}
                (Some(text), _, Some(current)) if current == text => {}
                (Some(text), Some(was), Some(_)) if was == text => {}
                // The text brocanth.lock records, or what this brocanth
                // writes for the modules recorded before this remove.
                (Some(text), Some(was), Some(current))
                    if crate::lock::unedited(old_lock.as_ref(), path, current, Some(was)) =>
                {
                    writes.push((full, text.clone(), "rewritten"));
                }
                (Some(text), Some(was), Some(current)) if add::applied(current, was, text) => {}
                // The superuser file when the standalone backoffice goes,
                // edited: its lines still build and read nothing, so they
                // are printed and the remove goes on (docs/backoffice.md
                // §8.9, S19).
                (Some(text), Some(_), Some(current))
                    if path == add::SUPERUSER_FILE
                        && removing.contains(&"backoffice-standalone") =>
                {
                    by_hand.push((path.clone(), owned::diff(current, text)));
                }
                (Some(text), was, Some(_)) => {
                    refusals.push(would_change(path, was.map_or("", String::as_str), text))
                }
                (None, _, Some(_)) => {}
            },
        }
    }

    for (path, current, was, now) in &shared {
        let merged = if path == "Cargo.toml" {
            strip_manifest(path, current, was, now)
        } else {
            // A default provider that comes back brings its keys back:
            // `root` returns to `[storage]` with `storage-fs`.
            strip_config(path, current, was, now)
                .and_then(|stripped| add::merge_config(path, &stripped, now))
        };
        match merged {
            Ok(merged) if merged != *current => {
                writes.push((root.join(path), merged, "taken out of"));
            }
            Ok(_) => {}
            Err(d) => refusals.extend(d),
        }
    }

    match crate::lock::after_command(
        &root,
        old_lock.as_ref(),
        after.get(crate::lock::PATH).map_or("", String::as_str),
        &writes,
        &deletes,
        args.force,
    ) {
        Ok(Some(lock)) => writes.push(lock),
        Ok(None) => {}
        Err(d) => refusals.extend(d),
    }

    if !refusals.is_empty() {
        refusals.push(
            Diagnostic::warning("nothing written", "the project is exactly as it was")
                .note("`remove` regenerates the project and changes only what it owns"),
        );
        return Err(refusals);
    }

    let legacy = moved
        .is_some()
        .then(|| root.join(crate::choices::LEGACY_FLAGS));
    apply(&root, &writes, legacy.as_deref(), &deletes)?;
    let mut table = Table::new();
    for (full, _, what) in &writes {
        table.row(vec![
            Cell::styled(shown(&root, full), ACCENT),
            Cell::styled((*what).to_string(), DIM).right(),
        ]);
    }
    if legacy.is_some() {
        table.row(vec![
            Cell::styled(crate::choices::LEGACY_FLAGS.to_string(), ACCENT),
            Cell::styled("moved to src/modules/".to_string(), DIM).right(),
        ]);
    }
    for full in &deletes {
        prune(&root, full);
        table.row(vec![
            Cell::styled(shown(&root, full), ACCENT),
            Cell::styled("deleted", DIM).right(),
        ]);
    }
    // And a directory the module filled and the developer already emptied.
    for path in before.keys().filter(|path| !after.contains_key(*path)) {
        prune(&root, &root.join(path));
    }
    ui.table_note(&table);

    if removing.contains(&"admin") && root.join(super::admin::SCREENS).is_dir() {
        kept.push((
            super::admin::SCREENS.to_string(),
            "your ejected screens; `brocanth add admin` installs them again".to_string(),
        ));
    }
    for (path, why) in &kept {
        ui.note(format!(
            "  {}",
            crate::ui::paint(DIM, format!("kept {path}: {why}"))
        ));
    }
    for (path, patch) in &by_hand {
        ui.gap();
        ui.warn(format!("{path} is yours, and these lines can go"));
        ui.note(format!(
            "  {}",
            crate::ui::paint(
                DIM,
                "help: take these lines out of `staff` and the plugin; kept, they build and read nothing"
            )
        ));
        ui.gap();
        for line in patch.lines() {
            let style = if line.starts_with('+') { ACCENT } else { DIM };
            ui.note(format!("    {}", crate::ui::paint(style, line)));
        }
    }
    let drops = drop_statements(&gone);
    if !drops.is_empty() {
        let migration =
            if after_picks.contains(&"model") && root.join("migrations/mod.rs").is_file() {
                let (path, text) = drop_migration(&brocanth_db::stamp::now(), &gone, &drops);
                let full = root.join(&path);
                std::fs::write(&full, text).map_err(|e| write_error(&full, &e))?;
                Some(path)
            } else {
                None
            };
        ui.gap();
        ui.warn("the tables stay: `remove` drops no data");
        for (_, sql) in &drops {
            ui.note(format!("    {}", crate::ui::paint(ACCENT, sql)));
        }
        let help = match &migration {
            Some(path) => format!(
                "help: to drop them, uncomment the statement in {path}, then run \
                 `migrate sync` and `migrate up`; to keep them, delete {path}"
            ),
            None => "help: to drop them, back up the rows you need, then run the statement \
                     in `brocanth dbshell`"
                .to_string(),
        };
        ui.note(format!("  {}", crate::ui::paint(DIM, help)));
    }

    ui.gap();
    let mut contents = Table::new().indent(4);
    for key in &after_picks {
        contents.row(vec![
            Cell::styled(*key, DIM),
            Cell::styled(create::about(key).gist, DIM),
        ]);
    }
    ui.table_note(&contents);
    crate::questions::warn_wanted(ui, &after_picks);

    ui.gap();
    ui.done(format!(
        "{} {}",
        crate::ui::paint(crate::ui::PLAIN, "removed"),
        crate::ui::paint(ACCENT, said.join(", "))
    ));
    ui.gap();
    let mut next = Table::new().indent(4);
    next.row(vec![
        Cell::styled("cargo build", STRONG),
        Cell::styled("the project builds without it", DIM),
    ]);
    ui.table_note(&next);
    Ok(ExitCode::SUCCESS)
}

/// One `DROP TABLE` statement per leaving module that declares tables. One
/// statement for all of a module's tables, so Postgres drops them together
/// whatever the foreign keys between them.
fn drop_statements(removing: &[&'static str]) -> Vec<(&'static str, String)> {
    removing
        .iter()
        .filter_map(|key| {
            let tables = create::about(key).tables;
            (!tables.is_empty()).then(|| {
                let names: Vec<String> = tables.iter().map(|t| format!("\"{t}\"")).collect();
                (*key, format!("DROP TABLE IF EXISTS {};", names.join(", ")))
            })
        })
        .collect()
}

/// The migration that drops the leaving modules' tables, with every
/// statement commented out: `(path, text)`. Its `up` fails while no
/// statement is left, so `migrate up` cannot record it as done by mistake.
fn drop_migration(
    stamp: &str,
    removing: &[&'static str],
    drops: &[(&'static str, String)],
) -> (String, String) {
    let keys: Vec<String> = removing.iter().map(|k| k.replace('-', "_")).collect();
    let name = format!("m{stamp}_drop_{}_tables", keys.join("_"));
    let statements: String = drops
        .iter()
        .map(|(key, sql)| format!("-- The tables of `{key}`.\n-- {sql}\n"))
        .collect();
    let text = format!(
        r##"//! Drops the tables of {modules}, which `brocanth remove` took out.
//!
//! Written by `brocanth remove`. It drops nothing yet: every statement is
//! commented out, and `up` fails while none is left. A dropped table does
//! not come back, so this is the developer's decision.
//!
//! To drop the tables: back up the rows you need, uncomment the statements
//! below, then run `migrate sync` and `migrate up`. To keep them: delete
//! this file.

use brocanth_model::sea_orm_migration::prelude::*;

pub struct Migration;

impl MigrationName for Migration {{
    fn name(&self) -> &str {{
        "{name}"
    }}
}}

#[async_trait::async_trait]
impl MigrationTrait for Migration {{
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {{
        let commented = UP
            .lines()
            .all(|line| line.trim().is_empty() || line.trim_start().starts_with("--"));
        if commented {{
            return Err(DbErr::Custom(
                "{name} drops nothing: its statements are commented out\n\
                 help: uncomment them to drop the tables, or delete the file to keep them"
                    .into(),
            ));
        }}
        manager.get_connection().execute_unprepared(UP).await?;
        Ok(())
    }}

    async fn down(&self, _manager: &SchemaManager) -> Result<(), DbErr> {{
        Err(DbErr::Custom(
            "{name} cannot be undone: the dropped rows are gone\n\
             help: restore them from the backup you made before `migrate up`"
                .into(),
        ))
    }}
}}

const UP: &str = r#"
{statements}"#;
"##,
        modules = removing
            .iter()
            .map(|k| format!("`{k}`"))
            .collect::<Vec<_>>()
            .join(", "),
    );
    (format!("migrations/{name}.rs"), text)
}

/// What becomes of a file the generator wrote before a command and does
/// not write after it.
pub(crate) enum Leaving {
    /// It holds what the generator wrote: delete it.
    Delete,
    /// It stays, for this reason.
    Keep(String),
    /// It holds an edit of the developer's: nothing is written.
    Refuse(Vec<Diagnostic>),
}

/// The rule for a file that leaves with a module: `remove` applies it to
/// the modules it takes out, `add` to a provider it replaces. Delete only
/// what the generator wrote: `was`, or the text brocanth.lock records
/// (`locked`), whichever brocanth wrote it. Keep the migrations, and a
/// module file that holds choices. Refuse to delete an edit. `modules`
/// holds the modules that leave, for the line that says how a kept module
/// file comes back.
pub(crate) fn leaving(
    path: &str,
    was: Option<&str>,
    current: &str,
    locked: bool,
    force: bool,
    modules: &[&'static str],
) -> Leaving {
    if path.starts_with("migrations/") {
        return Leaving::Keep("the history of a database that still has the tables".to_string());
    }
    let was = was.unwrap_or_default();
    match owned::kind(path) {
        // The project's choices: it goes while it is what the generator
        // wrote, and stays once it holds a choice.
        Kind::Theirs if crate::choices::is_module_file(path) => {
            if current == was || locked {
                Leaving::Delete
            } else {
                Leaving::Keep(returns(path, modules))
            }
        }
        Kind::Owned => {
            let mut refusals = Vec::new();
            match owned::unedited(current) {
                Some(true) => {}
                _ if force => {}
                Some(false) => refusals.push(add::edited(path, current, was)),
                None => refusals.push(add::unstamped(path)),
            }
            if !owned::yours(current).trim().is_empty() {
                refusals.push(commands_of_yours(path, owned::yours(current)));
            }
            if refusals.is_empty() {
                Leaving::Delete
            } else {
                Leaving::Refuse(refusals)
            }
        }
        // A config file the module brought, and nothing else wants.
        Kind::Shared if same_document(current, was) => Leaving::Delete,
        Kind::Theirs if current == was || locked => Leaving::Delete,
        Kind::Theirs if path == super::admin::PLUGIN && current == super::admin::wired(was) => {
            Leaving::Delete
        }
        Kind::Shared | Kind::Theirs => Leaving::Refuse(vec![yours_goes(path, was, current)]),
    }
}

pub(crate) fn shown(root: &Path, full: &Path) -> String {
    full.strip_prefix(root)
        .unwrap_or(full)
        .display()
        .to_string()
}

/// The suffix of a file `apply` stages beside the one it replaces.
const STAGED: &str = ".brocanth-new";

/// Writes, removes `legacy`, and deletes, as close to all-or-nothing as a
/// file system allows.
///
/// Every new text is written to a staged file beside its target first. A
/// failure there (a full disk, a read-only directory) removes the staged
/// files and changes nothing. Then each staged file is renamed over its
/// target and the deletes run; a failure in this second half is rare, and
/// its error names every path already changed.
fn apply(
    root: &Path,
    writes: &[(PathBuf, String, &'static str)],
    legacy: Option<&Path>,
    deletes: &[PathBuf],
) -> Result<(), Vec<Diagnostic>> {
    let staged = |full: &Path| {
        let mut name = full.as_os_str().to_owned();
        name.push(STAGED);
        PathBuf::from(name)
    };
    let mut written: Vec<PathBuf> = Vec::new();
    for (full, text, _) in writes {
        let tmp = staged(full);
        let made = match full.parent() {
            Some(parent) => std::fs::create_dir_all(parent).map_err(|e| (parent.to_path_buf(), e)),
            None => Ok(()),
        };
        let result = made.and_then(|()| std::fs::write(&tmp, text).map_err(|e| (tmp.clone(), e)));
        if let Err((path, e)) = result {
            for tmp in &written {
                let _ = std::fs::remove_file(tmp);
            }
            let mut out = write_error(&path, &e);
            out.push(
                Diagnostic::warning("nothing written", "the project is exactly as it was")
                    .help("fix the cause above, then run `brocanth remove` again"),
            );
            return Err(out);
        }
        written.push(tmp);
    }

    let mut changed: Vec<String> = Vec::new();
    let failed = |path: &Path, e: &std::io::Error, changed: &[String]| {
        let mut out = write_error(path, e);
        let what = if changed.is_empty() {
            "none".to_string()
        } else {
            changed.join(", ")
        };
        out.push(
            Diagnostic::warning(
                "partly written",
                format!("these paths already changed: {what}"),
            )
            .help(
                "finish by hand, or restore them with `git checkout -- <path>` and run \
                 `brocanth remove` again",
            ),
        );
        out
    };
    for (full, _, _) in writes {
        if let Err(e) = std::fs::rename(staged(full), full) {
            for tmp in written.iter().filter(|tmp| tmp.exists()) {
                let _ = std::fs::remove_file(tmp);
            }
            return Err(failed(full, &e, &changed));
        }
        changed.push(shown(root, full));
    }
    for full in legacy
        .into_iter()
        .chain(deletes.iter().map(PathBuf::as_path))
    {
        std::fs::remove_file(full).map_err(|e| failed(full, &e, &changed))?;
        changed.push(shown(root, full));
    }
    Ok(())
}

/// Delete the directories above `file` that are now empty, up to `root`.
pub(crate) fn prune(root: &Path, file: &Path) {
    let mut dir = file.parent();
    while let Some(d) = dir {
        if d == root || !d.starts_with(root) {
            break;
        }
        // `remove_dir` deletes only an empty directory, which is the test.
        if std::fs::remove_dir(d).is_err() {
            break;
        }
        dir = d.parent();
    }
}

// -- what stays must still stand --------------------------------------------

/// Refuse to take out a module that a module staying is part of or needs,
/// or the only provider of a Kind a staying module requires.
///
/// One diagnostic for each module leaving, naming every module that holds
/// it, so the help line is one command that works.
fn still_needed(stay: &[&'static str], removing: &[&'static str]) -> Result<(), Vec<Diagnostic>> {
    let mut bad = Vec::new();
    for gone in removing {
        let children: Vec<&str> = stay
            .iter()
            .copied()
            .filter(|key| create::about(key).parent == Some(*gone))
            .collect();
        if !children.is_empty() {
            bad.push(
                Diagnostic::error(
                    *gone,
                    format!("`{gone}` is the parent of {}", ticked(&children)),
                )
                .note("a child is part of its parent and cannot stay without it")
                .help(format!("brocanth remove {} {gone}", children.join(" "))),
            );
        }
        // The provider of a Kind is not re-added here, except a Kind's
        // default: `remove` takes out what it was told to, or refuses and
        // says who still requires it. `orphaned_by` passes over a Kind
        // whose default stays available, and the caller adds it back.
        let orphans = crate::resolve::orphaned_by(gone, stay);
        if !orphans.is_empty() {
            let names: Vec<&str> = orphans.iter().map(|(key, _, _)| *key).collect();
            let kind = orphans[0].1;
            let mut d = Diagnostic::error(
                *gone,
                format!(
                    "`{gone}` provides {kind} ({}), which {} require{}",
                    kind.gist,
                    ticked(&names),
                    if names.len() == 1 { "s" } else { "" }
                ),
            );
            for (key, kind, why) in &orphans {
                d = d.note(format!("{key} requires {kind}: {why}"));
            }
            bad.push(d.help(format!(
                "brocanth remove {} {gone}, or keep `{gone}`",
                names.join(" ")
            )));
        }
        let needers: Vec<(&str, &str)> = stay
            .iter()
            .filter_map(|key| {
                create::about(key)
                    .needs
                    .iter()
                    .find(|(need, _)| need == gone)
                    .map(|(_, why)| (*key, *why))
            })
            .collect();
        if !needers.is_empty() {
            let names: Vec<&str> = needers.iter().map(|(key, _)| *key).collect();
            let mut d = Diagnostic::error(
                *gone,
                format!("{} cannot work without `{gone}`", ticked(&names)),
            );
            for (key, why) in &needers {
                d = d.note(format!("{key}: {why}"));
            }
            bad.push(d.help(format!(
                "brocanth remove {} {gone}, or keep `{gone}`",
                names.join(" ")
            )));
        }
    }
    if bad.is_empty() {
        Ok(())
    } else {
        Err(bad)
    }
}

fn ticked(keys: &[&str]) -> String {
    keys.iter()
        .map(|key| format!("`{key}`"))
        .collect::<Vec<_>>()
        .join(", ")
}

// -- the module files ---------------------------------------------------------

/// What `remove` says about a module file it keeps.
fn returns(path: &str, removing: &[&'static str]) -> String {
    let key = removing
        .iter()
        .find(|key| crate::choices::path_of(key) == path)
        .copied()
        .unwrap_or("<module>");
    format!("your choices return with `brocanth add {key}`")
}

/// A staying module's file that names a `Key` the removal takes away: a
/// setting another module declared only beside the leaving one. The file
/// would not compile, and `remove` never edits it.
fn stranded_keys(
    path: &str,
    current: &str,
    before: &[crate::choices::Shape],
    after: &[crate::choices::Shape],
) -> Vec<Diagnostic> {
    let variants = |shapes: &[crate::choices::Shape]| -> Vec<String> {
        shapes
            .iter()
            .find(|shape| crate::choices::path_of(&shape.key) == path)
            .map(|shape| shape.keys.iter().map(|(v, _)| v.clone()).collect())
            .unwrap_or_default()
    };
    let (was, now) = (variants(before), variants(after));
    crate::choices::keys_named(current)
        .into_iter()
        .filter(|key| was.contains(key) && !now.contains(key))
        .map(|key| {
            let line = current
                .lines()
                .find(|line| line.contains(&format!("Key::{key}")))
                .unwrap_or_default()
                .trim();
            Diagnostic::error(
                "flags",
                format!("{path} names `Key::{key}`, which leaves with this module"),
            )
            .at(path)
            .note(format!("the line: {line}"))
            .help(format!(
                "delete that line from {path}, and run the command again"
            ))
        })
        .collect()
}

// -- the two files both sides write in --------------------------------------

/// The project's `Cargo.toml` without what the leaving modules put in it.
///
/// The inverse of [`add::merge_manifest`](crate::commands::add): a
/// dependency the generator wrote before and does not write now goes, a
/// feature it asked for and no longer asks for goes, and every other byte
/// stays. The receipt above `[dependencies]` gets the line of each module
/// that left.
pub(crate) fn strip_manifest(
    path: &str,
    current: &str,
    was: &str,
    now: &str,
) -> Result<String, Vec<Diagnostic>> {
    let mut doc: DocumentMut = current.parse().map_err(|e| toml_error(path, &e))?;
    let was: DocumentMut = was.parse().map_err(|e| toml_error(path, &e))?;
    let now: DocumentMut = now.parse().map_err(|e| toml_error(path, &e))?;

    let empty = toml_edit::Table::new();
    let was_deps = was
        .get("dependencies")
        .and_then(Item::as_table)
        .unwrap_or(&empty);
    let now_deps = now
        .get("dependencies")
        .and_then(Item::as_table)
        .unwrap_or(&empty);
    if let Some(have) = doc.get_mut("dependencies").and_then(Item::as_table_mut) {
        for (key, item) in was_deps.iter() {
            match now_deps.get(key) {
                None => {
                    have.remove(key);
                }
                Some(stays) => {
                    if let Some(old) = have.get_mut(key) {
                        drop_features(old, item, stays);
                    }
                }
            }
        }
        let prefix = |t: &toml_edit::Table| {
            t.decor()
                .prefix()
                .and_then(|p| p.as_str())
                .unwrap_or("")
                .to_string()
        };
        let current = prefix(have);
        let fresh = prefix(now_deps);
        let restored = if current == prefix(was_deps) {
            fresh
        } else {
            restore_receipt(&current, &fresh)
        };
        have.decor_mut().set_prefix(restored);
    }

    // What a module's `build.rs` and its tests used. A table the
    // generator no longer writes a line in goes with its last line.
    for table in ["build-dependencies", "dev-dependencies"] {
        let was_deps = was.get(table).and_then(Item::as_table).unwrap_or(&empty);
        let now_deps = now.get(table).and_then(Item::as_table).unwrap_or(&empty);
        let Some(have) = doc.get_mut(table).and_then(Item::as_table_mut) else {
            continue;
        };
        for (key, item) in was_deps.iter() {
            match now_deps.get(key) {
                None => {
                    have.remove(key);
                }
                Some(stays) => {
                    if let Some(old) = have.get_mut(key) {
                        drop_features(old, item, stays);
                    }
                }
            }
        }
        if have.is_empty() {
            doc.remove(table);
        }
    }

    let had_run = was.get("package").and_then(|p| p.get("default-run"));
    let has_run = now.get("package").and_then(|p| p.get("default-run"));
    if had_run.is_some() && has_run.is_none() {
        if let Some(package) = doc.get_mut("package").and_then(Item::as_table_mut) {
            package.remove("default-run");
        }
    }

    let bins = |doc: &DocumentMut| -> Vec<String> {
        doc.get("bin")
            .and_then(Item::as_array_of_tables)
            .map(|all| {
                all.iter()
                    .filter_map(|t| t.get("name").and_then(|n| n.as_str()).map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    };
    let stay = bins(&now);
    let gone: Vec<String> = bins(&was)
        .into_iter()
        .filter(|name| !stay.contains(name))
        .collect();
    if !gone.is_empty() {
        if let Some(all) = doc.get_mut("bin").and_then(Item::as_array_of_tables_mut) {
            all.retain(|t| {
                !t.get("name")
                    .and_then(|n| n.as_str())
                    .is_some_and(|n| gone.iter().any(|g| g == n))
            });
            if all.is_empty() {
                doc.remove("bin");
            }
        }
    }
    Ok(doc.to_string())
}

/// Take out of `old` every feature `was` asked for and `now` does not.
fn drop_features(old: &mut Item, was: &Item, now: &Item) {
    let features = |item: &Item| -> Vec<String> {
        item.as_table_like()
            .and_then(|t| t.get("features"))
            .and_then(Item::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|f| f.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    };
    let keep = features(now);
    let gone: Vec<String> = features(was)
        .into_iter()
        .filter(|f| !keep.contains(f))
        .collect();
    if gone.is_empty() {
        return;
    }
    let Some(old) = old.as_table_like_mut() else {
        return;
    };
    let Some(have) = old.get_mut("features").and_then(Item::as_array_mut) else {
        return;
    };
    have.retain(|f| !f.as_str().is_some_and(|f| gone.iter().any(|g| g == f)));
    if have.is_empty() && keep.is_empty() {
        old.remove("features");
    }
}

/// The receipt in `current`, its block under `# Not here` replaced with the
/// block in `fresh`, and every other line left where it was.
fn restore_receipt(current: &str, fresh: &str) -> String {
    let block: Vec<&str> = fresh
        .lines()
        .skip_while(|line| !line.starts_with("# Not here"))
        .skip(1)
        .take_while(|line| line.starts_with("#   "))
        .collect();
    let mut out = String::with_capacity(current.len());
    let mut in_block = false;
    let mut placed = false;
    for line in current.split_inclusive('\n') {
        let bare = line.trim_end_matches(['\n', '\r']);
        if bare.starts_with("# Not here") {
            in_block = true;
            placed = true;
            out.push_str(line);
            for l in &block {
                out.push_str(l);
                out.push('\n');
            }
            continue;
        }
        if in_block && bare.starts_with("#   ") {
            continue;
        }
        in_block = false;
        out.push_str(line);
    }
    if !placed && !block.is_empty() {
        if let Some(header) = fresh.lines().find(|l| l.starts_with("# Not here")) {
            out.push_str(header);
            out.push('\n');
            for l in &block {
                out.push_str(l);
                out.push('\n');
            }
        }
    }
    out
}

/// The project's `config/<env>.toml` without the sections of the leaving
/// modules.
///
/// A section goes only while it holds the values the generator wrote. A
/// changed value is the developer's -- a database URL, a pool size -- and
/// `remove` does not decide to lose it.
pub(crate) fn strip_config(
    path: &str,
    current: &str,
    was: &str,
    now: &str,
) -> Result<String, Vec<Diagnostic>> {
    let mut doc: DocumentMut = current.parse().map_err(|e| toml_error(path, &e))?;
    let was: DocumentMut = was.parse().map_err(|e| toml_error(path, &e))?;
    let now: DocumentMut = now.parse().map_err(|e| toml_error(path, &e))?;
    let mut bad = Vec::new();
    strip(
        doc.as_table_mut(),
        was.as_table(),
        now.as_table(),
        "",
        path,
        &mut bad,
    );
    if bad.is_empty() {
        Ok(doc.to_string())
    } else {
        Err(bad)
    }
}

/// Take out of `have` every key `was` holds and `now` does not, while it
/// holds what the generator wrote. A table both hold is walked the same
/// way: a child module's keys sit in its parent's section.
fn strip(
    have: &mut dyn toml_edit::TableLike,
    was: &dyn toml_edit::TableLike,
    now: &dyn toml_edit::TableLike,
    at: &str,
    path: &str,
    bad: &mut Vec<Diagnostic>,
) {
    for (key, item) in was.iter() {
        let name = if at.is_empty() {
            key.to_string()
        } else {
            format!("{at}.{key}")
        };
        if let Some(stays) = now.get(key) {
            if let (Some(was), Some(stays), Some(have)) = (
                item.as_table_like(),
                stays.as_table_like(),
                have.get_mut(key).and_then(Item::as_table_like_mut),
            ) {
                strip(have, was, stays, &name, path, bad);
            }
            // A key both write, under the comment the generator wrote
            // before: it takes the comment the generator writes now (an
            // S3 `bucket` that stays as a GCS one). An edited comment and
            // every value stay.
            let prefix = |decor: &toml_edit::Decor| {
                decor.prefix().and_then(|p| p.as_str().map(str::to_string))
            };
            if let (Item::Value(_), Some(old), Some(new)) = (
                item,
                was.key(key).map(|k| prefix(k.leaf_decor())),
                now.key(key).map(|k| prefix(k.leaf_decor())),
            ) {
                if let Some(mut mine) = have.key_mut(key) {
                    if old != new && prefix(mine.leaf_decor()) == old {
                        if let Some(new) = new {
                            mine.leaf_decor_mut().set_prefix(new);
                        }
                    }
                }
            }
            continue;
        }
        let Some(current) = have.get(key) else {
            continue;
        };
        if canonical(current) == canonical(item) {
            have.remove(key);
            continue;
        }
        let shown = match current {
            Item::Value(v) => format!("{key} = {}", v.to_string().trim()),
            other => {
                let mut one = DocumentMut::new();
                one.insert(key, other.clone());
                one.to_string().trim().to_string()
            }
        };
        bad.push(
            Diagnostic::error("yours", format!("`{name}` in {path} holds a value of yours"))
                .at(path.to_string())
                .note(
                    "it leaves with the module, and brocanth does not delete a value you set",
                )
                .note(shown)
                .help(format!(
                    "copy what you want to keep, delete `{name}` from {path}, and run the command again"
                )),
        );
    }
}

/// Whether two TOML documents hold the same keys and values, whatever their
/// comments, order and spacing.
fn same_document(a: &str, b: &str) -> bool {
    match (a.parse::<DocumentMut>(), b.parse::<DocumentMut>()) {
        (Ok(a), Ok(b)) => canonical(a.as_item()) == canonical(b.as_item()),
        _ => a == b,
    }
}

/// An item as text with no comments and no spacing, keys sorted.
fn canonical(item: &Item) -> String {
    match item {
        Item::None => String::new(),
        Item::Value(v) => canonical_value(v),
        Item::Table(t) => {
            let mut pairs: Vec<String> = t
                .iter()
                .map(|(k, v)| format!("{k}={}", canonical(v)))
                .collect();
            pairs.sort();
            format!("{{{}}}", pairs.join(","))
        }
        Item::ArrayOfTables(all) => {
            let tables: Vec<String> = all
                .iter()
                .map(|t| canonical(&Item::Table(t.clone())))
                .collect();
            format!("[{}]", tables.join(","))
        }
    }
}

fn canonical_value(value: &Value) -> String {
    match value {
        Value::Array(a) => format!(
            "[{}]",
            a.iter().map(canonical_value).collect::<Vec<_>>().join(",")
        ),
        Value::InlineTable(t) => {
            let mut pairs: Vec<String> = t
                .iter()
                .map(|(k, v)| format!("{k}={}", canonical_value(v)))
                .collect();
            pairs.sort();
            format!("{{{}}}", pairs.join(","))
        }
        other => {
            let mut v = other.clone();
            v.decor_mut().clear();
            v.to_string()
        }
    }
}

// -- the refusals -----------------------------------------------------------

/// A file of the developer's that would have to change, and was edited.
fn would_change(path: &str, was: &str, now: &str) -> Diagnostic {
    Diagnostic::error(
        "yours",
        format!("{path} would have to change, and it is yours"),
    )
    .at(path)
    .note("you have edited it, and `brocanth remove` never rewrites an edit of yours")
    .note(owned::diff(was, now))
    .help("make this change by hand, keeping your own lines, and run the command again")
}

/// A file that leaves with the module, and holds an edit of the developer's.
fn yours_goes(path: &str, was: &str, current: &str) -> Diagnostic {
    Diagnostic::error(
        "yours",
        format!("{path} leaves with the module, and you have edited it"),
    )
    .at(path)
    .note("brocanth deletes only what the generator wrote; your edit:")
    .note(owned::diff(was, current))
    .help(format!(
        "move what you want to keep out of {path}, delete the file, and run the command again"
    ))
}

/// `src/commands/mod.rs` leaves with `commands`, and declares commands of
/// the developer's.
fn commands_of_yours(path: &str, yours: &str) -> Diagnostic {
    Diagnostic::error(
        "yours",
        format!("{path} leaves with the module, and it declares commands of yours"),
    )
    .at(path)
    .note(yours.trim().to_string())
    .help(format!(
        "move those commands out of src/commands/, delete their lines below `{}`, and run the command again",
        owned::YOURS
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_write_changes_nothing_and_leaves_no_staged_file() {
        let root = std::env::temp_dir().join(format!("brocanth-apply-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.rs"), "old").unwrap();
        std::fs::write(root.join("gone.rs"), "keep").unwrap();
        // `blocked` is a file, so nothing can be written under it.
        std::fs::write(root.join("blocked"), "").unwrap();
        let writes = vec![
            (root.join("a.rs"), "new".to_string(), "rewritten"),
            (root.join("blocked/b.rs"), "b".to_string(), "written"),
        ];
        let refused = apply(&root, &writes, None, &[root.join("gone.rs")])
            .expect_err("the second write cannot succeed");
        let said: String = refused.iter().map(Diagnostic::render).collect();
        assert!(
            said.contains("exactly as it was") && said.contains("help:"),
            "{said}"
        );
        assert_eq!(std::fs::read_to_string(root.join("a.rs")).unwrap(), "old");
        assert!(
            root.join("gone.rs").exists(),
            "a delete ran before every write was staged"
        );
        assert!(
            !root.join(format!("a.rs{STAGED}")).exists(),
            "a staged file was left"
        );

        let writes = vec![(root.join("a.rs"), "new".to_string(), "rewritten")];
        apply(&root, &writes, None, &[root.join("gone.rs")]).expect("a clean run");
        assert_eq!(std::fs::read_to_string(root.join("a.rs")).unwrap(), "new");
        assert!(!root.join("gone.rs").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    fn ui() -> Ui {
        Ui::new(crate::ui::Face::Plain, true, false)
    }

    fn answers(name: &str, picks: &[&'static str]) -> Answers {
        Answers {
            name: name.to_string(),
            title: crate::ui::title_case(name),
            picks: create::all()
                .into_iter()
                .filter(|key| picks.contains(key))
                .collect(),
            local: None,
            git: false,
            named: Vec::new(),
        }
    }

    /// A project on disk, made the way `brocanth create` makes one.
    fn project(name: &str, picks: &[&'static str]) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "brocanth-remove-{}-{name}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        for (path, text) in create::scaffold(&answers(name, picks)).expect("the modules agree") {
            let full = root.join(&path);
            std::fs::create_dir_all(full.parent().expect("a directory")).expect("mkdir");
            std::fs::write(&full, text).expect("write");
        }
        root
    }

    fn remove(root: &Path, modules: &[&str]) -> Outcome {
        run(
            &ui(),
            Some(root),
            RemoveArgs {
                modules: modules.iter().map(|m| (*m).to_string()).collect(),
                force: false,
            },
        )
    }

    fn add(root: &Path, modules: &[&str]) -> Outcome {
        add::run(
            &ui(),
            Some(root),
            add::AddArgs {
                modules: modules.iter().map(|m| (*m).to_string()).collect(),
                force: false,
                questions: false,
                json: false,
                options: Vec::new(),
            },
        )
    }

    fn read(root: &Path, path: &str) -> String {
        std::fs::read_to_string(root.join(path)).unwrap_or_default()
    }

    fn said(diagnostics: &[Diagnostic]) -> String {
        diagnostics.iter().map(Diagnostic::render).collect()
    }

    /// Every file under `root`, as `path -> text`.
    fn tree(root: &Path) -> BTreeMap<String, String> {
        fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, String>) {
            for entry in std::fs::read_dir(dir).expect("a directory").flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(root, &path, out);
                } else {
                    let rel = path
                        .strip_prefix(root)
                        .expect("under root")
                        .display()
                        .to_string();
                    out.insert(rel, std::fs::read_to_string(&path).unwrap_or_default());
                }
            }
        }
        let mut out = BTreeMap::new();
        walk(root, root, &mut out);
        out
    }

    /// The project `create` would have made with `picks`, compared with
    /// `root`: the same files, each with the same text. The shared files
    /// hold the same keys and values; their order may differ.
    fn assert_as_created(root: &Path, name: &str, picks: &[&'static str], kept: &[&str]) {
        let want: BTreeMap<String, String> = create::scaffold(&answers(name, picks))
            .expect("the modules agree")
            .into_iter()
            .collect();
        let have = tree(root);
        for (path, text) in &have {
            if kept.iter().any(|k| path.starts_with(k)) {
                continue;
            }
            let Some(want) = want.get(path) else {
                panic!("{path} is still there");
            };
            if owned::kind(path) == Kind::Shared {
                assert!(same_document(text, want), "{path}:\n{text}\n---\n{want}");
            } else if path == crate::lock::PATH && !kept.is_empty() {
                // A kept file keeps the row it had: the rest is as created.
                let rows = |text: &str| {
                    let mut lock = crate::lock::Lock::parse(text).expect("a lock");
                    lock.files
                        .retain(|path, _| !kept.iter().any(|k| path.starts_with(k)));
                    lock
                };
                assert_eq!(rows(text), rows(want), "{path}");
            } else {
                assert_eq!(text, want, "{path}");
            }
        }
        for path in want.keys() {
            assert!(have.contains_key(path), "{path} is missing");
        }
    }

    const DEFAULT: &[&str] = &[
        "observability",
        "observability-logs",
        "observability-health",
        "observability-metrics",
        "config",
        "commands",
        "docker",
        "ci",
        "ci-github",
        "middleware",
        "middleware-security-headers",
    ];

    fn with(picks: &[&'static str], more: &[&'static str]) -> Vec<&'static str> {
        picks.iter().chain(more).copied().collect()
    }

    /// `add storage-s3@public` writes a named store beside the default
    /// one; `remove storage-s3@public` leaves the project as `create` made
    /// it. `add storage-gcs` without a name still swaps the default store.
    #[test]
    fn a_named_store_comes_and_goes_with_its_word() {
        let base: &[&'static str] = &["config", "storage", "storage-fs"];
        let root = project("rmnamed", base);
        if let Err(e) = add(&root, &["storage-s3@public"]) {
            panic!("{}", said(&e));
        }
        let record = read(&root, "brocanth.toml");
        assert!(
            record.contains("[named_bindings]\nObjectStore = { public = \"storage-s3\" }\n"),
            "{record}"
        );
        assert!(
            record.contains("enabled = [\"config\", \"storage\", \"storage-fs\", \"storage-s3\"]")
        );
        assert!(record.contains("ObjectStore = { provider = \"storage-fs\""));
        assert!(read(&root, "config/development.toml").contains("\n[storage.public]\n"));
        assert!(read(&root, "Cargo.toml").contains("\"s3\""));
        assert!(read(&root, "src/plugins/storage/stores.rs").contains("pub public: NamedStore,"));
        // Again: already there. Another provider under the name: refused.
        add(&root, &["storage-s3@public"]).expect("nothing to do");
        let taken = add(&root, &["storage-gcs@public"]).expect_err("the name is taken");
        assert!(
            said(&taken).contains("is bound to `storage-s3`"),
            "{}",
            said(&taken)
        );

        if let Err(e) = remove(&root, &["storage-s3@public"]) {
            panic!("{}", said(&e));
        }
        assert_as_created(&root, "rmnamed", base, &[]);

        // Without `@`, a backend swaps the default and keeps the names.
        add(&root, &["storage-s3@public"]).expect("adds the name");
        if let Err(e) = add(&root, &["storage-gcs"]) {
            panic!("{}", said(&e));
        }
        let record = read(&root, "brocanth.toml");
        assert!(
            record.contains("ObjectStore = { provider = \"storage-gcs\""),
            "{record}"
        );
        assert!(
            record.contains("ObjectStore = { public = \"storage-s3\" }"),
            "{record}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Every swap between two backends, and every `remove` back to the
    /// default, leaves the project `create` makes with the new backend:
    /// the same files, and the config file byte for byte, the new
    /// backend's keys in the `[storage]` that was already there.
    #[test]
    fn every_swap_leaves_the_project_create_makes() {
        const BACKENDS: [&str; 4] = ["storage-fs", "storage-s3", "storage-gcs", "storage-db"];
        let picks = |backend: &'static str| -> Vec<&'static str> {
            vec!["config", "db", "storage", backend]
        };
        let config = "config/development.toml";
        let fresh = |name: &str, backend: &'static str| -> String {
            create::scaffold(&answers(name, &picks(backend)))
                .expect("the modules agree")
                .into_iter()
                .find(|(path, _)| path == config)
                .map(|(_, text)| text)
                .expect("a config file")
        };
        for (i, from) in BACKENDS.into_iter().enumerate() {
            for (j, to) in BACKENDS.into_iter().enumerate() {
                if i == j {
                    continue;
                }
                let name = format!("swap{i}{j}");
                let root = project(&name, &picks(from));
                if let Err(e) = add(&root, &[to]) {
                    panic!("add {to} over {from}: {}", said(&e));
                }
                assert_eq!(
                    read(&root, config),
                    fresh(&name, to),
                    "add {to} over {from}"
                );
                assert_as_created(&root, &name, &picks(to), &["src/modules/storage.rs"]);
                if to != "storage-fs" {
                    if let Err(e) = remove(&root, &[to]) {
                        panic!("remove {to}: {}", said(&e));
                    }
                    assert_eq!(
                        read(&root, config),
                        fresh(&name, "storage-fs"),
                        "remove {to} after {from}"
                    );
                }
                let _ = std::fs::remove_dir_all(&root);
            }
        }
    }

    /// `add storage-s3` replaces `storage-fs`, and the project is the one
    /// `create` makes with `storage-s3`: the old provider's module file is
    /// gone. `remove storage-s3` puts `storage-fs` back the same way.
    #[test]
    fn a_swapped_default_store_leaves_no_file_of_the_old_one() {
        let fs: &[&'static str] = &["storage", "storage-fs"];
        let s3: &[&'static str] = &["storage", "storage-s3"];
        let root = project("swap", fs);
        if let Err(e) = add(&root, &["storage-s3"]) {
            panic!("{}", said(&e));
        }
        assert!(!root.join("src/modules/storage_fs.rs").exists());
        // `storage`'s own module file holds the project's choices, and no
        // command rewrites it: its examples still name `Key::Root`.
        assert_as_created(&root, "swap", s3, &["src/modules/storage.rs"]);

        if let Err(e) = remove(&root, &["storage-s3"]) {
            panic!("{}", said(&e));
        }
        assert!(!root.join("src/modules/storage_s3.rs").exists());
        assert_as_created(&root, "swap", fs, &[]);

        // To each other backend and on: one module file at each step.
        for (key, file) in [
            ("storage-gcs", "storage_gcs.rs"),
            ("storage-s3", "storage_s3.rs"),
        ] {
            if let Err(e) = add(&root, &[key]) {
                panic!("{}", said(&e));
            }
            let files: Vec<String> = tree(&root)
                .into_keys()
                .filter(|p| p.starts_with("src/modules/storage_"))
                .collect();
            assert_eq!(files, [format!("src/modules/{file}")], "after add {key}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A swap takes out what the old provider put in the shared files: its
    /// crate feature, and its keys in `[storage]` while they hold the
    /// generated values. A value the developer set stops the swap, and an
    /// edited module file stays, as `remove` keeps them.
    #[test]
    fn a_swap_takes_out_the_old_providers_settings_and_keeps_edits() {
        let base: &[&'static str] = &["config", "db", "storage", "storage-s3"];
        let root = project("swapcfg", base);
        let config = "config/development.toml";
        let pristine = read(&root, config);
        assert!(
            pristine.contains("\nregion = \"us-east-1\"\n"),
            "{pristine}"
        );

        // A value of the developer's in an S3 key: refused, nothing written.
        std::fs::write(
            root.join(config),
            pristine.replace("region = \"us-east-1\"", "region = \"eu-west-3\""),
        )
        .unwrap();
        let refused = add(&root, &["storage-db"]).expect_err("the region is theirs");
        assert!(
            said(&refused).contains("`storage.region`") && said(&refused).contains("help:"),
            "{}",
            said(&refused)
        );
        assert!(read(&root, "brocanth.toml").contains("\"storage-s3\""));
        assert!(!root.join("src/modules/storage_db.rs").exists());
        std::fs::write(root.join(config), &pristine).unwrap();

        // An edited module file stays, and returns with its provider.
        let module = "src/modules/storage_s3.rs";
        let edited = format!("{}// a choice of mine\n", read(&root, module));
        std::fs::write(root.join(module), &edited).unwrap();
        if let Err(e) = add(&root, &["storage-db"]) {
            panic!("{}", said(&e));
        }
        assert_eq!(read(&root, module), edited);
        let manifest = read(&root, "Cargo.toml");
        assert!(
            manifest.contains("features = [\"postgres\"]") && !manifest.contains("\"s3\""),
            "{manifest}"
        );
        let settings = read(&root, config);
        assert!(
            !settings.contains("region") && !settings.contains("bucket"),
            "{settings}"
        );
        if let Err(e) = add(&root, &["storage-s3"]) {
            panic!("{}", said(&e));
        }
        assert_eq!(read(&root, module), edited);
        assert!(!root.join("src/modules/storage_db.rs").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A provider a named store still uses stays when a swap takes it off
    /// the default, and its file goes with its last binding.
    #[test]
    fn a_named_store_keeps_its_provider_through_a_swap() {
        let base: &[&'static str] = &["storage", "storage-s3"];
        let root = project("swapnamed", base);
        for words in [&["storage-s3@public"][..], &["storage-gcs"]] {
            if let Err(e) = add(&root, words) {
                panic!("{}", said(&e));
            }
        }
        assert!(root.join("src/modules/storage_s3.rs").exists());
        assert!(root.join("src/modules/storage_gcs.rs").exists());

        if let Err(e) = remove(&root, &["storage-s3@public"]) {
            panic!("{}", said(&e));
        }
        assert_as_created(&root, "swapnamed", &["storage", "storage-gcs"], &[]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_dev_dependency_leaves_with_its_module_and_comes_back_with_it() {
        let base: &[&'static str] = &["config", "db", "commands", "rls"];
        let full = with(base, &["policy"]);
        let root = project("rmdevdeps", &full);
        assert!(
            read(&root, "Cargo.toml").contains("[dev-dependencies]"),
            "{}",
            read(&root, "Cargo.toml")
        );

        if let Err(e) = remove(&root, &["policy"]) {
            panic!("{}", said(&e));
        }
        assert_as_created(&root, "rmdevdeps", base, &[]);
        // The table held only the agreement line, so it goes with it.
        let manifest = read(&root, "Cargo.toml");
        assert!(!manifest.contains("[dev-dependencies]"), "{manifest}");

        if let Err(e) = add(&root, &["policy"]) {
            panic!("{}", said(&e));
        }
        let manifest = read(&root, "Cargo.toml");
        let line = manifest
            .lines()
            .skip_while(|line| *line != "[dev-dependencies]")
            .find(|line| line.starts_with("brocanth-rls = "))
            .unwrap_or_else(|| panic!("no dev line:\n{manifest}"));
        assert!(line.contains("\"agreement\""), "{manifest}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn removing_a_module_leaves_what_creating_without_it_would_have_written() {
        // The queue and the cache require the pool; it stays when they go.
        let pooled = with(DEFAULT, &["db"]);
        for (module, base) in [
            ("cache", &pooled[..]),
            ("jobs", &pooled[..]),
            ("admin", DEFAULT),
            ("sessions", DEFAULT),
            ("openapi", DEFAULT),
            ("observability-metrics", DEFAULT),
            ("commands", &["config", "logging"][..]),
            ("config", &["logging", "sessions"][..]),
        ] {
            let name = format!("rm{}", module.replace('-', ""));
            let full = if base.contains(&module) {
                base.to_vec()
            } else {
                with(base, &[module])
            };
            let root = project(&name, &full);
            if let Err(e) = remove(&root, &[module]) {
                panic!("{module}: {}", said(&e));
            }
            let without: Vec<&'static str> =
                full.iter().copied().filter(|k| *k != module).collect();
            assert_as_created(&root, &name, &without, &[]);
            let _ = std::fs::remove_dir_all(&root);
        }
    }

    /// `brocanth.lock` after `add` is the lock `create` writes for the
    /// same modules, and `remove` gives back the lock it started from, byte
    /// for byte (`docs/module-versions.md`, phase 1).
    #[test]
    fn add_then_remove_round_trips_the_lock() {
        let root = project("lockround", DEFAULT);
        let lock = || read(&root, crate::lock::PATH);
        let created = lock();
        assert!(
            created.contains("\"src/pages/mod.rs\" = { hash = "),
            "{created}"
        );
        assert!(created.contains("\n[pending]\n"), "{created}");

        if let Err(e) = add(&root, &["admin"]) {
            panic!("{}", said(&e));
        }
        let added = lock();
        assert_ne!(added, created, "admin writes files of its own");
        assert!(
            added.contains("\"src/plugins/admin/mod.rs\" = { hash = "),
            "{added}"
        );
        assert_as_created(&root, "lockround", &with(DEFAULT, &["admin"]), &[]);

        if let Err(e) = remove(&root, &["admin"]) {
            panic!("{}", said(&e));
        }
        assert_eq!(lock(), created);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// `path` as an older template wrote it: its text with one more line,
    /// recorded in the lock as the generator's, as the older brocanth
    /// recorded it. Answers the older text.
    fn written_by_an_older_template(root: &Path, path: &str) -> String {
        let old = format!("// An older template.\n{}", read(root, path));
        std::fs::write(root.join(path), &old).expect("write");
        let mut lock = crate::lock::Lock::parse(&read(root, crate::lock::PATH)).expect("a lock");
        lock.files.get_mut(path).expect("a row").hash = crate::lock::hash(&old);
        std::fs::write(
            root.join(crate::lock::PATH),
            owned::stamp(crate::lock::PATH, &lock.render()),
        )
        .expect("write the lock");
        old
    }

    /// The hole of `docs/modules.md` §7, closed (`docs/module-versions.md`,
    /// phase 2): a file an older template wrote and nobody edited holds
    /// the text brocanth.lock records, so `add` rewrites it and `remove`
    /// deletes it. The same text without its row is an edit, and stops
    /// both.
    #[test]
    fn a_file_an_older_template_wrote_is_unedited_for_add_and_remove() {
        // `add admin` changes `src/pages/mod.rs`.
        let root = project("lockold", DEFAULT);
        written_by_an_older_template(&root, "src/pages/mod.rs");
        if let Err(e) = add(&root, &["admin"]) {
            panic!("{}", said(&e));
        }
        assert_as_created(&root, "lockold", &with(DEFAULT, &["admin"]), &[]);

        // `remove admin` deletes the admin's plugin file.
        let plugin = "src/plugins/admin/mod.rs";
        written_by_an_older_template(&root, plugin);
        if let Err(e) = remove(&root, &["admin"]) {
            panic!("{}", said(&e));
        }
        assert!(!root.join(plugin).exists());
        assert_as_created(&root, "lockold", DEFAULT, &[]);
        let _ = std::fs::remove_dir_all(&root);

        // Without the row, the same text is the developer's.
        let root = project("locknorow", DEFAULT);
        let edited = format!("// An older template.\n{}", read(&root, "src/pages/mod.rs"));
        std::fs::write(root.join("src/pages/mod.rs"), &edited).expect("write");
        let refused = said(&add(&root, &["admin"]).expect_err("an edit"));
        assert!(refused.contains("src/pages/mod.rs"), "{refused}");
        assert_eq!(read(&root, "src/pages/mod.rs"), edited);
        let _ = std::fs::remove_dir_all(&root);

        let root = project("locknorowrm", &with(DEFAULT, &["admin"]));
        let edited = format!("// An older template.\n{}", read(&root, plugin));
        std::fs::write(root.join(plugin), &edited).expect("write");
        let refused = said(&remove(&root, &["admin"]).expect_err("an edit"));
        assert!(refused.contains(plugin), "{refused}");
        assert_eq!(read(&root, plugin), edited);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// An edited lock is refused as any owned file is, and a project from
    /// before the lock gets one from its next `add`.
    #[test]
    fn an_edited_lock_is_refused_and_a_missing_one_is_written() {
        let root = project("lockedit", DEFAULT);
        let path = root.join(crate::lock::PATH);
        let created = read(&root, crate::lock::PATH);
        std::fs::write(&path, created.replace("format = 1", "format = 1\n# mine")).expect("edit");
        let refused = said(&add(&root, &["admin"]).expect_err("an edited lock"));
        assert!(refused.contains("brocanth.lock"), "{refused}");
        assert!(!root.join("src/plugins/admin/mod.rs").exists());

        std::fs::remove_file(&path).expect("remove the lock");
        if let Err(e) = add(&root, &["admin"]) {
            panic!("{}", said(&e));
        }
        assert_as_created(&root, "lockedit", &with(DEFAULT, &["admin"]), &[]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn removing_the_model_keeps_the_migrations() {
        let root = project("rmmodel", &["config", "db", "model"]);
        if let Err(e) = remove(&root, &["model"]) {
            panic!("{}", said(&e));
        }
        assert!(root.join("migrations/mod.rs").exists());
        assert!(!root.join("src/bin/migrate.rs").exists());
        assert!(!read(&root, "Cargo.toml").contains("[[bin]]"));
        assert_as_created(&root, "rmmodel", &["config", "db"], &["migrations/"]);

        // And `add` writes around them: the migration list is the `migrate`
        // tool's, and it has moved on since the generator wrote it.
        let list = format!("{}// one migration\n", read(&root, "migrations/mod.rs"));
        std::fs::write(root.join("migrations/mod.rs"), &list).expect("write");
        if let Err(e) = add(&root, &["model"]) {
            panic!("{}", said(&e));
        }
        assert_eq!(read(&root, "migrations/mod.rs"), list);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn removing_a_module_with_tables_drops_none_and_writes_the_statement_commented_out() {
        let root = project("rmflags", &["config", "db", "model", "flags"]);
        if let Err(e) = remove(&root, &["flags"]) {
            panic!("{}", said(&e));
        }
        let written: Vec<String> = std::fs::read_dir(root.join("migrations"))
            .expect("migrations/")
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains("_drop_flags_tables"))
            .collect();
        assert_eq!(written.len(), 1, "{written:?}");
        let text = read(&root, &format!("migrations/{}", written[0]));
        assert!(
            text.contains("-- DROP TABLE IF EXISTS \"brocanth_flags\";"),
            "{text}"
        );
        assert!(
            !text.lines().any(|l| l.starts_with("DROP")),
            "a statement is live: {text}"
        );
        assert!(text.contains(&format!("\"{}\"", written[0].trim_end_matches(".rs"))));
        // The list is the `migrate` tool's: `remove` does not add to it.
        assert!(!read(&root, "migrations/mod.rs").contains("drop_flags"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn without_model_the_statement_is_printed_and_no_file_is_written() {
        assert_eq!(
            drop_statements(&["webhooks-out", "sessions"]),
            vec![(
                "webhooks-out",
                "DROP TABLE IF EXISTS \"brocanth_webhook_deliveries\", \"brocanth_webhook_endpoints\";"
                    .to_string()
            )]
        );
        let root = project("rmflagsdb", &["config", "db", "flags"]);
        if let Err(e) = remove(&root, &["flags"]) {
            panic!("{}", said(&e));
        }
        assert_as_created(&root, "rmflagsdb", &["config", "db"], &[]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_edited_file_of_the_module_stops_the_remove_and_nothing_changes() {
        let root = project("rmedited", &with(DEFAULT, &["db", "cache"]));
        let path = root.join("src/plugins/cache/mod.rs");
        let edited = format!("{}// mine\n", read(&root, "src/plugins/cache/mod.rs"));
        std::fs::write(&path, &edited).expect("write");
        let before = tree(&root);

        let refused = said(&remove(&root, &["cache"]).expect_err("the edit is in the way"));
        assert!(refused.contains("src/plugins/cache/mod.rs"), "{refused}");
        assert!(
            refused.contains("+ // mine"),
            "the edit is not shown: {refused}"
        );
        assert!(refused.contains("help:"), "{refused}");
        assert_eq!(tree(&root), before, "a refused remove wrote something");

        // The developer moves their line out and deletes the file, as the
        // help says; the remove then goes through.
        std::fs::remove_file(&path).expect("rm");
        if let Err(e) = remove(&root, &["cache"]) {
            panic!("{}", said(&e));
        }
        assert!(!root.join("src/plugins/cache").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_edited_config_section_of_the_module_is_refused_with_its_values() {
        let root = project("rmconfig", &with(DEFAULT, &["db", "cache"]));
        let path = root.join("config/development.toml");
        let text = read(&root, "config/development.toml");
        assert!(text.contains("[cache]"), "{text}");
        let edited = text.replacen("[cache]\n", "[cache]\n# mine, and only a comment\n", 1);
        std::fs::write(&path, &edited).expect("write");
        // A comment is not a value: the section still goes.
        if let Err(e) = remove(&root, &["cache"]) {
            panic!("{}", said(&e));
        }
        assert!(!read(&root, "config/development.toml").contains("[cache]"));
        let _ = std::fs::remove_dir_all(&root);

        let root = project("rmconfig2", &["config", "db"]);
        let path = root.join("config/development.toml");
        let edited = read(&root, "config/development.toml")
            .replace("postgres://localhost/development", "postgres://db/mine");
        std::fs::write(&path, &edited).expect("write");
        let refused = said(&remove(&root, &["db"]).expect_err("the URL is the developer's"));
        assert!(refused.contains("`db`"), "{refused}");
        assert!(refused.contains("postgres://db/mine"), "{refused}");
        assert!(refused.contains("help:"), "{refused}");
        assert_eq!(read(&root, "config/development.toml"), edited);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_module_another_one_needs_is_refused_with_the_command_that_works() {
        let root = project("rmneeded", &["config", "db", "model"]);
        let refused = said(&remove(&root, &["db"]).expect_err("model needs db"));
        assert!(
            refused.contains("`db` provides PgPool (a Postgres pool), which `model` requires"),
            "{refused}"
        );
        assert!(refused.contains("brocanth remove model db"), "{refused}");
        assert!(root.join("src/plugins/db/mod.rs").exists());
        if let Err(e) = remove(&root, &["model", "db"]) {
            panic!("{}", said(&e));
        }
        assert_as_created(&root, "rmneeded", &["config"], &["migrations/"]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_parent_with_children_that_stay_is_refused() {
        let root = project("rmparent", DEFAULT);
        let refused = said(&remove(&root, &["observability"]).expect_err("its children stay"));
        assert!(
            refused.contains("`observability` is the parent of"),
            "{refused}"
        );
        assert!(
            refused.contains(
                "brocanth remove observability-logs observability-health observability-metrics observability"
            ),
            "{refused}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_module_that_is_not_there_changes_nothing() {
        let root = project("rmabsent", &["config", "logging"]);
        let before = tree(&root);
        remove(&root, &["cache"]).expect("absent is not an error");
        assert_eq!(tree(&root), before);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn remove_then_add_gives_back_the_project_with_its_renames_and_ejected_screens() {
        let picks = with(DEFAULT, &["sessions", "admin"]);
        let root = project("rmround", &picks);

        // A rename of a flag that leaves with `sessions`, in its module
        // file. `admin.rs` stays as the generator wrote it.
        let file = "src/modules/sessions.rs";
        let choices = read(&root, file).replace(
            "    rename: &[],",
            "    rename: &[(Key::Cookie, Flag::As(\"cookie\"))],",
        );
        assert!(choices.contains("Key::Cookie"), "{choices}");
        std::fs::write(root.join(file), &choices).expect("write");
        // An ejected screen.
        crate::commands::admin::run(
            &ui(),
            Some(&root),
            crate::commands::admin::AdminArgs {
                command: crate::commands::admin::AdminCommand::Eject(
                    crate::commands::admin::EjectArgs {
                        screen: "list".to_string(),
                        model: None,
                    },
                ),
            },
        )
        .expect("eject");
        let screen = format!(
            "{}// mine\n",
            read(&root, "src/plugins/admin/screens/list.rsx")
        );
        std::fs::write(root.join("src/plugins/admin/screens/list.rsx"), &screen).expect("write");
        let whole = tree(&root);

        if let Err(e) = remove(&root, &["sessions", "admin"]) {
            panic!("{}", said(&e));
        }
        // The edited file stays, out of the list; the unedited one goes.
        assert_eq!(read(&root, file), choices);
        assert!(!read(&root, "src/modules/mod.rs").contains("pub mod sessions;"));
        assert!(!root.join("src/modules/admin.rs").exists());
        assert_eq!(read(&root, "src/plugins/admin/screens/list.rsx"), screen);
        assert!(!root.join("src/plugins/admin/mod.rs").exists());
        assert!(!root.join("src/plugins/sessions").exists());

        if let Err(e) = add(&root, &["sessions", "admin"]) {
            panic!("{}", said(&e));
        }
        let back = tree(&root);
        for (path, text) in &whole {
            let now = back
                .get(path)
                .unwrap_or_else(|| panic!("{path} did not come back"));
            if owned::kind(path) == Kind::Shared {
                assert!(same_document(now, text), "{path}:\n{now}\n---\n{text}");
            } else {
                assert_eq!(now, text, "{path}");
            }
        }
        for path in back.keys() {
            assert!(whole.contains_key(path), "{path} is new");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_rename_of_a_key_that_leaves_with_a_child_stops_the_remove() {
        // `observability` declares `live_path` only beside
        // `observability-health`, so the variant goes with the child.
        let root = project("rmkey", DEFAULT);
        let file = "src/modules/observability.rs";
        let text = read(&root, file);
        assert!(text.contains("rename: &[],"), "{text}");
        let shapes = create::module_shapes(&answers("rmkey", DEFAULT)).expect("a project");
        let Some((_, variant)) = crate::choices::key_of(&shapes, "observability.live_path") else {
            panic!("no Key for observability.live_path");
        };
        let edited = text.replace(
            "    rename: &[],",
            &format!("    rename: &[(Key::{variant}, Flag::Hidden)],"),
        );
        std::fs::write(root.join(file), &edited).expect("write");
        let before = tree(&root);
        let refused =
            said(&remove(&root, &["observability-health"]).expect_err("the rename is in the way"));
        assert!(refused.contains(&format!("Key::{variant}")), "{refused}");
        assert!(refused.contains("help:"), "{refused}");
        assert_eq!(tree(&root), before, "a refused remove wrote something");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_old_flags_file_moves_into_the_module_files_on_the_next_add() {
        let root = project("addlegacy", &["config", "sessions"]);
        // The project as the generator wrote it before src/modules/.
        for path in ["src/modules", "src/plugins/shape.rs"] {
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
        if let Err(e) = add(&root, &["cache"]) {
            panic!("{}", said(&e));
        }
        assert!(!root.join("src/flags.rs").exists());
        // `WITH_CONFIG` has nowhere to go: the flags are on beside a file.
        assert!(!read(&root, "src/modules/brocanth.rs").contains("flags_with_config"));
        assert!(read(&root, "src/modules/sessions.rs")
            .contains("rename: &[(Key::Cookie, Flag::As(\"cookie\"))],"));
        assert!(root.join("src/modules/cache.rs").exists());
        assert!(root.join("src/plugins/shape.rs").exists());
        let _ = std::fs::remove_dir_all(&root);

        // A line the generator did not write: nothing moves.
        let root = project("addlegacy2", &["config", "sessions"]);
        let _ = std::fs::remove_dir_all(root.join("src/modules"));
        std::fs::write(
            root.join("src/flags.rs"),
            "pub const WITH_CONFIG: bool = false;\npub const MINE: u8 = 1;\n",
        )
        .expect("write");
        let before = tree(&root);
        let refused = said(&add(&root, &["cache"]).expect_err("a line of theirs"));
        assert!(refused.contains("pub const MINE: u8 = 1;"), "{refused}");
        assert!(
            refused
                .contains("move these lines to src/modules/<module>.rs, then delete src/flags.rs"),
            "{refused}"
        );
        assert_eq!(tree(&root), before, "a refused add wrote something");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_admin_file_from_before_admin_panels_is_rewritten_or_shown() {
        use brocanth_admin::scaffold::{
            before_late, LEGACY_ANALYTICS_PANEL, PANELS, PANELS_BEFORE_LATE,
        };
        let file = "src/plugins/admin/mod.rs";
        let picks = ["config", "db", "analytics", "admin"];
        let root = project("addadmin", &picks);
        let now = read(&root, file);
        assert!(now.contains(PANELS), "{now}");
        let legacy = before_late(&now).replace(PANELS_BEFORE_LATE, LEGACY_ANALYTICS_PANEL);
        // As the generator wrote it before: the tab, with no guard.
        std::fs::write(root.join(file), &legacy).expect("write");
        if let Err(e) = add(&root, &["cache"]) {
            panic!("{}", said(&e));
        }
        assert_eq!(read(&root, file), now);
        let _ = std::fs::remove_dir_all(&root);

        // As the generator wrote it before the late cells: rewritten too.
        let root = project("addadmin", &picks);
        std::fs::write(root.join(file), before_late(&now)).expect("write");
        if let Err(e) = add(&root, &["cache"]) {
            panic!("{}", said(&e));
        }
        assert_eq!(read(&root, file), now);
        let _ = std::fs::remove_dir_all(&root);

        // Edited as well: the add goes on, and the file stays as it is.
        let root = project("addadmin2", &picks);
        let edited = format!("{legacy}// mine\n");
        std::fs::write(root.join(file), &edited).expect("write");
        if let Err(e) = add(&root, &["cache"]) {
            panic!("{}", said(&e));
        }
        assert_eq!(read(&root, file), edited);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The admin file from before the backoffice wire read its
    /// configuration and its source (docs/backoffice.md §8, S8, S13):
    /// rewritten when nobody edited it; edited, it stays, and the wire keeps
    /// its own copy of the admin's models.
    #[test]
    fn an_admin_file_from_before_the_source_seam_is_rewritten_or_kept() {
        use brocanth_admin::scaffold::before_wire;
        let file = "src/plugins/admin/mod.rs";
        let plugin = "src/plugins/backoffice/mod.rs";
        let picks = ["config", "db", "model", "admin", "admin-model"];
        let root = project("addseam", &picks);
        let now = read(&root, file);
        assert!(now.contains("pub(crate) fn source("), "{now}");
        let old = before_wire(&now);
        assert!(!old.contains("fn source("), "{old}");
        assert!(!old.contains("pub(crate) fn configured("), "{old}");
        std::fs::write(root.join(file), &old).expect("write");
        if let Err(e) = add(&root, &["backoffice"]) {
            panic!("{}", said(&e));
        }
        assert_eq!(read(&root, file), now);
        assert!(read(&root, plugin).contains("crate::plugins::admin::source("));
        let _ = std::fs::remove_dir_all(&root);

        let root = project("addseam2", &picks);
        let edited = format!("{old}// mine\n");
        std::fs::write(root.join(file), &edited).expect("write");
        if let Err(e) = add(&root, &["backoffice"]) {
            panic!("{}", said(&e));
        }
        assert_eq!(read(&root, file), edited);
        let wire = read(&root, plugin);
        assert!(wire.contains("#[path = \"../admin/models.rs\"]"), "{wire}");
        assert!(!wire.contains("crate::plugins::admin::source("), "{wire}");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A backoffice project with staff and the CSRF hook: what the
    /// standalone binary needs.
    const OFFICE: &[&str] = &[
        "config",
        "commands",
        "db",
        "auth",
        "superuser",
        "middleware",
        "middleware-csrf",
        "admin",
        "backoffice",
    ];

    /// `add backoffice-standalone` changes the binary's form and rewrites an
    /// unedited superuser file; `remove` gives back the linked project. Both
    /// end where `create` would (docs/backoffice.md §8.9, step 5).
    #[test]
    fn the_standalone_binary_comes_and_goes() {
        let root = project("standround", OFFICE);
        let linked = tree(&root);
        if let Err(e) = add(&root, &["backoffice-standalone"]) {
            panic!("{}", said(&e));
        }
        let standalone = with(OFFICE, &["backoffice-standalone"]);
        assert_as_created(&root, "standround", &standalone, &[]);
        assert!(read(&root, "src/bin/backoffice.rs").contains("backoffice_standalone::serve()"));
        assert!(read(&root, add::SUPERUSER_FILE).contains("ResolvedStaff"));
        assert!(read(&root, "Cargo.toml").contains("\"standalone\""));

        if let Err(e) = remove(&root, &["backoffice-standalone"]) {
            panic!("{}", said(&e));
        }
        assert_as_created(&root, "standround", OFFICE, &[]);
        assert!(!root.join("src/plugins/backoffice_standalone").exists());
        assert!(!read(&root, "Cargo.toml").contains("\"standalone\""));
        let back = tree(&root);
        for (path, text) in &linked {
            if owned::kind(path) != Kind::Shared {
                assert_eq!(back.get(path), Some(text), "{path}");
            }
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// An edited superuser file stops neither command: `add` and `remove`
    /// leave it as it is and print the lines (S19).
    #[test]
    fn an_edited_superuser_file_keeps_its_edit_both_ways() {
        let root = project("standedit", OFFICE);
        let edited = format!("{}// mine\n", read(&root, add::SUPERUSER_FILE));
        std::fs::write(root.join(add::SUPERUSER_FILE), &edited).expect("write");
        if let Err(e) = add(&root, &["backoffice-standalone"]) {
            panic!("{}", said(&e));
        }
        assert_eq!(read(&root, add::SUPERUSER_FILE), edited);
        assert!(read(&root, "src/bin/backoffice.rs").contains("backoffice_standalone::serve()"));

        // The developer puts the lines in, around their own.
        let generated = create::scaffold(&answers(
            "standedit",
            &with(OFFICE, &["backoffice-standalone"]),
        ))
        .expect("the modules agree")
        .into_iter()
        .find(|(path, _)| path == add::SUPERUSER_FILE)
        .expect("the superuser file")
        .1;
        let both = format!("{generated}// mine\n");
        std::fs::write(root.join(add::SUPERUSER_FILE), &both).expect("write");
        if let Err(e) = remove(&root, &["backoffice-standalone"]) {
            panic!("{}", said(&e));
        }
        assert_eq!(read(&root, add::SUPERUSER_FILE), both);
        assert!(read(&root, "src/bin/backoffice.rs").contains("backoffice::serve()"));
        let _ = std::fs::remove_dir_all(&root);
    }
}
