// The README is the crate documentation. It held the same text as the `//!`
// lines that were here, so one copy is kept, and its examples run as doctests.
#![doc = include_str!("../README.md")]

// The macro emits absolute `::brocanth_command::...` paths, which is what makes
// it work in other people's crates. For the built-in below to use the same
// macro rather than a privileged copy, the crate needs that name for itself.
extern crate self as brocanth_command;

use std::collections::BTreeMap;

use clap::{ArgMatches, Command as ClapCommand};

pub use anyhow;
pub use clap;
pub use linkme;

/// Registers a `clap::Args` struct as a command. See the [crate docs](crate).
pub use brocanth_command_macros::cmd;

/// The examples in `brocanth-command-macros/README.md`, run as doctests here.
///
/// A proc-macro crate cannot use its own macro in a doctest, and this crate
/// re-exports it. Compiled only by `cargo test --doc`.
#[cfg(doctest)]
#[doc = include_str!("../../brocanth-command-macros/README.md")]
pub struct MacrosReadme;

// ---------------------------------------------------------------------------
// Context
// ---------------------------------------------------------------------------

/// What every command is handed.
///
/// Deliberately thin for now: the environment name and the project root. A
/// command that needs a database handle will get it from a field added here, not
/// by reaching for a global.
#[derive(Debug, Clone)]
pub struct Context {
    env: String,
    root: std::path::PathBuf,
}

impl Context {
    /// Reads the environment and finds the project root.
    ///
    /// `app` is the application name, `crate::app::APP` in a generated
    /// project. `$<APP>_ENV` names the environment (`MY_BLOG_ENV` for
    /// `my-blog`), the same variable the configuration loader and the image
    /// read. `$BROCANTH_ENV` is a fallback, and the default is `development`.
    /// The root is the nearest ancestor holding `brocanth.toml`, falling back
    /// to the current directory so a command still runs outside a project.
    pub fn boot(app: &str) -> anyhow::Result<Self> {
        let env = env_from(app, |name| std::env::var(name).ok());
        let here = std::env::current_dir()?;
        let root = here
            .ancestors()
            .find(|dir| dir.join("brocanth.toml").is_file())
            .unwrap_or(&here)
            .to_path_buf();
        Ok(Self { env, root })
    }

    /// The environment name: `$<APP>_ENV`, else `$BROCANTH_ENV`, else
    /// `development`.
    pub fn env(&self) -> &str {
        &self.env
    }

    /// The directory holding `brocanth.toml`.
    pub fn root(&self) -> &std::path::Path {
        &self.root
    }
}

/// The environment name for `app`, read through `lookup`.
///
/// One rule with the configuration loader: `brocanth_config::AppName` spells
/// the variable, so `my-blog`, `my_blog` and `MyBlog` all read `MY_BLOG_ENV`.
fn env_from(app: &str, lookup: impl Fn(&str) -> Option<String>) -> String {
    let own = brocanth_config::AppName::new(app).env_var_for_env();
    lookup(&own)
        .or_else(|| lookup("BROCANTH_ENV"))
        .filter(|env| !env.is_empty())
        .unwrap_or_else(|| brocanth_config::DEFAULT_ENV.to_string())
}

// ---------------------------------------------------------------------------
// The traits
// ---------------------------------------------------------------------------

/// What a command does. Implemented by hand.
pub trait Command: clap::Args + 'static {
    /// Runs the command. `self` holds the parsed arguments.
    fn run(self, ctx: &mut Context) -> anyhow::Result<()>;
}

/// What a command is called. Implemented by `#[cmd]`, never by hand.
///
/// Separate from [`Command`] because the two halves have different authors and
/// an `impl` block has only one.
pub trait Registered: Command {
    /// The subcommand name.
    const NAME: &'static str;
}

// ---------------------------------------------------------------------------
// The registry
// ---------------------------------------------------------------------------

/// One registered command: its name, how to describe it to clap, how to run it.
///
/// The two function pointers are generic `fn` items rather than closures, so
/// the whole value is a constant and can live in a distributed slice.
#[derive(Debug)]
pub struct CommandEntry {
    /// The subcommand name.
    pub name: &'static str,
    /// Adds this command's arguments to a `Command` already named for it.
    pub augment: fn(ClapCommand) -> ClapCommand,
    /// Parses the matches back into the struct and runs it.
    pub run: fn(&ArgMatches, &mut Context) -> anyhow::Result<()>,
}

/// Every command linked into this binary.
///
/// Populated at link time. Order is whatever the linker chose, so anything
/// that cares sorts first. A slice here is a recorded exception to ADR 1
/// (PLAN.md §13, ADR 6): a command is not in the request pipeline.
#[linkme::distributed_slice]
pub static COMMANDS: [CommandEntry];

fn augment_of<T: Registered>(command: ClapCommand) -> ClapCommand {
    T::augment_args(command)
}

fn run_of<T: Registered>(matches: &ArgMatches, ctx: &mut Context) -> anyhow::Result<()> {
    T::from_arg_matches(matches)?.run(ctx)
}

/// The slice element for a command. Called by `#[cmd]`.
pub const fn entry<T: Registered>() -> CommandEntry {
    CommandEntry {
        name: T::NAME,
        augment: augment_of::<T>,
        run: run_of::<T>,
    }
}

// ---------------------------------------------------------------------------
// The runner
// ---------------------------------------------------------------------------

/// Builds the CLI from [`COMMANDS`] and runs whichever command was asked for.
///
/// Two names colliding is reported before any `Command` is built, because
/// clap's own behaviour for a duplicate subcommand is to keep one silently --
/// and a command that vanished is far worse to debug than one that refused to
/// start.
pub fn main(ctx: Context) -> anyhow::Result<()> {
    main_with(ctx, Ok)
}

/// Adds arguments every command accepts, before the line is parsed.
///
/// It is handed the whole command, with every subcommand on it, so it can
/// refuse a name a subcommand already uses: clap's own answer to that is a
/// panic in a debug build and a silent winner in a release one.
pub type Global = fn(ClapCommand) -> anyhow::Result<ClapCommand>;

/// [`main`], with arguments every command accepts.
///
/// A generated project passes the flags its modules declared. Mark each
/// [`clap::Arg`] `global(true)`, so it may be written before or after the
/// subcommand's name.
pub fn main_with(ctx: Context, global: Global) -> anyhow::Result<()> {
    match run_with_global(&COMMANDS, ctx, std::env::args_os(), global) {
        // clap reports `--help` and `--version` as errors so the caller can
        // decide what they mean. The decision here is clap's own: print to
        // the right stream and exit with the right code. Treating them as
        // failures would make `--help` exit non-zero and print the help once
        // as help and again as an error message.
        Err(error) => match error.downcast::<clap::Error>() {
            Ok(from_clap) => from_clap.exit(),
            Err(other) => Err(other),
        },
        ok => ok,
    }
}

/// [`main`], with the slice and the arguments passed in, so it is testable.
#[doc(hidden)]
pub fn run_with<I, T>(
    commands: &'static [CommandEntry],
    ctx: Context,
    args: I,
) -> anyhow::Result<()>
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
{
    run_with_global(commands, ctx, args, Ok)
}

/// [`main_with`], with the slice and the arguments passed in.
#[doc(hidden)]
pub fn run_with_global<I, T>(
    commands: &'static [CommandEntry],
    mut ctx: Context,
    args: I,
    global: Global,
) -> anyhow::Result<()>
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
{
    let sorted = sorted_unique(commands)?;

    let mut command = ClapCommand::new("manage")
        .about("Project commands. Each one is a struct in this project with `#[cmd]` on it.")
        .subcommand_required(true)
        .arg_required_else_help(true);
    for entry in &sorted {
        let mut sub = ClapCommand::new(entry.name);
        if let Some(alias) = old_spelling(entry.name, &sorted) {
            sub = sub.alias(alias);
        }
        command = command.subcommand((entry.augment)(sub));
    }
    let command = global(command)?;

    let matches = command.try_get_matches_from(args)?;
    let (name, sub) = matches
        .subcommand()
        .expect("subcommand_required means clap already refused an empty invocation");
    let entry = sorted
        .iter()
        .find(|entry| entry.name == name)
        .expect("clap matched a subcommand this loop just registered");
    (entry.run)(sub, &mut ctx)
}

/// The `snake_case` spelling of a `kebab-case` name, answered as a hidden
/// alias: `#[cmd]` derived `seed_demo` before it derived `seed-demo`, and a
/// script or a cron line may still say the old name. `None` when the name
/// has no `-`, or when another command already owns the spelling: a name
/// wins over an alias.
fn old_spelling(name: &str, entries: &[&CommandEntry]) -> Option<String> {
    let snake = name.replace('-', "_");
    (snake != name && entries.iter().all(|e| e.name != snake)).then_some(snake)
}

/// The entries by name, or an error naming every collision.
///
/// A `BTreeMap` does the sorting and the detection in one pass, and reports
/// *all* duplicates rather than only the first: two separate failing builds to
/// fix two collisions is one build too many.
fn sorted_unique(commands: &'static [CommandEntry]) -> anyhow::Result<Vec<&'static CommandEntry>> {
    let mut by_name: BTreeMap<&'static str, Vec<&'static CommandEntry>> = BTreeMap::new();
    for entry in commands {
        by_name.entry(entry.name).or_default().push(entry);
    }

    let clashes: Vec<&str> = by_name
        .iter()
        .filter(|(_, entries)| entries.len() > 1)
        .map(|(name, _)| *name)
        .collect();
    if !clashes.is_empty() {
        anyhow::bail!(
            "two or more commands share a name: {}.\n\
             Every command name must be unique across this binary and every crate \
             it links. Rename one with `#[cmd(name = \"...\")]`.",
            clashes.join(", ")
        );
    }

    Ok(by_name.into_values().flatten().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> Context {
        Context {
            env: "test".to_string(),
            root: std::path::PathBuf::from("."),
        }
    }

    /// Two entries under one name, built by hand rather than by the macro --
    /// the macro cannot produce this, which is exactly why the runner has to
    /// catch it: the second crate is somebody else's.
    static DUPLICATES: [CommandEntry; 3] = [
        CommandEntry {
            name: "migrate",
            augment: |c| c,
            run: |_, _| Ok(()),
        },
        CommandEntry {
            name: "seed",
            augment: |c| c,
            run: |_, _| Ok(()),
        },
        CommandEntry {
            name: "migrate",
            augment: |c| c,
            run: |_, _| Ok(()),
        },
    ];

    #[test]
    fn two_tasks_with_one_name_is_an_error_that_names_them() {
        let error = sorted_unique(&DUPLICATES).expect_err("a duplicate must not be tolerated");
        let message = error.to_string();
        assert!(message.contains("migrate"), "{message}");
        assert!(
            !message.contains("seed"),
            "the command that is fine should not be named: {message}"
        );
        assert!(
            message.contains("name = "),
            "it should say how to fix it: {message}"
        );
    }

    static TWO_CLASHES: [CommandEntry; 4] = [
        CommandEntry {
            name: "b",
            augment: |c| c,
            run: |_, _| Ok(()),
        },
        CommandEntry {
            name: "a",
            augment: |c| c,
            run: |_, _| Ok(()),
        },
        CommandEntry {
            name: "b",
            augment: |c| c,
            run: |_, _| Ok(()),
        },
        CommandEntry {
            name: "a",
            augment: |c| c,
            run: |_, _| Ok(()),
        },
    ];

    #[test]
    fn every_collision_is_reported_not_only_the_first() {
        let message = sorted_unique(&TWO_CLASHES)
            .expect_err("two collisions")
            .to_string();
        assert!(message.contains("a, b"), "both, in order: {message}");
    }

    static ORDERED: [CommandEntry; 3] = [
        CommandEntry {
            name: "zebra",
            augment: |c| c,
            run: |_, _| Ok(()),
        },
        CommandEntry {
            name: "apple",
            augment: |c| c,
            run: |_, _| Ok(()),
        },
        CommandEntry {
            name: "mango",
            augment: |c| c,
            run: |_, _| Ok(()),
        },
    ];

    #[test]
    fn the_help_order_is_alphabetical_not_the_linkers_order() {
        // The linker's order is unspecified and varies by platform, so a CLI
        // that printed it would have a `--help` that differed between a Mac
        // and the CI box.
        let names: Vec<&str> = sorted_unique(&ORDERED)
            .expect("no duplicates")
            .iter()
            .map(|e| e.name)
            .collect();
        assert_eq!(names, ["apple", "mango", "zebra"]);
    }

    /// A command that exists only here, so the registration claim has
    /// something of its own to be about. This crate ships no commands: a
    /// project's command line is the project's.
    #[cmd]
    #[derive(clap::Args)]
    struct ProvesRegistration {
        #[arg(long)]
        flag: bool,
    }

    impl Command for ProvesRegistration {
        fn run(self, _ctx: &mut Context) -> anyhow::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn the_attribute_really_writes_into_the_slice() {
        // If `#[cmd]` stopped emitting the slice element, this is the test
        // that fails first -- and nothing else would, because a command that
        // never registers is simply absent rather than wrong.
        assert!(
            COMMANDS.iter().any(|e| e.name == "proves-registration"),
            "a `#[cmd]` struct is missing from the registry"
        );
    }

    /// Three names that shout to one spelling. Before the static was named
    /// after the struct, these three did not compile together.
    #[cmd(name = "cache:clear")]
    #[derive(clap::Args)]
    struct CacheClearColon {}
    #[cmd(name = "cache-clear")]
    #[derive(clap::Args)]
    struct CacheClearDash {}
    #[cmd(name = "cache_clear")]
    #[derive(clap::Args)]
    struct CacheClearSnake {}
    impl Command for CacheClearColon {
        fn run(self, _ctx: &mut Context) -> anyhow::Result<()> {
            Ok(())
        }
    }
    impl Command for CacheClearDash {
        fn run(self, _ctx: &mut Context) -> anyhow::Result<()> {
            Ok(())
        }
    }
    impl Command for CacheClearSnake {
        fn run(self, _ctx: &mut Context) -> anyhow::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn names_that_shout_alike_each_register() {
        for name in ["cache:clear", "cache-clear", "cache_clear"] {
            assert!(COMMANDS.iter().any(|e| e.name == name), "{name} is missing");
        }
    }

    #[test]
    fn the_derived_name_is_the_struct_name_in_kebab_case() {
        assert_eq!(
            <ProvesRegistration as Registered>::NAME,
            "proves-registration"
        );
    }

    #[test]
    fn the_snake_case_spelling_still_runs_and_is_hidden() {
        static ONE: [CommandEntry; 1] = [entry::<ProvesRegistration>()];
        run_with(&ONE, ctx(), ["app", "proves-registration", "--flag"]).expect("kebab");
        run_with(&ONE, ctx(), ["app", "proves_registration", "--flag"]).expect("snake alias");
        let help = run_with(&ONE, ctx(), ["app", "--help"])
            .expect_err("help")
            .to_string();
        assert!(help.contains("proves-registration"), "{help}");
        assert!(!help.contains("proves_registration"), "{help}");
    }

    #[test]
    fn a_name_wins_over_the_alias_of_another() {
        // `cache-clear` would alias `cache_clear`, which is a command of its
        // own: clap would panic on the clash, so the alias is left out.
        static TWO: [CommandEntry; 2] = [
            CommandEntry {
                name: "cache-clear",
                augment: |c| c,
                run: |_, _| anyhow::bail!("the dash command ran"),
            },
            CommandEntry {
                name: "cache_clear",
                augment: |c| c,
                run: |_, _| Ok(()),
            },
        ];
        run_with(&TWO, ctx(), ["app", "cache_clear"]).expect("the snake command ran");
        assert!(run_with(&TWO, ctx(), ["app", "cache-clear"]).is_err());
    }

    #[test]
    fn a_command_runs_through_the_runner() {
        static ONE: [CommandEntry; 1] = [CommandEntry {
            name: "proves-registration",
            augment: augment_of::<ProvesRegistration>,
            run: run_of::<ProvesRegistration>,
        }];
        run_with(&ONE, ctx(), ["app", "proves-registration", "--flag"]).expect("it ran");
    }

    #[test]
    fn an_unknown_subcommand_is_an_error_rather_than_a_silent_success() {
        static ONE: [CommandEntry; 1] = [CommandEntry {
            name: "proves-registration",
            augment: augment_of::<ProvesRegistration>,
            run: run_of::<ProvesRegistration>,
        }];
        assert!(run_with(&ONE, ctx(), ["app", "nope"]).is_err());
    }

    #[test]
    fn a_global_flag_with_dots_is_accepted_after_the_subcommand() {
        static ONE: [CommandEntry; 1] = [CommandEntry {
            name: "proves-registration",
            augment: augment_of::<ProvesRegistration>,
            run: run_of::<ProvesRegistration>,
        }];
        fn sessions(command: ClapCommand) -> anyhow::Result<ClapCommand> {
            Ok(command.arg(
                clap::Arg::new("sessions.cookie")
                    .long("sessions.cookie")
                    .global(true),
            ))
        }
        let line = ["app", "proves-registration", "--sessions.cookie=x"];
        run_with_global(&ONE, ctx(), line, sessions).expect("clap took the flag");
        // And without it, the same line is refused: a flag the binary did
        // not declare is not quietly ignored.
        assert!(run_with(&ONE, ctx(), line).is_err());
    }

    #[test]
    fn boot_defaults_the_environment_rather_than_failing_without_one() {
        let ctx = Context::boot("brocanth-command-test").expect("boot works outside a project");
        assert!(!ctx.env().is_empty());
    }

    #[test]
    fn the_environment_comes_from_the_app_variable_first() {
        let vars = |pairs: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                pairs
                    .iter()
                    .find(|(k, _)| *k == name)
                    .map(|(_, v)| v.to_string())
            }
        };
        // The image sets `<APP>_ENV`; the command must see the same value.
        let both = vars(&[("MY_BLOG_ENV", "production"), ("BROCANTH_ENV", "staging")]);
        assert_eq!(env_from("my-blog", both), "production");
        // `BROCANTH_ENV` stays as a fallback.
        assert_eq!(
            env_from("my-blog", vars(&[("BROCANTH_ENV", "staging")])),
            "staging"
        );
        assert_eq!(env_from("my-blog", vars(&[])), "development");
    }
}
