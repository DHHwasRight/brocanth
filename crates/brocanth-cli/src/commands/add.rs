//! `brocanth add` -- put a module into a project that already exists.
//!
//! `create` was the only way in, so adding a queue to a running application
//! meant doing by hand what the generator does, with the generator's output
//! open in another window as the reference.
//!
//! # One generator, two front doors
//!
//! This command does not write anything `create` does not. It edits the
//! module list in `brocanth.toml` and asks the generator for the project
//! again. What comes back is compared with what the project was before, and
//! the difference is written. That is the whole of it, and it is the whole
//! of it on purpose: this repository has already paid twice for two routes
//! into the scaffold drifting apart.
//!
//! # What it may write
//!
//! Three kinds of file, and [`crate::owned`] decides which is which:
//!
//! * **Owned** -- `src/plugins/mod.rs`, `src/commands/mod.rs`,
//!   `src/main.rs`, `brocanth.toml`. Rewritten whole. Each carries a digest,
//!   and a digest that does not match stops the command: the generator
//!   cannot prevent an edit, so it must never destroy one in silence.
//!   `src/commands/mod.rs` ends with a part of the developer's, below
//!   [`owned::YOURS`], which the digest does not cover and the rewrite
//!   keeps.
//! * **Shared** -- `Cargo.toml` and `config/<env>.toml`. Both sides write in
//!   them, so this adds what is missing and changes nothing already there:
//!   comments, values, and the spec of a dependency. A key a config
//!   section lacks goes into that section; a key it has is never
//!   overwritten.
//! * **The developer's** -- everything else. Written when it is new with
//!   this add; a file the generator wrote before and the developer has
//!   since deleted stays deleted.
//!   Rewritten only while it still holds, byte for byte, what the
//!   generator wrote: the text `brocanth.lock` records for it
//!   ([`crate::lock::unedited`]), or what this brocanth writes for the
//!   modules recorded before this add. Then nobody has edited it, and
//!   rewriting it loses nothing.
//!
//! A new backend can replace the provider of a Kind with a default
//! (`add storage-s3` over `storage-fs`). The replaced provider then leaves
//! by the rules of [`crate::commands::remove`]: its files and its part of
//! the shared files go while they hold what the generator wrote, an
//! edited module file stays, and any other edit stops the command.
//!
//! Every module is generated again, not only the new one. So a module
//! that adapts to the one being added (`admin` to `commands`, `ci-github`
//! to `jobs`) writes its adaptation too, as `create` would have.
//!
//! # When it refuses
//!
//! A project behind this brocanth: a revision older than the one it
//! writes, or an old record. `brocanth upgrade` runs first, so the diff
//! holds one kind of change (`docs/module-versions.md`, MV18).
//!
//! A module whose arrival would change a file the developer has edited.
//! The change is a wiring line the new module needs (a `mod` line, a
//! route, a derive), so a project without it does not compile or does not
//! run the module, and half an add is worse than none. The command prints
//! the change and writes nothing. When the developer has made the change
//! by hand, around their own lines, the next run sees every added line in
//! place and goes through.
//!
//! `src/app.rs` is the one exception, and it is the design rather than a
//! hole in it. What lands there is a middleware mount, and a mount is a
//! decision: the pattern is the application's to choose, which is why that
//! file is the developer's in the first place. A project without the mount
//! compiles and runs; it just does not run that layer. So when the file
//! was edited, the lines are printed for the developer to place, and the
//! command carries on.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Args;
use toml_edit::{DocumentMut, Item};

use crate::commands::create::{self, Answers};
use crate::commands::remove;
use crate::commands::Outcome;
use crate::owned::{self, Kind};
use crate::ui::{Cell, Diagnostic, Table, Ui, ACCENT, DIM, STRONG};

#[derive(Args)]
pub struct AddArgs {
    /// Modules to add; repeat the argument or separate with commas
    #[arg(
        value_name = "MODULE",
        required_unless_present = "questions",
        value_delimiter = ',',
        value_parser = create::offered()
    )]
    pub modules: Vec<String>,
    /// Rewrite a generated file that was edited, discarding the edit
    #[arg(long)]
    pub force: bool,
    /// Print the chooser's questions, with what this project has, and add nothing
    #[arg(long, conflicts_with = "modules")]
    pub questions: bool,
    /// With --questions: print JSON instead of text
    #[arg(long, requires = "questions")]
    pub json: bool,
    /// The build-time options, `--<module>.<option>=VALUE`, as `(module,
    /// option, value)`. `main` adds one argument per declared option and
    /// fills this from the matches.
    #[arg(skip)]
    pub options: Vec<(String, String, String)>,
}

pub fn run(ui: &Ui, dir: Option<&Path>, args: AddArgs) -> Outcome {
    let start = match dir {
        Some(dir) => dir.to_path_buf(),
        None => std::env::current_dir().map_err(|e| {
            vec![Diagnostic::error(
                "cwd",
                format!("cannot read the current directory: {e}"),
            )]
        })?,
    };
    // The same rule the delegating command uses, and the same function. Two
    // answers to "where does this project start" is one answer too many.
    let root = super::delegate::project_root(&start)?;

    let marker = root.join("brocanth.toml");
    let recorded = std::fs::read_to_string(&marker).map_err(|e| read_error(&marker, &e))?;
    if args.questions {
        let project = read_record(&recorded)?;
        crate::questions::print(ui, args.json, &project.enabled, Some(&project.enabled));
        return Ok(ExitCode::SUCCESS);
    }
    if owned::unedited(&recorded) == Some(false) && !args.force {
        return Err(vec![Diagnostic::error(
            "edited",
            "brocanth.toml has been edited since brocanth wrote it",
        )
        .at("brocanth.toml")
        .note("it records what this project is made of, and `add` reads it before it writes")
        .help("undo the edit, or pass --force to let `add` rewrite it")]);
    }
    let project = read_record(&recorded)?;
    // One kind of change per command: a project behind this brocanth is
    // upgraded first (MV18).
    crate::commands::upgrade::refuse_behind(&root, &recorded, &project, "add")?;
    // What the generator wrote last time, file by file. `None` for a
    // project from before `brocanth.lock`: this add writes it.
    let old_lock = crate::lock::Lock::read(&root)?;

    let (wanted, wanted_named) = crate::resolve::split_words(&args.modules)?;
    let mut already: Vec<String> = wanted
        .iter()
        .filter(|key| project.enabled.contains(key))
        .map(|key| key.to_string())
        .collect();
    let adding: Vec<&'static str> = wanted
        .iter()
        .copied()
        .filter(|key| !project.enabled.contains(key))
        .collect();
    // A named binding: new, already there, or a name another provider holds.
    let mut adding_named: Vec<crate::resolve::NamedBinding> = Vec::new();
    for binding in wanted_named {
        match project
            .named
            .iter()
            .find(|n| n.kind == binding.kind && n.name == binding.name)
        {
            Some(n) if n.provider == binding.provider => already.push(binding.word()),
            Some(n) => {
                return Err(vec![Diagnostic::error(
                    binding.word(),
                    format!("the name `{}` is bound to `{}`", n.name, n.provider),
                )
                .note("one binding per name")
                .help(format!(
                    "run `brocanth remove {}` first, or choose another name",
                    n.word()
                ))])
            }
            None => adding_named.push(binding),
        }
    }
    if adding.is_empty() && adding_named.is_empty() {
        ui.done(format!("{} is already in this project", already.join(", ")));
        return Ok(ExitCode::SUCCESS);
    }
    let mut after_named = project.named.clone();
    after_named.extend(adding_named.iter().cloned());
    let mut said: Vec<String> = adding.iter().map(|key| key.to_string()).collect();
    said.extend(adding_named.iter().map(|n| n.word()));

    // In the registry's order and not the order they were typed, for the
    // reason `create` gives: the same set of words has to produce the same
    // project.
    let after_picks: Vec<&'static str> = create::all()
        .into_iter()
        .filter(|key| project.enabled.contains(key) || adding.contains(key))
        .collect();
    // A new backend replaces the one recorded for the same Kind, when the
    // Kind is a backend choice: `replaced storage-fs: storage-s3 provides
    // ObjectStore`.
    let (after_picks, replaced) = crate::resolve::replace(&after_picks, &adding);
    // The provider of a Kind a new module requires comes with it, and is
    // said: `added db: jobs requires PgPool`.
    let (after_picks, added) =
        crate::resolve::resolve_named(&after_picks, &after_named, create::Door::Add)?;
    create::selection(&after_picks, create::Door::Add)?;
    create::named_selection(&after_picks, &after_named, create::Door::Add)?;

    // Where this project's brocanth comes from. Read back out of its own
    // manifest rather than recorded in `brocanth.toml`, because the answer
    // is already written down once and an absolute path to somebody's
    // checkout does not belong in a file they commit.
    let manifest_path = root.join("Cargo.toml");
    let manifest_text =
        std::fs::read_to_string(&manifest_path).map_err(|e| read_error(&manifest_path, &e))?;
    let manifest: DocumentMut = manifest_text
        .parse()
        .map_err(|e| vec![Diagnostic::error("Cargo.toml", format!("{e}")).at("Cargo.toml")])?;
    let local = local_checkout(&manifest);

    let answers = |picks: Vec<&'static str>, named: &[crate::resolve::NamedBinding]| Answers {
        name: project.name.clone(),
        title: project.title.clone(),
        picks,
        named: named.to_vec(),
        local: local.clone(),
        git: false,
    };
    let before: BTreeMap<String, String> =
        create::scaffold(&answers(project.enabled.clone(), &project.named))?
            .into_iter()
            .collect();
    let mut after = create::scaffold(&answers(after_picks.clone(), &after_named))?;
    // `--<module>.<option>=VALUE`: written into a module file this add
    // writes, and refused for one the project already has.
    crate::choices::set_options(
        &create::module_shapes(&answers(after_picks.clone(), &after_named))?,
        &mut after,
        &args.options,
        |path| !root.join(path).exists(),
    )?;

    ui.heading("add", said.join(", "));
    for line in &replaced {
        ui.note(format!("  {}", line.line()));
    }
    for line in &added {
        ui.note(format!("  {}", line.line()));
    }

    // Nothing is written until every file has been accounted for. A command
    // that half-adds a module leaves a project in a state neither `add` nor
    // a person can reason about.
    let mut writes: Vec<(PathBuf, String, &'static str)> = Vec::new();
    let mut refusals: Vec<Diagnostic> = Vec::new();
    let mut by_hand: Vec<(String, String)> = Vec::new();
    let mut shared: Vec<(String, String, String)> = Vec::new();

    let mut kept_deleted: Vec<&str> = Vec::new();
    let mut fresh_lock = String::new();
    // Unedited: the text brocanth.lock records, or what the installed
    // generator writes for the recorded modules.
    let unedited = |path: &str, current: &str| {
        crate::lock::unedited(
            old_lock.as_ref(),
            path,
            current,
            before.get(path).map(String::as_str),
        )
    };
    for (path, text) in &after {
        // Written last, from what this add does to the other files.
        if path == crate::lock::PATH {
            fresh_lock.clone_from(text);
            continue;
        }
        let full = root.join(path);
        let on_disk = std::fs::read_to_string(&full).ok();
        match owned::kind(path) {
            // The project's choices: written when missing, never rewritten,
            // so a choice is never lost and a later `add` never refuses on
            // one. Missing means the module is new here; `mod.rs` names the
            // file either way.
            Kind::Theirs if crate::choices::is_module_file(path) => {
                if on_disk.is_none() {
                    writes.push((full, text.clone(), "written"));
                }
            }
            // The admin's file from before `plugins::admin_panels`, as the
            // generator wrote it: rewritten, as an unedited file is.
            // Edited: the one new line is printed, and the add goes on. The
            // old file still works, with the analytics tab always on.
            Kind::Theirs
                if path == ADMIN_FILE
                    && on_disk.as_deref().is_some_and(|current| {
                        current != text && !current.contains(PANELS_CALL)
                    })
                    && text.contains(PANELS_CALL) =>
            {
                let current = on_disk.as_deref().unwrap_or_default();
                if unedited(path, current) || old_admin(text).iter().any(|old| old == current) {
                    writes.push((full, text.clone(), "rewritten"));
                } else {
                    by_hand.push((path.clone(), owned::diff(current, text)));
                }
            }
            // The admin's file from before the backoffice wire read its
            // configuration: rewritten when nobody edited it. Edited, the
            // lines to change are printed: the wire checks each call's row
            // scope against `configured` (docs/backoffice.md §8, S8), so
            // the project does not build until they are in.
            Kind::Theirs
                if path == ADMIN_FILE
                    && after_picks.contains(&"backoffice")
                    && text.contains(CONFIGURED_SEAM)
                    && on_disk.as_deref().is_some_and(|current| {
                        current != text
                            && current.contains(PANELS_CALL)
                            && !current.contains(CONFIGURED_SEAM)
                    }) =>
            {
                let current = on_disk.as_deref().unwrap_or_default();
                if unedited(path, current) || old_admin(text).iter().any(|old| old == current) {
                    writes.push((full, text.clone(), "rewritten"));
                } else {
                    by_hand.push((path.clone(), owned::diff(current, text)));
                }
            }
            // The superuser file when the standalone backoffice comes: an
            // unedited one is rewritten below, as any file of the
            // developer's. Edited, the lines to add are printed, and the
            // add goes on: the project builds without them, and the
            // standalone binary then reads nobody (docs/backoffice.md §8.9,
            // S19).
            Kind::Theirs
                if path == SUPERUSER_FILE
                    && adding.contains(&"backoffice-standalone")
                    && on_disk.as_deref().is_some_and(|current| {
                        current != text
                            && !unedited(path, current)
                            && !before
                                .get(path)
                                .is_some_and(|was| applied(current, was, text))
                    }) =>
            {
                let current = on_disk.as_deref().unwrap_or_default();
                by_hand.push((path.clone(), owned::diff(current, text)));
            }
            Kind::Owned => {
                // The lines below `owned::YOURS` are the developer's, and
                // they come along into the rewritten file.
                let text = &owned::keep_yours(path, on_disk.as_deref().unwrap_or(""), text);
                if let Some(current) = &on_disk {
                    match owned::unedited(current) {
                        Some(true) => {}
                        // The developer has already been shown what they
                        // are discarding, on the run that refused.
                        _ if args.force => {}
                        Some(false) => {
                            // Against what the generator last wrote, not
                            // against what it would write now: the reader
                            // is looking for their own edit, and mixing
                            // the new module into it hides the thing they
                            // have to decide about.
                            let was = before.get(path).unwrap_or(text);
                            refusals.push(edited(path, current, was));
                        }
                        None => refusals.push(unstamped(path)),
                    }
                }
                if on_disk.as_deref() != Some(text.as_str()) {
                    let what = if on_disk.is_some() {
                        "rewritten"
                    } else {
                        "written"
                    };
                    writes.push((full, text.clone(), what));
                }
            }
            Kind::Shared => match on_disk {
                Some(current) => shared.push((path.clone(), current, text.clone())),
                // A config file for an environment this project does not
                // have yet. Nothing of the developer's is in it, so it
                // arrives whole rather than a section at a time.
                None => writes.push((full, text.clone(), "written")),
            },
            Kind::Theirs => match (&on_disk, before.get(path)) {
                // The generator wrote it before this add, and it is gone:
                // the developer deleted it. A deleted example page is a
                // decision, and an add that brought it back would undo it.
                (None, Some(_)) => kept_deleted.push(path),
                (None, None) => writes.push((full, text.clone(), "written")),
                // Already what the generator writes: unchanged by this
                // module, or changed by hand to match it.
                (Some(current), _) if current == text => {}
                (Some(_), Some(was)) if was == text => {}
                // Byte for byte what the generator wrote: the text
                // brocanth.lock records, whichever brocanth wrote it, or
                // what this one writes for the modules recorded before
                // this add. Nobody has edited it, so rewriting it loses
                // nothing.
                // Kept by an earlier `brocanth remove`: the migrations are
                // the database's history and the `migrate` tool's list.
                // They are theirs, and this add writes around them, even
                // one that still holds what the generator wrote.
                (Some(_), None) if path.starts_with("migrations/") => {}
                (Some(current), _) if unedited(path, current) => {
                    writes.push((full, text.clone(), "rewritten"));
                }
                // Edited, and the developer has already made this module's
                // change in it, around their own lines.
                (Some(current), Some(was)) if applied(current, was, text) => {}
                (Some(_), was) => {
                    let was = was.cloned().unwrap_or_default();
                    if path == "src/app.rs" {
                        by_hand.push((path.clone(), owned::diff(&was, text)));
                    } else {
                        refusals.push(theirs(path, &was, text));
                    }
                }
            },
        }
    }

    // The two shared files, appended to. What a replaced provider put in
    // them (a crate feature, its keys in `[storage]`) is taken out first,
    // by the rule `remove` uses: a value the developer changed stops the
    // command.
    for (path, current, generated) in &shared {
        let was = before.get(path).map_or("", String::as_str);
        let stripped = if path == "Cargo.toml" {
            remove::strip_manifest(path, current, was, generated)
        } else {
            remove::strip_config(path, current, was, generated)
        };
        let stripped = match stripped {
            Ok(stripped) => stripped,
            Err(d) => {
                refusals.extend(d);
                continue;
            }
        };
        let merged = if path == "Cargo.toml" {
            merge_manifest(path, &stripped, generated)?
        } else {
            merge_config(path, &stripped, generated)?
        };
        let what = match (stripped != *current, merged != stripped) {
            (false, false) => continue,
            (false, true) => "appended to",
            (true, false) => "taken out of",
            (true, true) => "changed",
        };
        writes.push((root.join(path), merged, what));
    }

    // The files of a replaced provider, which the generator no longer
    // writes, by the rule `remove` uses: deleted while they hold what the
    // generator wrote, an edited module file kept, any other edit refused.
    let gone: Vec<&'static str> = replaced.iter().map(|r| r.key).collect();
    let mut deletes: Vec<PathBuf> = Vec::new();
    let mut kept: Vec<(String, String)> = Vec::new();
    let staying: std::collections::BTreeSet<&String> = after.iter().map(|(path, _)| path).collect();
    for (path, was) in before.iter().filter(|(path, _)| !staying.contains(path)) {
        let full = root.join(path);
        let Ok(current) = std::fs::read_to_string(&full) else {
            continue;
        };
        let locked = crate::lock::unedited(old_lock.as_ref(), path, &current, None);
        match remove::leaving(path, Some(was), &current, locked, args.force, &gone) {
            remove::Leaving::Delete => deletes.push(full),
            remove::Leaving::Keep(why) => kept.push((path.clone(), why)),
            remove::Leaving::Refuse(d) => refusals.extend(d),
        }
    }

    // An admin file somebody edited, with no `source`: the backoffice's
    // wire keeps its own copy of the admin's models (docs/backoffice.md §8,
    // S13), and the help line says how to add the function.
    let mut seam_help = false;
    if let Ok(admin) = std::fs::read_to_string(root.join(ADMIN_FILE)) {
        let kept_admin = !writes
            .iter()
            .any(|(full, _, _)| full == &root.join(ADMIN_FILE));
        if kept_admin && admin.contains("mod models;") && !admin.contains(SOURCE_SEAM) {
            let plugin = root.join(BACKOFFICE_FILE);
            let identity = admin.contains("as_identity(crate::plugins::rls::staff)");
            for (full, text, _) in &mut writes {
                if *full == plugin {
                    *text = brocanth_backoffice::scaffold::without_source_seam(text, identity);
                    seam_help = true;
                }
            }
        }
    }

    match crate::lock::after_command(
        &root,
        old_lock.as_ref(),
        &fresh_lock,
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
                .note("`add` regenerates the project and writes only what it owns"),
        );
        return Err(refusals);
    }

    let mut table = Table::new();
    for (full, text, what) in &writes {
        if let Some(parent) = full.parent() {
            std::fs::create_dir_all(parent).map_err(|e| write_error(parent, &e))?;
        }
        std::fs::write(full, text).map_err(|e| write_error(full, &e))?;
        let shown = full.strip_prefix(&root).unwrap_or(full);
        table.row(vec![
            Cell::styled(shown.display().to_string(), ACCENT),
            Cell::styled((*what).to_string(), DIM).right(),
        ]);
    }
    // Screens ejected before a `brocanth remove admin`, installed again.
    if adding.contains(&"admin") {
        for path in crate::commands::admin::rewire(&root)? {
            table.row(vec![
                Cell::styled(path, ACCENT),
                Cell::styled("ejected screens installed".to_string(), DIM).right(),
            ]);
        }
    }
    for full in &deletes {
        std::fs::remove_file(full).map_err(|e| write_error(full, &e))?;
        remove::prune(&root, full);
        table.row(vec![
            Cell::styled(remove::shown(&root, full), ACCENT),
            Cell::styled("deleted", DIM).right(),
        ]);
    }
    ui.table_note(&table);
    for (path, why) in &kept {
        ui.note(format!(
            "  {}",
            crate::ui::paint(DIM, format!("kept {path}: {why}"))
        ));
    }
    if !deletes.is_empty() && !gone.is_empty() {
        let back: Vec<String> = gone
            .iter()
            .map(|key| format!("`brocanth add {key}`"))
            .collect();
        ui.note(format!(
            "  {}",
            crate::ui::paint(
                DIM,
                format!(
                    "help: the replaced provider's files are deleted; {} brings them back",
                    back.join(", ")
                )
            )
        ));
    }
    if !kept_deleted.is_empty() {
        ui.note(format!(
            "  {}",
            crate::ui::paint(
                DIM,
                format!(
                    "not written again, because you deleted it: {}",
                    kept_deleted.join(", ")
                )
            )
        ));
    }

    if seam_help {
        ui.gap();
        ui.warn(format!(
            "{BACKOFFICE_FILE} keeps its own copy of the admin's models: {ADMIN_FILE} has no `source`"
        ));
        ui.note(format!(
            "  {}",
            crate::ui::paint(DIM, brocanth_backoffice::scaffold::SOURCE_SEAM_HELP)
        ));
    }
    for (path, patch) in &by_hand {
        ui.gap();
        ui.warn(format!("{path} is yours, and one line belongs in it"));
        let why = if path == ADMIN_FILE && patch.contains(CONFIGURED_SEAM) {
            "help: make `configured` pub(crate): the backoffice wire builds the admin's configuration to check each call's row scope"
        } else if path == ADMIN_FILE {
            "without it the tabs of other modules stay as they are, and src/modules/ does not reach them"
        } else if path == SUPERUSER_FILE {
            "help: add these lines to `staff` and the plugin: without them the standalone backoffice binary reads nobody's session, and every screen answers 403"
        } else {
            "a mount is a decision, so the generator does not make it"
        };
        ui.note(format!("  {}", crate::ui::paint(DIM, why)));
        ui.gap();
        for line in patch.lines() {
            let style = if line.starts_with('+') { ACCENT } else { DIM };
            ui.note(format!("    {}", crate::ui::paint(style, line)));
        }
    }

    ui.gap();
    let mut contents = Table::new().indent(4);
    for key in &after_picks {
        let style = if adding.contains(key) { ACCENT } else { DIM };
        contents.row(vec![
            Cell::styled(*key, style),
            Cell::styled(create::about(key).gist, DIM),
        ]);
    }
    ui.table_note(&contents);

    // `add` asks nobody, so what the modules now in the project recommend
    // is said here, as `create` says it after a run driven by flags.
    crate::questions::warn_wanted(ui, &after_picks);

    ui.gap();
    ui.done(format!(
        "{} {}",
        crate::ui::paint(crate::ui::PLAIN, "added"),
        crate::ui::paint(ACCENT, said.join(", "))
    ));
    // What a module still asks of the project after its files are in
    // (`Manifest::added`): a backfill, say.
    for key in &adding {
        if let Some(help) = create::about(key).added {
            ui.note(format!("  {}", crate::ui::paint(DIM, help)));
        }
    }
    ui.gap();
    let mut next = Table::new().indent(4);
    next.row(vec![
        Cell::styled("cargo build", STRONG),
        Cell::styled("the new dependency is fetched here", DIM),
    ]);
    ui.table_note(&next);
    Ok(ExitCode::SUCCESS)
}

// -- an admin file an older brocanth wrote ----------------------------------

/// The admin's own file.
pub(crate) const ADMIN_FILE: &str = "src/plugins/admin/mod.rs";

/// The admin's data source, as the backoffice wire serves it.
const SOURCE_SEAM: &str = "pub(crate) fn source(";

/// The backoffice's plugin file.
const BACKOFFICE_FILE: &str = "src/plugins/backoffice/mod.rs";

/// The superuser's plugin file: `staff` reads the member of staff the
/// standalone backoffice resolved (docs/backoffice.md §8.9, S19).
pub(crate) const SUPERUSER_FILE: &str = "src/plugins/superuser/mod.rs";

/// The admin's configuration, as the backoffice wire reads it.
const CONFIGURED_SEAM: &str = "pub(crate) fn configured(";

/// The line that reads the tabs of other modules into the admin, with the
/// late cells the tabs read their handles from.
const PANELS_CALL: &str = "crate::plugins::admin_panels(config, &mut late)";

/// `text`, the admin file as the generator writes it now, in the forms the
/// generator wrote before: before the tabs took late cells, and, before
/// `plugins::admin_panels`, with no tab and with the analytics tab without
/// a guard.
pub(crate) fn old_admin(text: &str) -> Vec<String> {
    use brocanth_admin::scaffold::{
        before_late, before_wire, LEGACY_ANALYTICS_PANEL, PANELS_BEFORE_LATE,
    };
    let late = before_late(text);
    vec![
        late.replace(PANELS_BEFORE_LATE, ""),
        late.replace(PANELS_BEFORE_LATE, LEGACY_ANALYTICS_PANEL),
        late,
        before_wire(text),
    ]
}

// -- what the project says about itself -------------------------------------

/// What `brocanth.toml` records.
#[derive(Debug)]
pub(crate) struct Record {
    pub(crate) name: String,
    pub(crate) title: String,
    /// `[modules] enabled`, without a provider that serves only named
    /// bindings: the `picks` of [`Answers`].
    pub(crate) enabled: Vec<&'static str>,
    /// `[named_bindings]`.
    pub(crate) named: Vec<crate::resolve::NamedBinding>,
    /// The backend a record from before the `ObjectStore` Kind lacked, now
    /// in `enabled`. `brocanth upgrade` records it; `add` and `remove`
    /// refuse until it has.
    pub(crate) upgraded: Option<&'static str>,
}

pub(crate) fn read_record(text: &str) -> Result<Record, Vec<Diagnostic>> {
    let doc: DocumentMut = text.parse().map_err(|e| {
        vec![Diagnostic::error("brocanth.toml", format!("{e}"))
            .at("brocanth.toml")
            .help("`brocanth add` writes this file; restore it from version control")]
    })?;
    let name = doc
        .get("project")
        .and_then(|p| p.get("name"))
        .and_then(|n| n.as_str())
        .ok_or_else(|| {
            vec![Diagnostic::error("brocanth.toml", "no `[project] name`")
                .at("brocanth.toml")
                .help("add `[project]` then `name = \"<package name>\"`, the name in Cargo.toml")]
        })?
        .to_string();

    let Some(listed) = doc
        .get("modules")
        .and_then(|m| m.get("enabled"))
        .and_then(|e| e.as_array())
    else {
        // A project scaffolded before the marker held the module list. The
        // list cannot be worked out from the source without a parser
        // guessing at a decision somebody already made, so it is asked for.
        return Err(vec![Diagnostic::error(
            "brocanth.toml",
            "this project has no `[modules] enabled` list",
        )
        .at("brocanth.toml")
        .note("it was scaffolded before `brocanth add` existed, so nothing recorded what it is made of")
        .help("add the list by hand -- `[modules]` then `enabled = [\"logging\", ..]` -- naming what `brocanth create` was asked for")]);
    };

    let mut enabled: Vec<&'static str> = Vec::new();
    let mut unknown = Vec::new();
    for value in listed.iter() {
        let Some(key) = value.as_str() else { continue };
        match create::all().into_iter().find(|k| *k == key) {
            Some(key) => enabled.push(key),
            None => unknown.push(key.to_string()),
        }
    }
    if !unknown.is_empty() {
        return Err(vec![Diagnostic::error(
            "brocanth.toml",
            format!(
                "no module in this brocanth is called {}",
                unknown.join(", ")
            ),
        )
        .at("brocanth.toml")
        .note("the project names a module this build of the command line does not have")
        .help(
            "install the brocanth that made this project, or the crate that module lives in",
        )]);
    }

    // A project from before the `ObjectStore` Kind keeps its backend.
    let upgraded = crate::resolve::upgrade_record(&mut enabled);

    let title = doc
        .get("project")
        .and_then(|p| p.get("title"))
        .and_then(|t| t.as_str())
        .map_or_else(|| crate::ui::title_case(&name), str::to_string);
    let named = read_named(&doc)?;
    // A provider in `[named_bindings]` that `[bindings]` does not record as
    // the default serves names only: it is not a pick.
    enabled.retain(|key| {
        !named.iter().any(|n| {
            n.provider == *key
                && doc
                    .get("bindings")
                    .and_then(|b| b.get(n.kind))
                    .and_then(|b| b.get("provider"))
                    .and_then(|p| p.as_str())
                    != Some(*key)
        })
    });
    Ok(Record {
        name,
        title,
        enabled,
        named,
        upgraded,
    })
}

/// `[named_bindings]`: `ObjectStore = { public = "storage-s3" }`, each
/// entry a named binding. Empty when the table is not there.
fn read_named(doc: &DocumentMut) -> Result<Vec<crate::resolve::NamedBinding>, Vec<Diagnostic>> {
    let wrong = |what: String| {
        vec![Diagnostic::error("brocanth.toml", what)
            .at("brocanth.toml")
            .help("`brocanth add` and `brocanth remove` write `[named_bindings]`; restore it from version control")]
    };
    let mut out = Vec::new();
    let Some(table) = doc.get("named_bindings").and_then(|t| t.as_table_like()) else {
        return Ok(out);
    };
    for (kind, names) in table.iter() {
        let Some(names) = names.as_table_like() else {
            return Err(wrong(format!(
                "`[named_bindings] {kind}` is not a table of names"
            )));
        };
        for (name, provider) in names.iter() {
            let Some(provider) = provider.as_str() else {
                return Err(wrong(format!(
                    "`[named_bindings] {kind}.{name}` is not a module key"
                )));
            };
            let Some(key) = create::all().into_iter().find(|k| *k == provider) else {
                return Err(wrong(format!(
                    "no module in this brocanth is called {provider}"
                )));
            };
            let Some(bound) = crate::resolve::named_kind(key).filter(|k| k.name == kind) else {
                return Err(wrong(format!("`{key}` binds no name under {kind}")));
            };
            out.push(crate::resolve::NamedBinding {
                kind: bound.name,
                name: name.to_string(),
                provider: key,
            });
        }
    }
    Ok(out)
}

/// `--brocanth-path`, read back out of the project's own manifest.
pub(crate) fn local_checkout(manifest: &DocumentMut) -> Option<String> {
    manifest
        .get("dependencies")?
        .get("brocanth")?
        .get("path")?
        .as_str()
        .map(str::to_string)
}

// -- the two files both sides write in --------------------------------------

/// The project's `Cargo.toml` with the new dependencies in it, and every
/// other byte where it was.
///
/// Key by key rather than table by table: the item is moved across with the
/// decoration it was generated with, so a dependency keeps the trailing
/// comment saying why it is there.
pub(crate) fn merge_manifest(
    path: &str,
    current: &str,
    generated: &str,
) -> Result<String, Vec<Diagnostic>> {
    let mut doc: DocumentMut = current.parse().map_err(|e| toml_error(path, &e))?;
    let want: DocumentMut = generated.parse().map_err(|e| toml_error(path, &e))?;

    if let Some(deps) = want.get("dependencies").and_then(Item::as_table) {
        let have = doc
            .entry("dependencies")
            .or_insert(Item::Table(Default::default()));
        if let Some(have) = have.as_table_mut() {
            for (key, item) in deps.iter() {
                if let Some(old) = have.get_mut(key) {
                    // The developer's spec stays: a `branch`, a `rev`, a
                    // version they pinned. Only a feature the new module
                    // needs is added to it.
                    add_features(old, item);
                    continue;
                }
                let item = same_source(have, item);
                have.insert(key, item);
            }
            // The receipt above `[dependencies]` names every capability the
            // project does *not* have, so a line of it goes stale the
            // moment that capability arrives. Only those lines go: the
            // developer may have written comments of their own around it.
            if let Some(fresh) = deps.decor().prefix().and_then(|p| p.as_str()) {
                let current = have
                    .decor()
                    .prefix()
                    .and_then(|p| p.as_str())
                    .unwrap_or("")
                    .to_string();
                have.decor_mut().set_prefix(receipt(&current, fresh));
            }
        }
    }

    // What a module's `build.rs` uses, and what its tests use. No receipt
    // here: the receipt is about `[dependencies]`.
    for table in ["build-dependencies", "dev-dependencies"] {
        let Some(deps) = want.get(table).and_then(Item::as_table) else {
            continue;
        };
        // A pinned brocanth source is pinned in `[dependencies]`.
        let pins = doc
            .get("dependencies")
            .and_then(Item::as_table)
            .cloned()
            .unwrap_or_default();
        let have = doc.entry(table).or_insert(Item::Table(Default::default()));
        if let Some(have) = have.as_table_mut() {
            for (key, item) in deps.iter() {
                if let Some(old) = have.get_mut(key) {
                    add_features(old, item);
                    continue;
                }
                have.insert(key, same_source(&pins, item));
            }
            // The order is the order of the modules that declare each
            // crate, first one first. A module that starts to declare a
            // crate another module already brought moves its line up in a
            // fresh generation, and an upgraded project must equal one.
            // Only a table that holds nothing but brocanth's lines is put
            // in that order: a developer's own lines keep where they are.
            if have.iter().all(|(key, _)| deps.contains_key(key)) {
                let at = |key: &str| deps.iter().position(|(k, _)| k == key);
                have.sort_values_by(|a, _, b, _| at(a.get()).cmp(&at(b.get())));
            }
        }
    }

    // `cargo run` with two binaries and no default cannot choose, so a
    // module that brings a second one brings this with it.
    if let Some(run) = want.get("package").and_then(|p| p.get("default-run")) {
        if let Some(package) = doc.get_mut("package").and_then(Item::as_table_mut) {
            if !package.contains_key("default-run") {
                package.insert("default-run", run.clone());
            }
        }
    }

    // A second compile target a module asked for.
    if let Some(bins) = want.get("bin").and_then(Item::as_array_of_tables) {
        let named = |doc: &DocumentMut, name: &str| {
            doc.get("bin")
                .and_then(Item::as_array_of_tables)
                .is_some_and(|all| {
                    all.iter()
                        .any(|t| t.get("name").and_then(|n| n.as_str()) == Some(name))
                })
        };
        for table in bins.iter() {
            let Some(name) = table.get("name").and_then(|n| n.as_str()) else {
                continue;
            };
            if named(&doc, name) {
                continue;
            }
            let entry = doc
                .entry("bin")
                .or_insert(Item::ArrayOfTables(toml_edit::ArrayOfTables::new()));
            if let Some(all) = entry.as_array_of_tables_mut() {
                all.push(table.clone());
            }
        }
    }
    Ok(doc.to_string())
}

/// The receipt in `current` with the lines `fresh` no longer has taken out,
/// and every other line, the developer's included, left where it was.
///
/// A receipt line is one in the block under `# Not here`, indented by
/// three spaces. Outside that block nothing is touched.
pub(crate) fn receipt(current: &str, fresh: &str) -> String {
    let mut out = String::with_capacity(current.len());
    let mut in_block = false;
    for line in current.split_inclusive('\n') {
        let bare = line.trim_end_matches(['\n', '\r']);
        if bare.starts_with("# Not here") {
            in_block = true;
        } else if in_block && bare.starts_with("#   ") {
            if !fresh.lines().any(|l| l == bare) {
                continue;
            }
        } else {
            in_block = false;
        }
        out.push_str(line);
    }
    out
}

/// Add to `old` every feature `new` asks for that it does not have.
pub(crate) fn add_features(old: &mut Item, new: &Item) {
    let Some(wanted) = new
        .as_table_like()
        .and_then(|t| t.get("features"))
        .and_then(Item::as_array)
    else {
        return;
    };
    let Some(old) = old.as_table_like_mut() else {
        return;
    };
    if old.get("features").is_none() {
        old.insert("features", toml_edit::value(toml_edit::Array::new()));
    }
    let Some(have) = old.get_mut("features").and_then(Item::as_array_mut) else {
        return;
    };
    for feature in wanted.iter() {
        let Some(name) = feature.as_str() else {
            continue;
        };
        if !have.iter().any(|f| f.as_str() == Some(name)) {
            have.push(name);
        }
    }
}

/// `item`, a new git dependency, from the same `branch`, `rev` or `tag` as
/// a dependency the project already takes from that repository.
///
/// Cargo treats one repository at two refs as two sources, so a new
/// brocanth crate from the default branch beside a `branch = "main"` core
/// is a second copy of the core, and the types do not meet.
fn same_source(deps: &toml_edit::Table, item: &Item) -> Item {
    let mut item = item.clone();
    let Some(url) = item
        .as_table_like()
        .and_then(|t| t.get("git"))
        .and_then(Item::as_str)
        .map(str::to_string)
    else {
        return item;
    };
    let Some(pinned) = deps.iter().find_map(|(_, dep)| {
        let dep = dep.as_table_like()?;
        (dep.get("git")?.as_str()? == url).then(|| {
            ["branch", "rev", "tag"]
                .into_iter()
                .filter_map(|key| {
                    dep.get(key)
                        .and_then(Item::as_value)
                        .map(|v| (key, v.clone()))
                })
                .collect::<Vec<_>>()
        })
    }) else {
        return item;
    };
    if let Some(inline) = item.as_inline_table_mut() {
        // Rebuilt in order, so the ref sits beside the `git` it qualifies.
        let mut out = toml_edit::InlineTable::new();
        for (key, value) in inline.iter() {
            out.insert(key, value.clone());
            if key == "git" {
                for (k, v) in &pinned {
                    out.insert(*k, v.clone().decorated(" ", ""));
                }
            }
        }
        *out.decor_mut() = inline.decor().clone();
        *inline = out;
    } else if let Some(table) = item.as_table_like_mut() {
        for (k, v) in pinned {
            table.insert(k, Item::Value(v));
        }
    }
    item
}

/// The project's `config/<env>.toml` with what the generator writes now
/// and the file lacks: new keys, and new sections.
///
/// Nothing the file holds is changed or moved: the developer has had a
/// chance to set the URL in it, and a generator that reset it to
/// `postgres://localhost/development` would be a generator nobody runs
/// twice. A key is never overwritten.
///
/// A key a section lacks goes into that section, with its comment, after
/// the key that comes before it in the generated file: `migrate` reaches
/// the `[storage]` a swap to `storage-db` leaves. A section or subsection
/// the file lacks is appended, so a named store's `[storage.<name>]`
/// arrives beside a `[storage]` that stays as it is.
///
/// A section is appended as text at the end of the file, after a blank
/// line. Inserted through the document instead, it lands before the
/// file's trailing comments, which belong to the section above it: the
/// new header would cut that section's comments in two.
pub(crate) fn merge_config(
    path: &str,
    current: &str,
    generated: &str,
) -> Result<String, Vec<Diagnostic>> {
    let mut doc: DocumentMut = current.parse().map_err(|e| toml_error(path, &e))?;
    let want: DocumentMut = generated.parse().map_err(|e| toml_error(path, &e))?;
    // Each section to append, as a document of one.
    let mut new: Vec<DocumentMut> = Vec::new();
    let headers = Headers::of(&want);
    let keys_added = merge_table(doc.as_table_mut(), want.as_table(), &[], &headers, &mut new);
    let mut out = if keys_added {
        doc.to_string()
    } else {
        current.to_string()
    };
    for one in new {
        let text = one.to_string();
        if !out.is_empty() {
            if !out.ends_with('\n') {
                out.push('\n');
            }
            if !out.ends_with("\n\n") {
                out.push('\n');
            }
        }
        out.push_str(text.trim_start_matches(['\n', '\r']));
    }
    // Still a document, and still holding every key it held.
    out.parse::<DocumentMut>()
        .map_err(|e| toml_error(path, &e))?;
    Ok(out)
}

/// Put into `have` each value of `want` it lacks, in `want`'s order around
/// the values it has, and push each table it lacks onto `new`, under the
/// implicit parents `at`. A table both hold is walked the same way.
/// Answers whether a value went in.
fn merge_table(
    have: &mut toml_edit::Table,
    want: &toml_edit::Table,
    at: &[&str],
    headers: &Headers,
    new: &mut Vec<DocumentMut>,
) -> bool {
    let mut missing: Vec<&str> = Vec::new();
    let mut added = false;
    for (key, item) in want.iter() {
        match (have.get_mut(key), item) {
            (None, Item::Value(_)) => missing.push(key),
            (None, _) => {
                let (mut name, mut section) = (key, item.clone());
                own_comments(&mut section);
                let after = headers.after(item);
                for parent in at.iter().rev() {
                    let mut table = toml_edit::Table::new();
                    table.set_implicit(true);
                    table.insert(name, section);
                    (name, section) = (parent, Item::Table(table));
                }
                let mut one = DocumentMut::new();
                one.insert(name, section);
                one.set_trailing(after);
                new.push(one);
            }
            (Some(Item::Table(sub)), Item::Table(want_sub)) => {
                let mut path = at.to_vec();
                path.push(key);
                added |= merge_table(sub, want_sub, &path, headers, new);
            }
            (Some(_), _) => {}
        }
    }
    if missing.is_empty() {
        return added;
    }
    // The values in their new order: the file's, each missing one after
    // the nearest value before it in `want` that the file has.
    let order: Vec<&str> = want.iter().map(|(k, _)| k).collect();
    let mut values: Vec<(toml_edit::Key, Item)> = Vec::new();
    let held: Vec<String> = have
        .iter()
        .filter(|(_, item)| item.is_value())
        .map(|(k, _)| k.to_string())
        .collect();
    for key in &held {
        if let Some(entry) = have.remove_entry(key) {
            values.push(entry);
        }
    }
    for key in missing {
        let index = order.iter().position(|k| *k == key).unwrap_or(0);
        let after = order[..index]
            .iter()
            .rev()
            .find_map(|prev| values.iter().position(|(k, _)| k.get() == *prev));
        let before = order[index + 1..]
            .iter()
            .find_map(|next| values.iter().position(|(k, _)| k.get() == *next));
        let at = match (after, before) {
            (Some(i), _) => i + 1,
            (None, Some(i)) => i,
            (None, None) => values.len(),
        };
        let (k, item) = want.get_key_value(key).expect("a key of want");
        values.insert(at, (k.clone(), item.clone()));
    }
    // Values render before subtables whatever the map's order, so the
    // subtables can stay where they are.
    let rest: Vec<(toml_edit::Key, Item)> = have
        .iter()
        .map(|(k, _)| k.to_string())
        .collect::<Vec<_>>()
        .iter()
        .filter_map(|k| have.remove_entry(k))
        .collect();
    for (k, item) in values.into_iter().chain(rest) {
        have.insert_formatted(&k, item);
    }
    true
}

/// The comments around the section headers of a config file.
///
/// toml_edit puts every comment between the last value of one section and
/// the header of the next into the header's prefix. The paragraph right
/// above the header is the next section's own; the lines up to the last
/// blank line before it belong to the section above: its commented-out
/// keys (`# report_uri = ...` at the end of `[security_headers.csp]`).
/// After the last section they are the document's trailing text. `add`
/// and `remove` move a section with its own comments on both sides, and
/// leave its neighbours' where they are.
pub(crate) struct Headers {
    /// Each table header, in the file's order: its position and its prefix.
    list: Vec<(isize, String)>,
    trailing: String,
}

impl Headers {
    pub(crate) fn of(doc: &DocumentMut) -> Self {
        let mut list = Vec::new();
        headers_of(doc.as_table(), &mut list);
        list.sort_by_key(|(position, _)| *position);
        Self {
            list,
            trailing: doc.trailing().as_str().unwrap_or_default().to_string(),
        }
    }

    /// The comments at the end of the section `item`, after its last
    /// subsection: above the next header, or the document's trailing text.
    pub(crate) fn after(&self, item: &Item) -> String {
        let Some(last) = header_positions(item).into_iter().max() else {
            return String::new();
        };
        match self.list.iter().find(|(position, _)| *position > last) {
            Some((_, prefix)) => without_last_blank(split_prefix(prefix).0),
            None => self.trailing.clone(),
        }
    }

    /// Each header, in the file's order: its position and its prefix.
    pub(crate) fn list(&self) -> &[(isize, String)] {
        &self.list
    }
}

/// The position of each header in the section `item`: its own and its
/// subsections'.
pub(crate) fn header_positions(item: &Item) -> Vec<isize> {
    let mut wrapper = toml_edit::Table::new();
    wrapper.insert("item", item.clone());
    let mut out = Vec::new();
    headers_of(&wrapper, &mut out);
    out.into_iter().map(|(position, _)| position).collect()
}

/// Each header under `table`, with its position and prefix. An implicit
/// table has no header of its own.
fn headers_of(table: &toml_edit::Table, out: &mut Vec<(isize, String)>) {
    for (_, item) in table.iter() {
        let subs: Vec<&toml_edit::Table> = match item {
            Item::Table(sub) => vec![sub],
            Item::ArrayOfTables(array) => array.iter().collect(),
            _ => continue,
        };
        for sub in subs {
            if let (false, Some(position)) = (sub.is_implicit(), sub.position()) {
                let prefix = sub.decor().prefix().and_then(|p| p.as_str());
                out.push((position, prefix.unwrap_or_default().to_string()));
            }
            headers_of(sub, out);
        }
    }
}

/// The decor of the header at `position` under `table`.
pub(crate) fn header_decor(
    table: &mut toml_edit::Table,
    position: isize,
) -> Option<&mut toml_edit::Decor> {
    for (_, item) in table.iter_mut() {
        let subs: Vec<&mut toml_edit::Table> = match item {
            Item::Table(sub) => vec![sub],
            Item::ArrayOfTables(array) => array.iter_mut().collect(),
            _ => continue,
        };
        for sub in subs {
            if !sub.is_implicit() && sub.position() == Some(position) {
                return Some(sub.decor_mut());
            }
            if let Some(decor) = header_decor(sub, position) {
                return Some(decor);
            }
        }
    }
    None
}

/// A header's prefix cut in two: the lines up to and with the last blank
/// line (the section above's), and the paragraph after it (its own).
pub(crate) fn split_prefix(prefix: &str) -> (&str, &str) {
    let mut cut = 0;
    let mut at = 0;
    for line in prefix.split_inclusive('\n') {
        at += line.len();
        if line.trim().is_empty() {
            cut = at;
        }
    }
    prefix.split_at(cut)
}

/// `text` without its last line when that line is blank: the comments at
/// the end of a section, without the blank line before the next header.
pub(crate) fn without_last_blank(text: &str) -> String {
    match text.strip_suffix('\n') {
        Some(rest) if rest.is_empty() || rest.ends_with('\n') => rest.to_string(),
        _ => text.to_string(),
    }
}

/// Keep, above a section's header, only its own comments (see
/// [`Headers`]). Those of the section above are in the file already:
/// copied with the new section, they were written twice.
fn own_comments(section: &mut Item) {
    let decor = match section {
        Item::Table(table) => table.decor_mut(),
        Item::ArrayOfTables(array) => match array.get_mut(0) {
            Some(table) => table.decor_mut(),
            None => return,
        },
        _ => return,
    };
    let Some(prefix) = decor.prefix().and_then(|p| p.as_str()) else {
        return;
    };
    let own = split_prefix(prefix).1.to_string();
    decor.set_prefix(own);
}

// -- the refusals -----------------------------------------------------------

pub(crate) fn edited(path: &str, current: &str, was: &str) -> Diagnostic {
    let body = owned::unstamp(current).map_or_else(|| current.to_string(), |(body, _)| body);
    let was = owned::unstamp(was).map_or_else(|| was.to_string(), |(body, _)| body);
    let help = if path == "src/commands/mod.rs" {
        format!(
            "move your `pub mod` lines below the line `{}`, at the end of the file; `add` keeps them there",
            owned::YOURS
        )
    } else {
        "move the edit into a file of your own, or pass --force to discard it".to_string()
    };
    Diagnostic::error("edited", format!("{path} has been edited"))
        .at(path)
        .note("`brocanth add` rewrites this file, and the edit would go with it")
        .note(owned::diff(&was, &body))
        .help(help)
}

pub(crate) fn unstamped(path: &str) -> Diagnostic {
    Diagnostic::error("no digest", format!("{path} carries no digest"))
        .at(path)
        .note("`brocanth add` rewrites this file and cannot tell whether anybody changed it")
        .help("check it reads the way brocanth wrote it, then pass --force")
}

/// Whether an edited file already holds the change from `was` to `now`:
/// every line the generator adds is in it, and no line it removes is.
///
/// Lines, not a patch: the developer applied the change by hand, around
/// lines of their own, so its position is theirs to choose.
pub(crate) fn applied(current: &str, was: &str, now: &str) -> bool {
    let has = |text: &str, line: &str| text.lines().any(|l| l == line);
    now.lines()
        .filter(|line| !has(was, line))
        .all(|line| has(current, line))
        && was
            .lines()
            .filter(|line| !has(now, line) && !line.trim().is_empty())
            .all(|line| !has(current, line))
}

fn theirs(path: &str, was: &str, now: &str) -> Diagnostic {
    Diagnostic::error(
        "yours",
        format!("{path} would have to change, and it is yours"),
    )
    .at(path)
    .note("you have edited it, and `brocanth add` never rewrites an edit of yours")
    .note(owned::diff(was, now))
    .help("make this change by hand, keeping your own lines, and run the command again")
}

pub(crate) fn toml_error(path: &str, e: &toml_edit::TomlError) -> Vec<Diagnostic> {
    vec![Diagnostic::error("toml", format!("{e}")).at(path.to_string())]
}

pub(crate) fn read_error(path: &Path, e: &std::io::Error) -> Vec<Diagnostic> {
    vec![Diagnostic::error("read", format!("{e}")).at(path.display().to_string())]
}

pub(crate) fn write_error(path: &Path, e: &std::io::Error) -> Vec<Diagnostic> {
    vec![Diagnostic::error("write", format!("{e}"))
        .at(path.display().to_string())
        .help("check that the directory exists and that you can write to it")]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A key a section lacks goes in after the key before it in the
    /// generated file, with its comment. A key the file has keeps its
    /// value and its comment, and a key of the developer's stays.
    #[test]
    fn a_missing_key_goes_into_its_section_and_nothing_is_overwritten() {
        let current =
            "[storage]\n# mine\nsecret = \"set by me\"\nextra = 1 # mine too\n\n# The end.\n";
        let generated = "[storage]\n# Create the tables.\nmigrate = true\n# Signs tokens.\nsecret = \"default\"\n# Seconds.\ntoken_ttl = 120\n";
        let merged = merge_config("c.toml", current, generated).expect("merges");
        assert_eq!(
            merged,
            "[storage]\n# Create the tables.\nmigrate = true\n# mine\nsecret = \"set by me\"\n# Seconds.\ntoken_ttl = 120\nextra = 1 # mine too\n\n# The end.\n"
        );
        // Again: nothing to add, so not a byte changes.
        assert_eq!(merge_config("c.toml", &merged, generated).unwrap(), merged);
    }

    /// A section comes with the comments at its end and its own paragraph
    /// above its header, and without the comments of the section above,
    /// which the file holds already: `add` wrote those twice, and `remove`
    /// took them out with the section below them. Both ways, the file is
    /// what `create` writes, byte for byte.
    #[test]
    fn a_section_comes_and_goes_with_its_own_comments_only() {
        let a = "[a]\nx = 1\n# A key of a.\n# y = 2\n";
        let b = "\n# The section b.\n[b]\nz = 3\n# A key of b.\n# w = 4\n";
        let c = "\n[c]\nv = 5\n";
        for (before, after) in [
            // The new section last.
            (a.to_string(), format!("{a}{b}")),
            // The new section between two.
            (format!("{a}{c}"), format!("{a}{b}{c}")),
        ] {
            let added = merge_config("c.toml", &before, &after).expect("merges");
            if before.ends_with(c) {
                // `add` appends: the new section goes last.
                assert_eq!(added, format!("{a}{c}{b}"));
            } else {
                assert_eq!(added, after);
            }
            for have in [added, after.clone()] {
                let removed =
                    crate::commands::remove::strip_config("c.toml", &have, &after, &before)
                        .expect("strips");
                assert_eq!(removed, before, "from:\n{have}");
            }
        }
    }

    fn ui() -> Ui {
        Ui::new(crate::ui::Face::Plain, true, false)
    }

    /// A project on disk, made the way `brocanth create` makes one.
    fn project(name: &str, picks: &[&'static str]) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "brocanth-add-{}-{name}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let answers = Answers {
            name: name.to_string(),
            title: crate::ui::title_case(name),
            picks: picks.to_vec(),
            local: None,
            git: false,
            named: Vec::new(),
        };
        for (path, text) in create::scaffold(&answers).expect("the modules agree") {
            let full = root.join(&path);
            std::fs::create_dir_all(full.parent().expect("a directory")).expect("mkdir");
            std::fs::write(&full, text).expect("write");
        }
        root
    }

    fn add(root: &Path, module: &str, force: bool) -> Outcome {
        run(
            &ui(),
            Some(root),
            AddArgs {
                modules: vec![module.to_string()],
                force,
                questions: false,
                json: false,
                options: Vec::new(),
            },
        )
    }

    fn read(root: &Path, path: &str) -> String {
        std::fs::read_to_string(root.join(path)).unwrap_or_default()
    }

    /// Whether the manifest *depends* on a crate. Not whether it mentions
    /// one: the receipt above `[dependencies]` names every crate the
    /// project does not have, which is the point of it.
    fn depends_on(root: &Path, name: &str) -> bool {
        read(root, "Cargo.toml")
            .lines()
            .any(|line| line.starts_with(&format!("{name} = ")))
    }

    #[test]
    fn adding_a_module_writes_what_creating_with_it_would_have_written() {
        // The claim the whole command rests on: one generator, and `add` is
        // the same generator with one more entry on the list. Checked file
        // by file against a project `create` made with both modules, which
        // is the thing a developer would otherwise do by hand.
        let root = project("worky", &["logging", "config"]);
        add(&root, "cache", false).expect("cache goes in");

        // The cache requires the pool, so `db` came with it.
        let both = Answers {
            name: "worky".to_string(),
            title: "Worky".to_string(),
            picks: vec!["logging", "config", "db", "cache"],
            local: None,
            git: false,
            named: Vec::new(),
        };
        for (path, want) in create::scaffold(&both).expect("the modules agree") {
            // `Cargo.toml` and the config are appended to rather than
            // rewritten, so they hold the same facts in a different order.
            // Every other file is byte for byte what `create` would write.
            if owned::kind(&path) == Kind::Shared {
                continue;
            }
            assert_eq!(read(&root, &path), want, "{path}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_appended_manifest_holds_the_new_crate_and_nothing_else_moved() {
        let root = project("worky", &["logging", "config"]);
        let before = read(&root, "Cargo.toml");
        add(&root, "cache", false).expect("cache goes in");
        let after = read(&root, "Cargo.toml");

        assert!(depends_on(&root, "brocanth-cache"), "{after}");
        // Every line the manifest had is still there, except the receipt's
        // own lines about the cache and the pool it requires being absent --
        // the lines that stopped being true.
        for line in before.lines() {
            if line.contains("brocanth-cache") || line.contains("brocanth-db") {
                continue;
            }
            assert!(after.contains(line), "{line:?} went missing:\n{after}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_config_section_the_developer_has_already_set_is_left_alone() {
        let root = project("worky", &["logging", "config"]);
        let path = root.join("config/development.toml");
        let edited = read(&root, "config/development.toml").replace("debug", "warn");
        std::fs::write(&path, &edited).expect("write");

        add(&root, "cache", false).expect("cache goes in");
        let after = read(&root, "config/development.toml");
        assert!(after.contains("level = \"warn\""), "{after}");
        assert!(after.contains("[cache]"), "{after}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_edited_generated_file_stops_the_command_and_nothing_is_written() {
        let root = project("worky", &["logging", "config"]);
        let path = root.join("src/plugins/mod.rs");
        let edited = format!("{}pub mod mine;\n", read(&root, "src/plugins/mod.rs"));
        std::fs::write(&path, &edited).expect("write");

        let refused = add(&root, "cache", false).expect_err("the edit is in the way");
        let said = refused
            .iter()
            .map(crate::ui::Diagnostic::render)
            .collect::<String>();
        assert!(said.contains("has been edited"), "{said}");
        assert!(
            said.contains("pub mod mine"),
            "the edit is not shown: {said}"
        );
        // Nothing at all: not the plugin file, not the manifest.
        assert_eq!(read(&root, "src/plugins/mod.rs"), edited);
        assert!(!root.join("src/plugins/cache").exists());
        assert!(!depends_on(&root, "brocanth-cache"));

        add(&root, "cache", true).expect("--force discards it");
        assert!(!read(&root, "src/plugins/mod.rs").contains("pub mod mine"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_module_that_would_rewrite_a_file_of_the_developers_is_refused() {
        // `config` changes whether every *other* plugin's settings struct
        // derives `Deserialize`, and those structs are in files that
        // belong to the developer. Once the developer has edited one, the
        // command says which, and shows the change it would have made.
        let root = project("worky", &["logging"]);
        let logging = root.join("src/plugins/logging/mod.rs");
        let edited = format!("{}// mine\n", read(&root, "src/plugins/logging/mod.rs"));
        std::fs::write(&logging, &edited).expect("write");
        let refused = add(&root, "config", false).expect_err("logging would have to change");
        let said = refused
            .iter()
            .map(crate::ui::Diagnostic::render)
            .collect::<String>();
        assert!(said.contains("src/plugins/logging/mod.rs"), "{said}");
        assert!(said.contains("serde::Deserialize"), "{said}");
        assert!(!depends_on(&root, "brocanth-config"));
        assert_eq!(read(&root, "src/plugins/logging/mod.rs"), edited);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn config_goes_into_a_project_whose_plugins_are_as_created() {
        // The same change as above, into files nobody has touched: the
        // generator wrote them, so it may write them again.
        let root = project("worky", &["logging"]);
        if let Err(e) = add(&root, "config", false) {
            panic!("{}", said(&e));
        }
        assert!(read(&root, "src/plugins/logging/mod.rs").contains("serde::Deserialize"));
        assert!(depends_on(&root, "brocanth-config"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_project_with_no_recorded_module_list_is_asked_rather_than_guessed_at() {
        let older = "[project]\nname = \"worky\"\n";
        let refused = read_record(older).expect_err("nothing says what it is made of");
        let said = refused[0].render();
        assert!(said.contains("[modules] enabled"), "{said}");
    }

    #[test]
    fn the_record_reads_the_list_back_in_the_registry_s_own_words() {
        let text = "[project]\nname = \"worky\"\ntitle = \"Worky\"\n\
                    \n[modules]\nenabled = [\"config\", \"logging\"]\n";
        let record = read_record(text).expect("a module list");
        assert_eq!(record.name, "worky");
        assert_eq!(record.title, "Worky");
        assert_eq!(record.enabled, ["config", "logging"]);
    }

    #[test]
    fn a_module_this_build_does_not_have_is_named_rather_than_skipped() {
        let text = "[project]\nname = \"worky\"\n\
                    \n[modules]\nenabled = [\"logging\", \"stripe\"]\n";
        let refused = read_record(text).expect_err("`stripe` is nobody's module here");
        let said = refused[0].render();
        assert!(said.contains("stripe"), "{said}");
    }

    /// A project, a module added to it, and cargo.
    ///
    /// Ignored because it runs cargo and wants the registry. It is the test
    /// that matters most all the same -- green tests that bypass the
    /// production path are not evidence -- so it is a command rather than a
    /// paragraph: `cargo test -p brocanth-cli -- --ignored`.
    #[test]
    #[ignore = "runs cargo build over a generated application"]
    fn a_project_with_a_module_added_to_it_compiles() {
        let crates = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("crates/");
        let brocanth = crates
            .join("brocanth")
            .canonicalize()
            .expect("the framework is beside the cli");
        let root = std::env::temp_dir().join(format!("brocanth-add-build-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let answers = Answers {
            name: "added".to_string(),
            title: "Added".to_string(),
            picks: vec!["logging", "config", "commands"],
            local: Some(brocanth.display().to_string()),
            git: false,
            named: Vec::new(),
        };
        for (path, text) in create::scaffold(&answers).expect("the modules agree") {
            let full = root.join(&path);
            std::fs::create_dir_all(full.parent().expect("a directory")).expect("mkdir");
            std::fs::write(&full, text).expect("write");
        }
        add(&root, "sessions", false).expect("sessions goes in");

        let out =
            std::process::Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
                .arg("build")
                .current_dir(&root)
                .output()
                .expect("run cargo");
        assert!(
            out.status.success(),
            "the project did not compile after `add`:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn adding_a_module_that_is_already_there_changes_nothing() {
        let root = project("worky", &["logging", "config"]);
        let before = read(&root, "brocanth.toml");
        add(&root, "logging", false).expect("already there is not an error");
        assert_eq!(read(&root, "brocanth.toml"), before);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// What `create` makes when nobody answers a question.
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

    fn said(diagnostics: &[Diagnostic]) -> String {
        diagnostics.iter().map(Diagnostic::render).collect()
    }

    /// What `create` would have written with these modules, for every file
    /// `add` writes whole: the shared files are appended to instead, so
    /// they hold the same facts in another order.
    fn as_created(name: &str, picks: &[&'static str]) -> Vec<(String, String)> {
        let answers = Answers {
            name: name.to_string(),
            title: crate::ui::title_case(name),
            picks: create::all()
                .into_iter()
                .filter(|key| picks.contains(key))
                .collect(),
            local: None,
            git: false,
            named: Vec::new(),
        };
        create::scaffold(&answers)
            .expect("the modules agree")
            .into_iter()
            .filter(|(path, _)| owned::kind(path) != Kind::Shared)
            .collect()
    }

    fn with(picks: &[&'static str], more: &'static str) -> Vec<&'static str> {
        let mut all = picks.to_vec();
        all.push(more);
        all
    }

    #[test]
    fn a_page_module_goes_into_a_project_whose_pages_are_as_created() {
        // `src/pages/mod.rs` is the developer's, but nobody has touched it:
        // it holds what the generator wrote. Rewriting it loses nothing.
        for module in ["admin", "openapi", "resource"] {
            let name = format!("pages{module}");
            let root = project(&name, DEFAULT);
            if let Err(e) = add(&root, module, false) {
                panic!("{module}: {}", said(&e));
            }
            for (path, want) in as_created(&name, &with(DEFAULT, module)) {
                assert_eq!(read(&root, &path), want, "{module}: {path}");
            }
            let _ = std::fs::remove_dir_all(&root);
        }
    }

    #[test]
    fn jobs_goes_into_a_default_project_and_the_workflow_follows() {
        let root = project("queue", DEFAULT);
        if let Err(e) = add(&root, "jobs", false) {
            panic!("{}", said(&e));
        }
        // The queue requires the pool, so `add` brings `db` too.
        let picks = with(&with(DEFAULT, "jobs"), "db");
        assert!(read(&root, "brocanth.toml")
            .contains("PgPool = { provider = \"db\", why = \"jobs requires PgPool\" }"));
        for (path, want) in as_created("queue", &picks) {
            assert_eq!(read(&root, &path), want, "{path}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn adding_a_module_reapplies_what_the_others_adapt_to() {
        // `admin` adapts to `commands`: with both, the project gets an
        // `admin eject` subcommand. Adding `commands` later writes it, as
        // `create` with both would have.
        let root = project("later", &["config", "admin"]);
        if let Err(e) = add(&root, "commands", false) {
            panic!("{}", said(&e));
        }
        assert!(root.join("src/commands/admin.rs").exists());
        for (path, want) in as_created("later", &["config", "admin", "commands"]) {
            assert_eq!(read(&root, &path), want, "{path}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_edited_file_of_the_developers_stops_the_add_until_the_change_is_made() {
        let root = project("touched", DEFAULT);
        let pages = root.join("src/pages/mod.rs");
        let edited = format!("{}// mine\n", read(&root, "src/pages/mod.rs"));
        std::fs::write(&pages, &edited).expect("write");

        let refused = said(&add(&root, "admin", false).expect_err("the edit is in the way"));
        assert!(refused.contains("src/pages/mod.rs"), "{refused}");
        assert!(refused.contains("help:"), "{refused}");
        assert_eq!(read(&root, "src/pages/mod.rs"), edited, "an edit was lost");
        assert!(!root.join("src/plugins/admin").exists(), "half an add");

        // The developer makes the change the refusal showed, keeps their
        // own line, and runs the command again.
        let want = as_created("touched", &with(DEFAULT, "admin"))
            .into_iter()
            .find(|(path, _)| path == "src/pages/mod.rs")
            .expect("the pages module")
            .1;
        std::fs::write(&pages, format!("{want}// mine\n")).expect("write");
        if let Err(e) = add(&root, "admin", false) {
            panic!("the change is in place: {}", said(&e));
        }
        assert!(read(&root, "src/pages/mod.rs").ends_with("// mine\n"));
        let _ = std::fs::remove_dir_all(&root);
    }

    fn add_many(root: &Path, modules: &[&str]) -> Outcome {
        run(
            &ui(),
            Some(root),
            AddArgs {
                modules: modules.iter().map(|m| (*m).to_string()).collect(),
                force: false,
                questions: false,
                json: false,
                options: Vec::new(),
            },
        )
    }

    /// The service that found these: a real one, made without observability.
    const SERVICE: &[&str] = &["config", "db", "middleware", "commands"];

    #[test]
    fn a_command_of_the_developers_survives_an_add_that_rewrites_the_list() {
        // AGENTS.md says a command is a file and a `pub mod` line. The line
        // goes below the marker, and `admin` then rewrites the list above
        // it to add its own `admin eject`.
        let root = project("orgs", SERVICE);
        let path = root.join("src/commands/mod.rs");
        let text = read(&root, "src/commands/mod.rs");
        assert!(text.ends_with(&format!("{}\n", owned::YOURS)), "{text}");
        std::fs::write(&path, format!("{text}pub mod orgs;\n")).expect("write");

        if let Err(e) = add(&root, "admin", false) {
            panic!("{}", said(&e));
        }
        let after = read(&root, "src/commands/mod.rs");
        assert!(after.contains("pub mod admin;"), "{after}");
        assert!(after.ends_with("pub mod orgs;\n"), "{after}");
        assert_eq!(owned::unedited(&after), Some(true), "{after}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_edit_above_the_marker_names_the_place_for_a_command() {
        let root = project("orgsabove", SERVICE);
        let path = root.join("src/commands/mod.rs");
        let text = read(&root, "src/commands/mod.rs")
            .replace("pub mod serve;", "pub mod orgs;\npub mod serve;");
        std::fs::write(&path, &text).expect("write");
        let refused = said(&add(&root, "admin", false).expect_err("an edit above the line"));
        assert!(refused.contains("below the line"), "{refused}");
        assert_eq!(read(&root, "src/commands/mod.rs"), text);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_page_the_developer_deleted_is_not_written_back() {
        let root = project("pruned", SERVICE);
        std::fs::remove_file(root.join("src/pages/about.rs")).expect("rm");
        std::fs::remove_file(root.join("src/pages/users/[id].rs")).expect("rm");

        if let Err(e) = add_many(&root, &["observability", "observability-logs"]) {
            panic!("{}", said(&e));
        }
        assert!(!root.join("src/pages/about.rs").exists(), "about came back");
        assert!(
            !root.join("src/pages/users/[id].rs").exists(),
            "a user page came back"
        );
        // The new module's own files still arrive.
        assert!(root.join("src/plugins/observability/mod.rs").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn dev_dependencies_take_the_generated_order_unless_the_developer_added_one() {
        let generated = "[dev-dependencies]\nb = \"1\"  # now first\na = \"1\"  # a\n";
        let merged = merge_manifest(
            "Cargo.toml",
            "[dev-dependencies]\na = \"1\"  # a\nb = \"1\"  # was second\n",
            generated,
        )
        .expect("a manifest");
        assert_eq!(
            merged,
            "[dev-dependencies]\nb = \"1\"  # was second\na = \"1\"  # a\n"
        );
        let theirs = "[dev-dependencies]\na = \"1\"\nmine = \"1\"\nb = \"1\"\n";
        let merged = merge_manifest("Cargo.toml", theirs, generated).expect("a manifest");
        assert_eq!(merged, theirs, "a developer's table keeps its order");
    }

    #[test]
    fn the_manifest_keeps_the_developers_comments_and_git_branch() {
        let root = project("pinned", SERVICE);
        let manifest = read(&root, "Cargo.toml")
            .replace(
                "\"https://github.com/DHHwasRight/brocanth.git\"",
                "\"https://github.com/DHHwasRight/brocanth.git\", branch = \"main\"",
            )
            .replace(
                "[dependencies]\n",
                "# Mine: pinned to main until brocanth tags a release.\n[dependencies]\n",
            )
            .replace("[package]\n", "# Mine: the package.\n[package]\n");
        let manifest = format!("{manifest}# Mine: at the end.\n");
        std::fs::write(root.join("Cargo.toml"), &manifest).expect("write");

        if let Err(e) = add_many(&root, &["observability", "observability-logs"]) {
            panic!("{}", said(&e));
        }
        let after = read(&root, "Cargo.toml");
        for mine in [
            "# Mine: pinned to main until brocanth tags a release.\n[dependencies]\n",
            "# Mine: the package.\n[package]\n",
            "# Mine: at the end.\n",
        ] {
            assert!(after.contains(mine), "{mine:?} went missing:\n{after}");
        }
        let observe = after
            .lines()
            .find(|l| l.starts_with("brocanth-observe = "))
            .unwrap_or_else(|| panic!("no brocanth-observe:\n{after}"));
        assert!(observe.contains("branch = \"main\""), "{observe}");
        assert!(observe.contains("\"logs\""), "{observe}");
        // The core keeps its own spec, untouched.
        assert!(
            after.contains("brocanth = { git = \"https://github.com/DHHwasRight/brocanth.git\", branch = \"main\" }"),
            "{after}"
        );
        // The receipt line about the module that arrived is gone.
        assert!(!after.contains("#   brocanth-observe"), "{after}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_feature_a_new_child_needs_is_added_to_the_dependency_already_there() {
        let root = project(
            "featured",
            &["config", "observability", "observability-health"],
        );
        if let Err(e) = add(&root, "observability-logs", false) {
            panic!("{}", said(&e));
        }
        let observe = read(&root, "Cargo.toml")
            .lines()
            .find(|l| l.starts_with("brocanth-observe = "))
            .map(str::to_string)
            .expect("brocanth-observe");
        assert!(observe.contains("\"logs\""), "{observe}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_new_config_section_goes_after_the_last_sections_comments() {
        let root = project("notes", SERVICE);
        let path = root.join("config/development.toml");
        let before = format!(
            "{}# Mine: about the last section.\n# permissions = \"later\"\n",
            read(&root, "config/development.toml")
        );
        std::fs::write(&path, &before).expect("write");

        if let Err(e) = add_many(&root, &["observability", "observability-logs"]) {
            panic!("{}", said(&e));
        }
        let after = read(&root, "config/development.toml");
        assert!(after.starts_with(&before), "the file above moved:\n{after}");
        assert!(
            after[before.len()..]
                .trim_start()
                .starts_with("[observability]"),
            "{after}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
