//! `brocanth` -- the command line over the framework.
//!
//! Every command, one output layer. The layer is the interesting part and lives
//! in [`ui`]: whether a person is watching is decided once, in
//! [`ui::Face::decide`], and every byte any command writes goes through a
//! [`ui::Ui`] carrying that answer. No command calls `println!`, checks
//! `is_terminal`, or reads `NO_COLOR`.

mod choices;
mod commands;
mod explain;
mod git;
mod lock;
mod modules;
mod owned;
mod questions;
mod resolve;
#[cfg(test)]
mod revisions;
mod tui;
mod ui;
mod wizard;

/// The commit this CLI was built from, for `brocanth.lock`'s `generator`.
///
/// `None` in the unit tests, so a golden does not change with each commit.
#[cfg(not(test))]
pub(crate) const COMMIT: Option<&str> = Some(env!("BROCANTH_COMMIT"));
#[cfg(test)]
pub(crate) const COMMIT: Option<&str> = None;

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Args, CommandFactory, FromArgMatches, Parser, Subcommand};

use ui::{Face, Ui};

/// clap's own help, in the same five styles as everything else. A tool whose
/// `--help` looks like a different program is a tool with two designs.
fn help_styles() -> clap::builder::Styles {
    use anstyle::Style;
    clap::builder::Styles::styled()
        .header(ui::STRONG)
        .usage(ui::STRONG)
        .literal(ui::ACCENT)
        .placeholder(ui::DIM)
        .valid(ui::OK)
        .invalid(ui::WARN)
        .error(ui::BAD.bold())
        .context(Style::new())
}

/// The tail of `--help` outside a project, or inside one whose binary has not
/// been built yet.
const AFTER_HELP: &str =
    "Inside a project, any other subcommand is one this project defines: it is \
built and run by the project's own binary. Build it and this help lists them.";

#[derive(Parser)]
#[command(
    name = "brocanth",
    version,
    about = "A server framework for HTML-first applications. Nothing ships unless it is asked for.",
    after_help = AFTER_HELP,
    styles = help_styles(),
    max_term_width = 100,
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
    #[command(flatten)]
    global: Global,
}

/// The flags that feed the one decision, plus where the application is.
#[derive(Args)]
struct Global {
    /// Package root [default: the nearest directory holding a Cargo.toml and src/pages]
    #[arg(long, short = 'C', global = true, value_name = "DIR")]
    dir: Option<PathBuf>,
    /// Never colour the output, even on a terminal
    #[arg(long, global = true)]
    no_color: bool,
    /// Print only the result and anything wrong with it
    #[arg(long, short, global = true)]
    quiet: bool,
    /// After the chooser, print the command line that would have given the
    /// same answers with nothing to ask
    #[arg(long, short = 'D', global = true)]
    debug: bool,
}

#[derive(Subcommand)]
enum Command {
    /// Scaffold an application
    ///
    /// With no NAME and a terminal on both descriptors this opens a chooser.
    /// With a NAME it runs straight through, because every other answer has a
    /// default this command will tell you about.
    ///
    /// The modules are the person's decisions. `--questions` (or
    /// `--questions --json`) prints what the chooser would ask, with the
    /// defaults, so an agent can put the questions to the person first.
    #[command(alias = "new")]
    Create(commands::create::CreateArgs),
    /// Put a module into a project that already exists
    ///
    /// The same generator `create` runs, with one more entry on the list in
    /// `brocanth.toml`. It rewrites what it owns, appends to `Cargo.toml`
    /// and the config, and refuses rather than overwrite a file of yours.
    /// `--questions` prints the choices, with what this project has.
    Add(commands::add::AddArgs),
    /// Take a module out of a project, the inverse of `add`
    ///
    /// The same generator, with one entry fewer on the list. It deletes and
    /// rewrites only what the generator wrote and nobody edited, and
    /// refuses with the edit to make otherwise. It keeps renames in
    /// src/modules/, ejected admin screens and migrations, so a later `add`
    /// finds them again.
    Remove(commands::remove::RemoveArgs),
    /// Bring the project to what this brocanth writes: a report, then `--apply`
    ///
    /// It generates the project again with the modules in brocanth.toml and
    /// compares, file by file, with brocanth.lock as the record of what the
    /// generator wrote. The report says what `--apply` writes (unedited and
    /// owned files, missing config keys and dependencies) and what you do by
    /// hand. It never rewrites an edit or a config key. `--apply --merge`
    /// three-way merges an edited file whose base the lock proves in git.
    /// `--json` for agents, `--check` for CI, `--done <module>@<rev>` to
    /// clear a manual step.
    Upgrade(commands::upgrade::UpgradeArgs),
    /// Find what is wrong with the modules, the configuration and the source
    ///
    /// The module checks run here: a module the chosen ones recommend and
    /// the project lacks. The configuration and source checks are the
    /// project's own `check` command, which this then runs with the same
    /// arguments; it exists with `config` and `commands`. --deploy adds
    /// the production checks. The exit code is 1 when an error remains.
    Check(commands::check::CheckArgs),
    /// Work on the project's admin: `eject` copies a screen, `diff` compares it
    ///
    /// `brocanth admin eject list` writes the shipped list screen to
    /// src/plugins/admin/screens/list.rsx and installs it over the default.
    /// The copy renders the same page until you edit it, and it is yours:
    /// an upgrade does not change it. After an upgrade, `brocanth admin
    /// diff` compares each copy with the shipped screen of the installed
    /// version. See docs/admin-customization.md.
    Admin(commands::admin::AdminArgs),
    /// Say why the project is made the way it is
    ///
    /// Why each module is in, the provider of each Kind, each contribution
    /// and who collects it, each hook with its phase and whether it is
    /// required, and each setting with its layers. It reads brocanth.toml
    /// and the modules of this brocanth; it builds and connects to nothing.
    Explain(commands::explain::ExplainArgs),
    /// A command defined in this project, run by the project's own binary
    ///
    /// Everything this tool does not recognise is one. `brocanth` is
    /// installed once and scaffolds; a project's commands live in that
    /// project and are compiled into its binary, so they cannot be listed
    /// here -- but a built project has them in this help, above.
    ///
    /// The payload is never read -- dispatch works off the raw matches, so a
    /// listed command and an unlisted one take one path. The variant has to
    /// exist anyway: it is what makes clap accept an unknown subcommand
    /// rather than refusing it.
    #[command(external_subcommand)]
    Delegated(#[allow(dead_code)] Vec<OsString>),
}

/// `brocanth`'s own command, with the project's commands folded into the help.
///
/// Each one is a real subcommand, so it is listed under `Commands:` and
/// completes -- but it takes every remaining argument verbatim and answers no
/// `--help` of its own. The project's binary is the authority on its own
/// flags, and a `--help` synthesised here would be a worse copy of one that
/// already exists.
fn with_project_commands() -> clap::Command {
    // The build-time options of every module, on the two commands that
    // write module files.
    let command = Cli::command()
        .mut_subcommand("create", |create| create.args(choices::option_args()))
        .mut_subcommand("add", |add| add.args(choices::option_args()));
    let Some(listed) = commands::delegate::listed(dir_from_argv().as_deref()) else {
        return command;
    };
    command
        .after_help(
            "Any other subcommand is also this project's: it is built and run by the \
project's own binary, whether or not it is listed above.",
        )
        .subcommands(listed.into_iter().map(|(name, about)| {
            clap::Command::new(name)
                .about(about)
                .disable_help_flag(true)
                .arg(
                    clap::Arg::new(DELEGATED)
                        .num_args(..)
                        .allow_hyphen_values(true)
                        .trailing_var_arg(true)
                        .value_parser(clap::value_parser!(OsString)),
                )
        }))
}

/// The argument every synthesised subcommand collects its own tail into.
const DELEGATED: &str = "delegated";

/// `-C`/`--dir` straight out of argv.
///
/// A pre-scan rather than a parse: clap cannot tell us where to look until it
/// has parsed, and it cannot finish parsing until it knows what subcommands
/// exist, which is what the directory decides.
fn dir_from_argv() -> Option<PathBuf> {
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        let text = arg.to_string_lossy().into_owned();
        if text == "-C" || text == "--dir" {
            return args.next().map(PathBuf::from);
        }
        if let Some(rest) = text.strip_prefix("--dir=") {
            return Some(PathBuf::from(rest));
        }
        if let Some(rest) = text.strip_prefix("-C").filter(|r| !r.is_empty()) {
            return Some(PathBuf::from(rest));
        }
    }
    None
}

fn main() -> ExitCode {
    // `-C` has to be read before clap parses, because what this tool can do
    // depends on which directory it is pointed at: inside a project, the
    // project's own commands belong in `--help` beside `create`. A help that
    // omits what you can run is a help that lies by omission.
    let matches = with_project_commands().get_matches();
    let global = Global::from_arg_matches(&matches).unwrap_or_else(|e| e.exit());
    // Asked once. Everything downstream reads the answer off the `Ui`.
    let face = Face::decide(global.no_color, global.quiet);
    let ui = Ui::new(face, global.quiet, global.debug);
    let dir = global.dir.as_deref();

    let result = match matches.subcommand() {
        Some(("create", m)) => {
            let mut args =
                commands::create::CreateArgs::from_arg_matches(m).unwrap_or_else(|e| e.exit());
            args.options = choices::options_given(m);
            commands::create::run(&ui, dir, args)
        }
        Some(("add", m)) => {
            let mut args = commands::add::AddArgs::from_arg_matches(m).unwrap_or_else(|e| e.exit());
            args.options = choices::options_given(m);
            commands::add::run(&ui, dir, args)
        }
        Some(("remove", m)) => commands::remove::run(
            &ui,
            dir,
            commands::remove::RemoveArgs::from_arg_matches(m).unwrap_or_else(|e| e.exit()),
        ),
        Some(("upgrade", m)) => commands::upgrade::run(
            &ui,
            dir,
            commands::upgrade::UpgradeArgs::from_arg_matches(m).unwrap_or_else(|e| e.exit()),
        ),
        Some(("check", m)) => commands::check::run(
            &ui,
            dir,
            commands::check::CheckArgs::from_arg_matches(m).unwrap_or_else(|e| e.exit()),
        ),
        Some(("explain", m)) => commands::explain::run(
            &ui,
            dir,
            commands::explain::ExplainArgs::from_arg_matches(m).unwrap_or_else(|e| e.exit()),
        ),
        Some(("admin", m)) => commands::admin::run(
            &ui,
            dir,
            commands::admin::AdminArgs::from_arg_matches(m).unwrap_or_else(|e| e.exit()),
        ),
        // Everything else belongs to the project: the ones listed in the help
        // and the ones added since it was last built take the same path.
        Some((name, m)) => {
            let mut args: Vec<OsString> = vec![name.into()];
            // Two ids, because there are two ways to arrive here and only one
            // of them defines an argument. A *listed* command is synthesised
            // above and collects its tail into `DELEGATED`; an unlisted one
            // reaches clap's `external_subcommand`, which uses the empty id.
            // `try_get_many` rather than `get_many`: the latter panics on an
            // id the matched subcommand never declared, which is exactly the
            // case here.
            for id in [DELEGATED, ""] {
                if let Ok(Some(values)) = m.try_get_many::<OsString>(id) {
                    args.extend(values.cloned());
                }
            }
            commands::delegate::run(&ui, dir, args)
        }
        None => {
            let _ = with_project_commands().print_help();
            return ExitCode::FAILURE;
        }
    };

    match result {
        Ok(code) => code,
        Err(diagnostics) => {
            for d in &diagnostics {
                ui.diagnostic(d);
            }
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_lists_every_subcommand_and_alias_the_parser_has() {
        let command = Cli::command();
        let mut parsed: Vec<&str> = command
            .get_subcommands()
            .flat_map(|sub| std::iter::once(sub.get_name()).chain(sub.get_all_aliases()))
            .collect();
        parsed.sort_unstable();
        let mut listed = commands::delegate::BUILT_IN.to_vec();
        listed.sort_unstable();
        assert_eq!(
            parsed, listed,
            "help: update `BUILT_IN` in commands/delegate.rs to match `Command`"
        );
    }
}
