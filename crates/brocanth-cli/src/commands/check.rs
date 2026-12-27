//! `brocanth check` and `brocanth check --deploy` -- what is wrong before it
//! is live.
//!
//! Django's `check --deploy` (D23), in two halves, each where its knowledge
//! is:
//!
//! * **The module checks run here.** `check/recommended`: a module in
//!   `brocanth.toml` recommends one the project lacks. Only this tool holds
//!   every module's manifest, so only it can say so. It reads
//!   `brocanth.toml` as text and nothing else. `check/module-version`: the
//!   installed CLI writes a module, or the core, at another revision than
//!   the one `brocanth.toml` records (`docs/module-versions.md`).
//!   `check/upgrade-pending`: `brocanth.lock` holds manual steps of an
//!   upgrade nobody marked done. `check/module-files`: a module
//!   without its file in `src/modules/`, or a `src/flags.rs` from before
//!   those files. The values in the module files are the project's own
//!   check (`docs/module-config.md`, section 3.3): a bad flag name stops
//!   every command of the binary, `check` included, because each one
//!   builds the flags. `deploy/development-only`, with `--deploy`: a
//!   module for tests and development (`cache-memory`, `jobs-memory`) is in a project
//!   about to run in production. An error: the project runs,
//!   and loses what that module holds at every restart.
//!   `deploy/rate-limit`, with `--deploy`: a module serves POSTs that hash a
//!   password, check a code or send a mail (its `sign_in_posts` and
//!   `costly_posts` exports), and
//!   the project has no `middleware-rate-limit`. A warning: the project
//!   runs, and a stranger can send them as fast as it answers.
//! * **The configuration and source checks are the project's.** A project
//!   with `config` and `commands` has a `check` command that loads the
//!   configuration the way the application does (`brocanth_config::check`
//!   holds the list). This command runs it next, with the same arguments.
//!   That builds the project, as every project command does, and connects
//!   to nothing.
//!
//! The CLI does not load the configuration itself: that would link the
//! loader, and the core under it, into a tool whose job is to write files.
//!
//! `--allow <ID>` silences one finding, as Django's
//! `SILENCED_SYSTEM_CHECKS` does. The exit code is 1 when an error remains
//! in either half, and with `--strict` when a warning remains too.

use std::ffi::OsString;
use std::path::Path;
use std::process::ExitCode;

use clap::Args;

use crate::commands::delegate;
use crate::commands::project::Project;
use crate::commands::Outcome;
use crate::ui::{Diagnostic, Ui};

#[derive(Args)]
pub struct CheckArgs {
    /// Add the production checks: secrets, cookies, CSRF, the admin, the database
    #[arg(long)]
    pub deploy: bool,
    /// The environment to load [default: production with --deploy, else $<APP>_ENV or development]
    #[arg(long, short, value_name = "ENV")]
    pub env: Option<String>,
    /// Silence one finding by its id, such as deploy/hsts. Repeat for more
    #[arg(long, value_name = "ID")]
    pub allow: Vec<String>,
    /// Exit 1 on a warning too
    #[arg(long)]
    pub strict: bool,
}

impl CheckArgs {
    /// Whether this run checks a production deploy: `--deploy` with no
    /// `--env`, or with an environment other than development and test.
    fn for_production(&self) -> bool {
        self.deploy && !matches!(self.env.as_deref(), Some("development" | "test"))
    }

    /// The same arguments, for the project's own `check`.
    fn forwarded(&self) -> Vec<OsString> {
        let mut out: Vec<OsString> = vec!["check".into()];
        if self.deploy {
            out.push("--deploy".into());
        }
        if let Some(env) = &self.env {
            out.push("--env".into());
            out.push(env.into());
        }
        for id in &self.allow {
            out.push("--allow".into());
            out.push(id.into());
        }
        if self.strict {
            out.push("--strict".into());
        }
        out
    }
}

pub fn run(ui: &Ui, dir: Option<&Path>, args: CheckArgs) -> Outcome {
    let project = Project::find(dir)?;

    // An empty list is a marker from before the list: try the project.
    let has = |key: &str| project.modules.is_empty() || project.has(key);
    let runs_project_checks = has("config") && has("commands");

    let findings = findings(&project, &args, runs_project_checks);
    for d in &findings {
        ui.diagnostic(d);
    }
    // A recommendation is a warning: the project builds and runs without
    // the module, and leaving it out is the person's call. A development
    // module in production is an error.
    let errors = findings
        .iter()
        .filter(|d| d.severity == crate::ui::Severity::Error)
        .count();
    let mut failed = fails(&findings, args.strict);
    if findings.is_empty() {
        ui.done("module checks pass");
    } else {
        let warnings = findings.len() - errors;
        let count = |n: usize, what: &str| format!("{n} {what}{}", if n == 1 { "" } else { "s" });
        ui.note(format!(
            "module checks: {}, {}",
            count(errors, "error"),
            count(warnings, "warning")
        ));
    }

    if runs_project_checks {
        let passed = delegate::run_and_wait(&project.root, &args.forwarded())?;
        failed |= !passed;
    }

    Ok(if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

/// The CLI's own findings, after `--allow`.
///
/// The warning that the project checks cannot run is one of them, so
/// `--strict` fails on it and `--allow check/no-project-checks` silences it.
fn findings(project: &Project, args: &CheckArgs, runs_project_checks: bool) -> Vec<Diagnostic> {
    let mut found = modules(project);
    found.extend(module_files(project));
    if args.for_production() {
        found.extend(development_only(project));
    }
    if args.deploy {
        found.extend(unlimited_posts(project));
    }
    if !runs_project_checks {
        found.push(skipped(project));
    }
    found.retain(|d| !d.code.as_ref().is_some_and(|c| args.allow.contains(c)));
    found
}

/// Whether `findings` fail the run: an error does, and with `--strict` a
/// warning does too.
fn fails(findings: &[Diagnostic], strict: bool) -> bool {
    findings
        .iter()
        .any(|d| d.severity == crate::ui::Severity::Error)
        || (strict && !findings.is_empty())
}

/// What the modules recommend and the project lacks, then every module
/// whose recorded version is not the one this CLI writes.
pub fn modules(project: &Project) -> Vec<Diagnostic> {
    let modules: Vec<&str> = project.modules.iter().map(String::as_str).collect();
    let mut found: Vec<Diagnostic> = crate::questions::wanted(&modules)
        .into_iter()
        .map(|wanted| {
            wanted
                .diagnostic("check/recommended", &modules)
                .at("brocanth.toml")
        })
        .collect();
    found.extend(versions(project));
    found.extend(pending(project));
    found
}

/// Each manual step of an upgrade that `brocanth.lock` holds in
/// `[pending]`: `brocanth upgrade --apply` recorded it, and nobody has run
/// `brocanth upgrade --done` for it (`docs/module-versions.md`, MV16).
pub fn pending(project: &Project) -> Vec<Diagnostic> {
    let Ok(Some((_, lock))) = crate::lock::Lock::read(&project.root) else {
        return Vec::new();
    };
    lock.pending
        .iter()
        .map(|(step, what)| {
            Diagnostic::warning(
                "check/upgrade-pending",
                format!("an upgrade step is pending: {step}"),
            )
            .at(crate::lock::PATH)
            .note(what.clone())
            .help(format!(
                "make the change, then run `brocanth upgrade --done {step}`"
            ))
        })
        .collect()
}

/// A module, or the core, that this CLI writes at another revision than
/// the one that wrote the project, or with no recorded revision.
///
/// A warning and not an error: the project builds and runs. The revision
/// is what the tools compare, not the version: the crate version does not
/// move between two commits of the workspace (`docs/module-versions.md`,
/// MV1). `add` and `remove` refuse such a project, and `brocanth upgrade`
/// says what changed.
pub fn versions(project: &Project) -> Vec<Diagnostic> {
    let now_core = crate::commands::create::CORE_REVISION;
    let core = match project.core_revision {
        Some(was) if was == now_core => None,
        was => Some((None, was, now_core)),
    };
    core.into_iter()
        .chain(
            project
                .modules
                .iter()
                .filter(|key| crate::modules::find(key).is_some())
                .filter_map(|key| {
                    let now = crate::commands::create::module_revision(key);
                    match project.revisions.get(key.as_str()).copied() {
                        Some(was) if was == now => None,
                        was => Some((Some(key.as_str()), was, now)),
                    }
                }),
        )
        .map(|(key, was, now)| {
            let named = key.map_or_else(|| "the core".to_string(), |key| format!("`{key}`"));
            let diagnostic = match was {
                Some(was) if was > now => Diagnostic::warning(
                    "check/module-version",
                    format!(
                        "{named} is at revision {was}, newer than the {now} this brocanth writes"
                    ),
                )
                .note("a newer brocanth wrote the project")
                .help("install that brocanth before you run `brocanth add` or `brocanth remove`"),
                Some(was) => Diagnostic::warning(
                    "check/module-version",
                    format!(
                        "{named} is at revision {was}, and this brocanth writes revision {now}"
                    ),
                )
                .note("`brocanth add` and `brocanth remove` refuse a project that is behind")
                .help(format!(
                    "run `brocanth upgrade` to see what changed; `--apply` records revision {now}"
                )),
                None => Diagnostic::warning(
                    "check/module-version",
                    format!("brocanth.toml records no revision for {named}"),
                )
                .note("the project was written before brocanth.toml recorded revisions")
                .help(format!(
                    "run `brocanth upgrade` to see what changed; `--apply` records revision {now} \
                     and writes brocanth.lock"
                )),
            };
            diagnostic.at("brocanth.toml")
        })
        .collect()
}

/// The files of `src/modules/`: a module in `brocanth.toml` without its
/// file, which does not compile, and a `src/flags.rs` from before them,
/// whose values the next `brocanth add` moves.
///
/// Only presence. The values are Rust, and the compiler and the binary's
/// own startup check read them; this tool links neither.
pub fn module_files(project: &Project) -> Vec<Diagnostic> {
    use crate::choices::{path_of, FRAMEWORK, LEGACY_FLAGS};
    if project.root.join(LEGACY_FLAGS).exists() {
        return vec![Diagnostic::warning(
            "check/module-files",
            "src/flags.rs is from before src/modules/",
        )
        .at(LEGACY_FLAGS)
        .note("the flag choices now live in src/modules/, one file per module")
        .help("run `brocanth upgrade --apply`: it moves the values and deletes the file")];
    }
    std::iter::once(FRAMEWORK)
        .chain(project.modules.iter().map(String::as_str))
        .filter(|key| !project.root.join(path_of(key)).exists())
        .map(|key| {
            let path = path_of(key);
            let help = if key == FRAMEWORK {
                format!("restore {path} from version control")
            } else {
                format!(
                    "restore {path} from version control, or run `brocanth remove {key}` and \
                     `brocanth add {key}`, which writes it with the defaults"
                )
            };
            Diagnostic::warning("check/module-files", format!("{path} is missing"))
                .at(path)
                .note("src/modules/mod.rs names it, so the project does not compile without it")
                .help(help)
        })
        .collect()
}

/// Every chosen module that declares itself for tests and development
/// only. Asked only for a production deploy.
pub fn development_only(project: &Project) -> Vec<Diagnostic> {
    project
        .modules
        .iter()
        .filter_map(|key| {
            let why = crate::modules::find(key)?.manifest().development_only?;
            Some(
                Diagnostic::error(
                    "deploy/development-only",
                    format!("`{key}` is for tests and development, not production"),
                )
                .note(why)
                .help(format!(
                    "run `brocanth remove {key}` before you deploy, or pass \
                     `--allow deploy/development-only` for a deploy that is not production"
                ))
                .at("brocanth.toml"),
            )
        })
        .collect()
}

/// The exports that name the POST paths a caller without a session can
/// send that hash a password, check a code or send a mail.
const COSTLY_POSTS: &[&str] = &["sign_in_posts", "costly_posts"];

/// Each chosen module that serves such POSTs, when the project has no
/// `middleware-rate-limit`: a stranger can then guess passwords or send
/// mail as fast as the server answers. Asked for every deploy.
pub fn unlimited_posts(project: &Project) -> Vec<Diagnostic> {
    if project.has("middleware-rate-limit") {
        return Vec::new();
    }
    project
        .modules
        .iter()
        .filter_map(|key| {
            let manifest = crate::modules::find(key)?.manifest();
            let paths: Vec<&str> = manifest
                .exports
                .iter()
                .filter(|e| COSTLY_POSTS.contains(&e.name))
                .flat_map(|e| e.values.iter().copied())
                .collect();
            if paths.is_empty() {
                return None;
            }
            Some(
                Diagnostic::warning(
                    "deploy/rate-limit",
                    format!(
                        "`{key}` serves POSTs that hash or send mail, and no rate limit covers them"
                    ),
                )
                .note(format!(
                    "{}: each one a stranger can send as fast as the server answers",
                    paths.join(", ")
                ))
                .help(
                    "run `brocanth add middleware-rate-limit`: its example rule covers these paths",
                )
                .at("brocanth.toml"),
            )
        })
        .collect()
}

/// The note for a project that has no `check` command of its own.
fn skipped(project: &Project) -> Diagnostic {
    let missing: Vec<&str> = ["config", "commands"]
        .into_iter()
        .filter(|key| !project.has(key))
        .collect();
    Diagnostic::warning(
        "check/no-project-checks",
        "the configuration and source checks did not run: this project has no `check` command",
    )
    .note("they load the configuration the way the application does, so they run in the project")
    .help(format!("`brocanth add {}` gives it one", missing.join(" ")))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn project(modules: &[&str]) -> Project {
        Project {
            root: PathBuf::from("/p"),
            modules: modules.iter().map(|m| (*m).to_owned()).collect(),
            revisions: modules
                .iter()
                .map(|m| ((*m).to_owned(), crate::commands::create::module_revision(m)))
                .collect(),
            core_revision: Some(crate::commands::create::CORE_REVISION),
        }
    }

    #[test]
    fn strict_fails_when_the_project_checks_cannot_run_and_allow_silences_it() {
        let args = |allow: &[&str]| CheckArgs {
            deploy: false,
            env: None,
            allow: allow.iter().map(|a| (*a).to_owned()).collect(),
            strict: true,
        };
        let p = project(&[]);
        let id = |d: &Diagnostic| d.code.as_deref() == Some("check/no-project-checks");
        let found = findings(&p, &args(&[]), false);
        let skipped: Vec<Diagnostic> = found.into_iter().filter(id).collect();
        assert_eq!(skipped.len(), 1);
        assert!(fails(&skipped, true), "--strict ignored the skipped checks");
        assert!(!fails(&skipped, false));
        let allowed = findings(&p, &args(&["check/no-project-checks"]), false);
        assert!(!allowed.iter().any(id));
        assert!(!findings(&p, &args(&[]), true).iter().any(id));
    }

    #[test]
    fn a_recommended_module_that_is_absent_is_a_warning_with_the_command_to_add_it() {
        let found = modules(&project(&["config", "db", "docker"]));
        let ids: Vec<&str> = found.iter().filter_map(|d| d.code.as_deref()).collect();
        assert_eq!(ids, ["check/recommended", "check/recommended"]);
        assert!(found
            .iter()
            .all(|d| d.severity == crate::ui::Severity::Warning));
        let said: String = found.iter().map(Diagnostic::render).collect();
        assert!(said.contains("observability-logs"), "{said}");
        assert!(
            said.contains("brocanth add observability observability-health"),
            "{said}"
        );

        let full = project(&["db", "observability", "observability-health"]);
        assert!(modules(&full).is_empty());
    }

    #[test]
    fn the_project_s_check_gets_the_same_arguments() {
        let args = CheckArgs {
            deploy: true,
            env: Some("staging".to_owned()),
            allow: vec!["deploy/hsts".to_owned(), "check/dialect".to_owned()],
            strict: true,
        };
        let said: Vec<String> = args
            .forwarded()
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            said,
            [
                "check",
                "--deploy",
                "--env",
                "staging",
                "--allow",
                "deploy/hsts",
                "--allow",
                "check/dialect",
                "--strict"
            ]
        );
    }

    #[test]
    fn a_development_module_is_an_error_for_a_production_deploy() {
        let p = project(&["config", "cache", "cache-memory"]);
        let found = development_only(&p);
        let ids: Vec<&str> = found.iter().filter_map(|d| d.code.as_deref()).collect();
        assert_eq!(ids, ["deploy/development-only"]);
        assert_eq!(found[0].severity, crate::ui::Severity::Error);
        let said = found[0].render();
        assert!(said.contains("`cache-memory`"), "{said}");
        assert!(
            said.contains("run `brocanth remove cache-memory`"),
            "{said}"
        );
        assert!(development_only(&project(&["config", "cache"])).is_empty());

        let found = development_only(&project(&["jobs", "jobs-memory"]));
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(
            found[0].message.contains("`jobs-memory`"),
            "{}",
            found[0].message
        );
        assert!(development_only(&project(&["jobs"])).is_empty());

        // The embedded server: the development module is reported, its
        // production opt-in is not (ADR 12).
        let found = development_only(&project(&["db", "db-embedded"]));
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(
            found[0].render().contains("db-embedded-prod"),
            "{}",
            found[0].render()
        );
        assert!(development_only(&project(&["db", "db-embedded-prod"])).is_empty());

        let args = |deploy: bool, env: Option<&str>| CheckArgs {
            deploy,
            env: env.map(str::to_owned),
            allow: Vec::new(),
            strict: false,
        };
        assert!(args(true, None).for_production());
        assert!(args(true, Some("staging")).for_production());
        assert!(!args(true, Some("development")).for_production());
        assert!(!args(false, None).for_production());
    }

    #[test]
    fn a_deploy_without_a_rate_limit_warns_for_each_module_that_mails_or_hashes() {
        let screens = ["auth", "auth-screens", "auth-otp"];
        let found = unlimited_posts(&project(&screens));
        let ids: Vec<&str> = found.iter().filter_map(|d| d.code.as_deref()).collect();
        assert_eq!(ids, ["deploy/rate-limit", "deploy/rate-limit"]);
        assert!(found
            .iter()
            .all(|d| d.severity == crate::ui::Severity::Warning));
        let said: String = found.iter().map(Diagnostic::render).collect();
        assert!(said.contains("`auth-otp`"), "{said}");
        assert!(said.contains("/account/forgot"), "{said}");
        assert!(said.contains("/account/otp"), "{said}");
        assert!(
            said.contains("brocanth add middleware-rate-limit"),
            "{said}"
        );

        let mut limited = screens.to_vec();
        limited.push("middleware-rate-limit");
        assert!(unlimited_posts(&project(&limited)).is_empty());
        assert!(unlimited_posts(&project(&["auth"])).is_empty());

        // Only with --deploy.
        let args = |deploy: bool| CheckArgs {
            deploy,
            env: None,
            allow: Vec::new(),
            strict: false,
        };
        let id = |d: &Diagnostic| d.code.as_deref() == Some("deploy/rate-limit");
        assert!(findings(&project(&screens), &args(true), true)
            .iter()
            .any(id));
        assert!(!findings(&project(&screens), &args(false), true)
            .iter()
            .any(id));
    }

    #[test]
    fn a_project_without_its_own_check_is_told_what_to_add() {
        let d = skipped(&project(&["db"]));
        assert!(
            d.render().contains("brocanth add config commands"),
            "{}",
            d.render()
        );
        let d = skipped(&project(&["config"]));
        assert!(
            d.render().contains("brocanth add commands"),
            "{}",
            d.render()
        );
    }

    #[test]
    fn a_module_written_at_another_revision_is_a_warning_that_says_what_to_do() {
        let mut p = project(&["config", "commands"]);
        assert!(versions(&p).is_empty(), "the revisions this CLI writes");

        p.revisions.insert("config".to_owned(), 0);
        p.revisions.remove("commands");
        p.core_revision = None;
        let found = versions(&p);
        let ids: Vec<&str> = found.iter().filter_map(|d| d.code.as_deref()).collect();
        assert_eq!(ids, ["check/module-version"; 3]);
        let said: String = found.iter().map(Diagnostic::render).collect();
        assert!(said.contains("records no revision for the core"), "{said}");
        assert!(
            said.contains("`config` is at revision 0, and this brocanth writes revision 1"),
            "{said}"
        );
        assert!(
            said.contains("records no revision for `commands`"),
            "{said}"
        );
        assert!(said.contains("help:"), "{said}");
        assert!(
            found
                .iter()
                .all(|d| d.severity == crate::ui::Severity::Warning),
            "{said}"
        );

        p.revisions.insert("commands".to_owned(), 9);
        let said: String = versions(&p).iter().map(Diagnostic::render).collect();
        assert!(
            said.contains("newer than the 1 this brocanth writes"),
            "{said}"
        );
    }

    #[test]
    fn a_generated_record_holds_the_version_this_cli_writes() {
        let answers = crate::commands::create::Answers {
            name: "versioned".to_owned(),
            title: "Versioned".to_owned(),
            picks: vec!["config", "admin"],
            local: None,
            git: false,
            named: Vec::new(),
        };
        let files = crate::commands::create::scaffold(&answers).expect("the modules agree");
        let record = &files
            .iter()
            .find(|(path, _)| path == "brocanth.toml")
            .expect("a record")
            .1;
        let doc: toml_edit::DocumentMut = record.parse().expect("TOML");
        // And the revisions, which the tools compare: one per module, and
        // one for the core.
        let revisions = crate::commands::project::revisions(&doc);
        assert_eq!(revisions["config"], 1);
        assert_eq!(revisions["admin"], 2);
        assert_eq!(
            doc["project"]["revision"].as_integer(),
            Some(i64::from(crate::commands::create::CORE_REVISION))
        );
        let recorded = crate::commands::project::versions(&doc);
        assert_eq!(recorded["config"], env!("CARGO_PKG_VERSION"));
        // The admin says its own crate's version, which the eject header
        // also names.
        assert_eq!(
            recorded["admin"],
            crate::commands::create::about("admin")
                .version
                .expect("the admin declares it")
        );
        let header = brocanth_admin::eject::screen("list")
            .expect("a list screen")
            .source();
        assert!(
            header.contains(&format!("brocanth-admin {}", recorded["admin"])),
            "{header}"
        );
    }

    #[test]
    fn a_missing_module_file_and_an_old_flags_file_are_warnings() {
        let root =
            std::env::temp_dir().join(format!("brocanth-check-files-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src/modules")).expect("mkdir");
        std::fs::write(root.join("src/modules/brocanth.rs"), "").expect("write");
        let mut p = project(&["config", "sessions"]);
        p.root = root.clone();
        std::fs::write(root.join("src/modules/config.rs"), "").expect("write");

        let found = module_files(&p);
        assert_eq!(found.len(), 1, "{found:?}");
        let said = found[0].render();
        assert!(
            said.contains("src/modules/sessions.rs is missing"),
            "{said}"
        );
        assert!(said.contains("brocanth add sessions"), "{said}");

        std::fs::write(root.join("src/flags.rs"), "").expect("write");
        let said = module_files(&p)[0].render();
        assert!(
            said.contains("src/flags.rs is from before src/modules/"),
            "{said}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_pending_upgrade_step_is_a_warning_until_it_is_done() {
        let root =
            std::env::temp_dir().join(format!("brocanth-check-pending-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("mkdir");
        let mut p = project(&["config"]);
        p.root = root.clone();
        assert!(pending(&p).is_empty(), "no lock: nothing pending");

        let mut lock = crate::lock::Lock {
            generator: "0.1.0".into(),
            ..Default::default()
        };
        lock.pending.insert(
            "i18n@1".into(),
            "make brocanth's change to src/modules/i18n.rs by hand".into(),
        );
        std::fs::write(
            root.join(crate::lock::PATH),
            crate::owned::stamp(crate::lock::PATH, &lock.render()),
        )
        .expect("write");
        let found = pending(&p);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].code.as_deref(), Some("check/upgrade-pending"));
        let said = found[0].render();
        assert!(said.contains("src/modules/i18n.rs"), "{said}");
        assert!(said.contains("brocanth upgrade --done i18n@1"), "{said}");
        let _ = std::fs::remove_dir_all(&root);
    }
}
