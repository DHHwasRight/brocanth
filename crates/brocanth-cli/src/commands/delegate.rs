//! Everything that is not a built-in: handed to the project's own binary.
//!
//! `brocanth` is installed once, globally. The commands it can run are defined in
//! a project and compiled into that project's binary, so this command's whole
//! job is to find that binary, make sure it is current, and get out of the
//! way. It is the same shape as `rails` handing off to `bin/rails`.
//!
//! Four steps, and the order matters:
//!
//! 1. Walk up for `brocanth.toml`. Without it there is no project, and
//!    guessing would run the wrong one.
//! 2. `cargo build`, with cargo's stderr straight through. A command that was
//!    edited a second ago must be the one that runs, and cargo's progress and
//!    errors are better than anything this could paraphrase.
//! 3. Ask `cargo metadata` where the binary is. Guessing `target/debug/<name>`
//!    is wrong under `CARGO_TARGET_DIR`, in a workspace, and on any profile
//!    but the default.
//! 4. Replace this process with it, so signals, exit codes and the terminal
//!    all belong to the command rather than to a wrapper holding its hand.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::commands::Outcome;
use crate::ui::{Diagnostic, Ui, ACCENT};

/// The marker that says "a project starts here".
pub const MARKER: &str = "brocanth.toml";

/// The subcommands `brocanth` defines itself, and their aliases. A project
/// command with one of these names is not listed in `brocanth --help`: the
/// built-in always wins, so listing the project's twin would show a command
/// that `brocanth <name>` never reaches. `check` and `admin` each have a
/// twin in a generated project, and each built-in runs that twin itself
/// when it needs the project: `check` after its module checks, `admin
/// eject` never (the project's `admin eject` calls this tool). A test in
/// `main.rs` compares this list with the parser's, so they cannot drift.
pub const BUILT_IN: &[&str] = &[
    "create", "new", "add", "remove", "upgrade", "check", "admin", "explain",
];

pub fn run(ui: &Ui, dir: Option<&Path>, args: Vec<OsString>) -> Outcome {
    let start = match dir {
        Some(dir) => dir.to_path_buf(),
        None => std::env::current_dir().map_err(|e| {
            vec![
                Diagnostic::error("cwd", format!("cannot read the current directory: {e}"))
                    .help("`cd` into the project again, or pass it with `-C <DIR>`"),
            ]
        })?,
    };

    let root = project_root(&start)?;
    if !has_command_line(&root) {
        return Err(vec![Diagnostic::error(
            "no-commands",
            "this project has no command line, so it defines no commands",
        )
        .note(format!(
            "{} says so in [modules]",
            root.join(MARKER).display()
        ))
        .help("`brocanth add commands` gives it one, with `serve` to start")]);
    }
    ui.note(format!(
        "{} {}",
        crate::ui::paint(ACCENT, root.display()),
        crate::ui::paint(crate::ui::DIM, "(brocanth.toml)")
    ));

    let built = build(&root)?;
    let binary = binary_path(&root, &built)?;
    // With `-C`, the caller's directory is outside the project, and the
    // binary finds its root by walking up from where it runs. So it runs in
    // the root. Without `-C`, the caller is already inside the project, and
    // a relative path argument keeps meaning what the caller meant.
    handoff(&binary, &args, dir.map(|_| root.as_path()))
}

/// Builds the project at `root` and runs its binary with `args`, waiting
/// for it, so the caller can add its own findings to the exit code.
///
/// [`run`] replaces this process instead; a built-in that runs a project
/// command as one half of its work cannot.
pub fn run_and_wait(root: &Path, args: &[OsString]) -> Result<bool, Vec<Diagnostic>> {
    let built = build(root)?;
    let binary = binary_path(root, &built)?;
    let status = Command::new(&binary)
        .current_dir(root)
        .args(args)
        .status()
        .map_err(|e| {
            vec![Diagnostic::error(
                "spawn",
                format!("cannot run {}: {e}", binary.display()),
            )]
        })?;
    Ok(status.success())
}

/// The nearest ancestor of `start` holding [`MARKER`].
///
/// `brocanth add` asks the same question and gets the same answer here:
/// two rules for where a project starts is one rule too many.
pub fn project_root(start: &Path) -> Result<PathBuf, Vec<Diagnostic>> {
    start
        .ancestors()
        .find(|dir| dir.join(MARKER).is_file())
        .map(Path::to_path_buf)
        .ok_or_else(|| {
            vec![Diagnostic::error(
                "no-project",
                format!("no `{MARKER}` here or in any parent directory"),
            )
            .note(format!("looked upward from {}", start.display()))
            .help("`brocanth create <NAME>` makes a project, or cd into one")]
        })
}

/// Whether this project's binary is a command line at all.
///
/// Every project has a `brocanth.toml` now -- it is where the module list
/// lives -- so its presence no longer means there is something to delegate
/// to. A project without the `commands` module has one binary that ignores
/// its arguments and serves, and handing it `--help` would start a server
/// and never come back.
fn has_command_line(root: &Path) -> bool {
    // Scaffolded before the marker held the list, or a marker this tool
    // cannot parse. Before the list existed the marker was only written for
    // a project that had a command line, so its presence alone is the
    // answer, and an unreadable one still gets the old behaviour: try.
    std::fs::read_to_string(root.join(MARKER)).is_ok()
        && has_module(root, "commands").unwrap_or(true)
}

/// Whether `brocanth.toml` lists `key` in `[modules] enabled`, or `None`
/// when the marker is unreadable or has no list.
pub fn has_module(root: &Path, key: &str) -> Option<bool> {
    let text = std::fs::read_to_string(root.join(MARKER)).ok()?;
    let doc = text.parse::<toml_edit::DocumentMut>().ok()?;
    let listed = doc
        .get("modules")
        .and_then(|m| m.get("enabled"))
        .and_then(|e| e.as_array())?;
    let found = listed.iter().any(|v| v.as_str() == Some(key));
    Some(found)
}

/// Builds the project, with cargo's diagnostics passed through, and
/// returns each binary cargo wrote, as `(target name, executable)`.
///
/// The paths come from cargo itself (`--message-format`), so a
/// `build.target` triple, a profile and the `.exe` suffix are cargo's to
/// know, not a guess here.
fn build(root: &Path) -> Result<Vec<(String, PathBuf)>, Vec<Diagnostic>> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| OsString::from("cargo"));
    let output = Command::new(&cargo)
        .args([
            "build",
            "--quiet",
            "--message-format=json-render-diagnostics",
        ])
        .current_dir(root)
        // Inherited rather than captured: a compile error belongs on the
        // screen as cargo wrote it, with its colours and its spans, not
        // summarised by a second tool. With this message format cargo
        // renders the diagnostics to stderr and writes JSON to stdout.
        .stderr(Stdio::inherit())
        .stdout(Stdio::piped())
        .output()
        .map_err(|e| {
            vec![Diagnostic::error("cargo", format!("cannot run cargo: {e}"))
                .help("cargo has to be on PATH, or $CARGO has to name it")]
        })?;
    let status = output.status;

    if !status.success() {
        // No message: cargo has already said everything useful, on the stderr
        // this command just inherited. Repeating it would only bury it.
        return Err(vec![Diagnostic::error(
            "build",
            "the project does not compile, so no command was run",
        )]);
    }
    Ok(executables(&output.stdout))
}

/// The binaries in cargo's JSON messages, as `(target name, executable)`.
fn executables(json: &[u8]) -> Vec<(String, PathBuf)> {
    cargo_metadata::Message::parse_stream(json)
        .filter_map(Result::ok)
        .filter_map(|message| match message {
            cargo_metadata::Message::CompilerArtifact(artifact) => artifact
                .executable
                .map(|path| (artifact.target.name, PathBuf::from(path))),
            _ => None,
        })
        .collect()
}

/// Where cargo actually put the binary.
///
/// `built` is what [`build`] returned. Without it (the help listing does
/// not build), the path is the default one: `debug/<name>` under the
/// target directory, with the platform's executable suffix.
fn binary_path(root: &Path, built: &[(String, PathBuf)]) -> Result<PathBuf, Vec<Diagnostic>> {
    let metadata = cargo_metadata::MetadataCommand::new()
        .manifest_path(root.join("Cargo.toml"))
        .no_deps()
        .exec()
        .map_err(|e| {
            vec![
                Diagnostic::error("metadata", format!("cannot read cargo metadata: {e}"))
                    .help("run `cargo metadata --no-deps` in the project to see what cargo says"),
            ]
        })?;

    // By manifest path, not `root_package`: that one means "the workspace
    // root", and a project inside a workspace is a member, so it would come
    // back empty for exactly the layout the examples use.
    let manifest = root.join("Cargo.toml");
    let package = metadata
        .packages
        .iter()
        .find(|pkg| Path::new(pkg.manifest_path.as_str()) == manifest)
        .ok_or_else(|| {
            vec![Diagnostic::error(
                "no-package",
                format!("{MARKER} is here, but its directory is not a cargo package"),
            )
            .note("a brocanth project is a cargo package whose binary is the CLI")]
        })?;

    // `manage` first, then whatever single binary there is. A project built
    // by `brocanth create` has two -- the application and the command runner --
    // and `cargo metadata` lists them in manifest order, which is not a
    // promise. Picking by name makes the choice ours rather than cargo's.
    // Then the package's own binary: a project with `model` also has the
    // `migrate` tool in src/bin/, and manifest order would hand every
    // command to it.
    let bins: Vec<_> = package.targets.iter().filter(|t| t.is_bin()).collect();
    let bin = bins
        .iter()
        .find(|t| t.name == "manage")
        .or_else(|| bins.iter().find(|t| t.name == package.name.as_str()))
        .or_else(|| (bins.len() == 1).then(|| &bins[0]))
        .ok_or_else(|| {
            vec![Diagnostic::error(
                "no-binary",
                format!("`{}` has no binary target", package.name),
            )
            .help("a brocanth project needs a `src/main.rs` calling `brocanth_command::main`")]
        })?;

    if let Some((_, path)) = built.iter().find(|(name, _)| *name == bin.name) {
        return Ok(path.clone());
    }
    // From metadata, so `CARGO_TARGET_DIR`, a workspace root and a shared
    // target directory are all already accounted for.
    let file = format!("{}{}", bin.name, std::env::consts::EXE_SUFFIX);
    let path = PathBuf::from(metadata.target_directory.join("debug").join(file));
    if !path.is_file() {
        return Err(vec![Diagnostic::error(
            "missing-binary",
            format!("{} was not produced by the build", path.display()),
        )
        .help(
            "run `cargo build` in the project and look for the binary under `target/`",
        )]);
    }
    Ok(path)
}

/// Hands over to the project binary.
///
/// On Unix this replaces the process, so the command owns the terminal, its exit
/// code is the one the shell sees, and Ctrl-C reaches it rather than reaching
/// a wrapper that has to decide what to do about it. `exec` only returns on
/// failure, which is why the error path is after the call.
#[cfg(unix)]
fn handoff(binary: &Path, args: &[OsString], cwd: Option<&Path>) -> Outcome {
    use std::os::unix::process::CommandExt;

    let mut command = Command::new(binary);
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    let error = command.args(args).exec();
    Err(vec![Diagnostic::error(
        "exec",
        format!("cannot run {}: {error}", binary.display()),
    )
    .help(
        "run the binary directly to see why; `cargo clean` and a rebuild replace it",
    )])
}

/// The fallback where `exec` does not exist: run it and copy the exit code.
#[cfg(not(unix))]
fn handoff(binary: &Path, args: &[OsString], cwd: Option<&Path>) -> Outcome {
    let mut command = Command::new(binary);
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    let status = command.args(args).status().map_err(|e| {
        vec![
            Diagnostic::error("spawn", format!("cannot run {}: {e}", binary.display()))
                .help("run the binary directly to see why; `cargo clean` and a rebuild replace it"),
        ]
    })?;
    match status.code() {
        Some(code) => Ok(std::process::ExitCode::from(
            u8::try_from(code).unwrap_or(1),
        )),
        // Killed by a signal. There is no exit code to copy, and reporting
        // success would be a lie.
        None => Ok(std::process::ExitCode::FAILURE),
    }
}

/// The commands a project defines, for `brocanth --help` to list.
///
/// Read out of the project binary's own `--help`, because that is the only
/// place the list exists -- the commands are compiled into that binary and
/// this tool cannot know them. There is deliberately no dedicated listing
/// command to ask instead: it would be a second way to see what `--help`
/// already shows, and a name a project could not then use for its own.
///
/// This does **not** build. A `--help` that compiles a project is a `--help`
/// nobody runs twice, and the list is only decoration: every command still
/// works through [`run`], which does build. An unbuilt project gets the plain
/// help, and a command added since the last build runs anyway.
pub fn listed(dir: Option<&Path>) -> Option<Vec<(String, String)>> {
    let start = match dir {
        Some(dir) => dir.to_path_buf(),
        None => std::env::current_dir().ok()?,
    };
    let root = project_root(&start).ok()?;
    if !has_command_line(&root) {
        return None;
    }
    let binary = binary_path(&root, &[]).ok()?;

    let out = Command::new(&binary)
        .arg("--help")
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let listed = parse_help(&String::from_utf8_lossy(&out.stdout));
    (!listed.is_empty()).then_some(listed)
}

/// The `Commands:` block of a clap help page, as name and description.
///
/// Split out so it can be tested against a recorded page rather than against
/// whatever happens to be built.
fn parse_help(help: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut inside = false;
    for line in help.lines() {
        if line.trim_end() == "Commands:" {
            inside = true;
            continue;
        }
        if !inside {
            continue;
        }
        // The block ends at the first line that is not indented. A blank line
        // does not end it: clap separates long entries with one.
        if !line.starts_with("  ") {
            if line.trim().is_empty() {
                continue;
            }
            break;
        }
        // A command with no doc comment is a name alone on its line.
        let (name, about) = line.trim().split_once("  ").unwrap_or((line.trim(), ""));
        let name = name.trim();
        // `help` is clap's, not the project's, and `brocanth` has its own.
        // A built-in name is `brocanth`'s too: a second subcommand with
        // one name is a clap panic.
        if name.is_empty() || name == "help" || BUILT_IN.contains(&name) {
            continue;
        }
        out.push((name.to_string(), about.trim().to_string()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A real page, pasted, so the parser is tested against clap's output
    /// rather than against an idea of it.
    const HELP: &str = "\
A brocanth application.

Usage: blog [OPTIONS] <COMMAND>

Commands:
  serve    Serve the application over HTTP
  ping     Answer pong
  bare
  migrate  Apply, roll back or list the migrations in migrations/
  help     Print this message or the help of the given subcommand(s)

Options:
  -h, --help  Print help
";

    #[test]
    fn the_command_block_is_read_and_nothing_else_is() {
        let listed = parse_help(HELP);
        assert_eq!(
            listed,
            vec![
                (
                    "serve".to_string(),
                    "Serve the application over HTTP".to_string()
                ),
                ("ping".to_string(), "Answer pong".to_string()),
                // No doc comment, so no about: still a command.
                ("bare".to_string(), String::new()),
                (
                    "migrate".to_string(),
                    "Apply, roll back or list the migrations in migrations/".to_string()
                ),
            ],
            "`help` is clap's, `migrate` is the project's own since it left `brocanth`, \
             and the options block is not a command list"
        );
    }

    #[test]
    fn the_executable_is_the_path_cargo_reports_and_not_a_guess() {
        // A `build.target` triple puts the binary under the triple, and on
        // Windows it ends in `.exe`. Cargo's message says where it is.
        let json = br#"{"reason":"compiler-artifact","package_id":"path+file:///p#blog@0.1.0","manifest_path":"/p/Cargo.toml","target":{"kind":["bin"],"crate_types":["bin"],"name":"blog","src_path":"/p/src/main.rs","edition":"2021","doc":true,"doctest":false,"test":false},"profile":{"opt_level":"0","debuginfo":2,"debug_assertions":true,"overflow_checks":true,"test":false},"features":[],"filenames":["/t/x86_64-pc-windows-msvc/debug/blog.exe"],"executable":"/t/x86_64-pc-windows-msvc/debug/blog.exe","fresh":true}
{"reason":"build-finished","success":true}
"#;
        assert_eq!(
            executables(json),
            vec![(
                "blog".to_string(),
                PathBuf::from("/t/x86_64-pc-windows-msvc/debug/blog.exe")
            )]
        );
    }

    #[test]
    fn a_help_page_with_no_commands_yields_nothing() {
        let listed = parse_help("Usage: blog [OPTIONS]\n\nOptions:\n  -h, --help  Print help\n");
        assert!(listed.is_empty(), "{listed:?}");
    }

    #[test]
    fn a_project_with_no_command_line_is_not_asked_what_its_commands_are() {
        // `--help` on the serve-only binary would bind a port and never
        // return. The marker is in every project now, so its presence is
        // no longer the question.
        let base = std::env::temp_dir().join(format!("brocanth-serve-only-{}", std::process::id()));
        std::fs::create_dir_all(&base).unwrap();

        std::fs::write(
            base.join(MARKER),
            "[project]\nname = \"x\"\n\n[modules]\nenabled = [\"logging\"]\n",
        )
        .unwrap();
        assert!(!has_command_line(&base));

        std::fs::write(
            base.join(MARKER),
            "[project]\nname = \"x\"\n\n[modules]\nenabled = [\"logging\", \"commands\"]\n",
        )
        .unwrap();
        assert!(has_command_line(&base));

        // And a marker from before the list existed, which was only ever
        // written for a project that had one.
        std::fs::write(base.join(MARKER), "[project]\nname = \"x\"\n").unwrap();
        assert!(has_command_line(&base));

        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn the_root_is_the_nearest_ancestor_holding_the_marker() {
        let base = std::env::temp_dir().join(format!("brocanth-delegate-{}", std::process::id()));
        let deep = base.join("a/b/c");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(base.join(MARKER), "[project]\n").unwrap();

        let found = project_root(&deep).expect("walks up to the marker");
        assert_eq!(
            found.canonicalize().unwrap(),
            base.canonicalize().unwrap(),
            "it should stop at the directory holding the marker"
        );
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn no_marker_anywhere_says_so_and_says_what_to_do() {
        // The root directory has no brocanth.toml, and walking up from it
        // terminates immediately.
        let error = project_root(Path::new("/")).expect_err("there is no project at /");
        let rendered = error[0].render();
        assert!(rendered.contains("no `brocanth.toml`"), "{rendered}");
        assert!(rendered.contains("brocanth create"), "{rendered}");
    }
}
