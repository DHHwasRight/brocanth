//! Every git that the CLI starts, through [`command`].
//!
//! A git hook, an editor integration or `git bisect run` exports variables
//! such as `GIT_DIR` and `GIT_WORK_TREE` to the programs it starts. A git
//! that inherits them works on that outer repository, not on the directory
//! it is given: `git init` in a new project then rewrites the outer
//! `.git/config`, and `git commit` writes to the outer history. So
//! [`command`] removes each variable that ties git to a repository, and
//! names the directory with `-C`.
//!
//! `build.rs` includes this file too, so it uses `std` only.

use std::path::Path;
use std::process::Command;
use std::sync::OnceLock;

/// The variables that tie git to one repository: the list of `git
/// rev-parse --local-env-vars` (git 2.56), and the others that change
/// which repository git finds or how it reads it. [`local_vars`] adds the
/// list of the installed git, so a newer git cannot add one we miss.
const LOCAL: &[&str] = &[
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CEILING_DIRECTORIES",
    "GIT_COMMON_DIR",
    "GIT_CONFIG",
    "GIT_CONFIG_COUNT",
    "GIT_CONFIG_PARAMETERS",
    "GIT_DIR",
    "GIT_DISCOVERY_ACROSS_FILESYSTEM",
    "GIT_GRAFT_FILE",
    "GIT_IMPLICIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_INTERNAL_SUPER_PREFIX",
    "GIT_NAMESPACE",
    "GIT_NO_REPLACE_OBJECTS",
    "GIT_OBJECT_DIRECTORY",
    "GIT_PREFIX",
    "GIT_QUARANTINE_PATH",
    "GIT_REPLACE_REF_BASE",
    "GIT_SHALLOW_FILE",
    "GIT_WORK_TREE",
];

/// A `git -C <dir>` command with none of the caller's repository
/// variables. Add the subcommand and its arguments.
pub fn command(dir: &Path) -> Command {
    let mut command = bare();
    for name in local_vars() {
        command.env_remove(name);
    }
    // `GIT_CONFIG_COUNT` comes with `GIT_CONFIG_KEY_<n>` and
    // `GIT_CONFIG_VALUE_<n>`.
    for (name, _) in std::env::vars_os() {
        let name = name.to_string_lossy();
        if name.starts_with("GIT_CONFIG_KEY_") || name.starts_with("GIT_CONFIG_VALUE_") {
            command.env_remove(&*name);
        }
    }
    command.arg("-C").arg(dir);
    command
}

/// `git` with the variables of [`LOCAL`] removed.
fn bare() -> Command {
    let mut command = Command::new("git");
    for name in LOCAL {
        command.env_remove(name);
    }
    command
}

/// [`LOCAL`] and the list of the installed git, read once.
fn local_vars() -> &'static [String] {
    static VARS: OnceLock<Vec<String>> = OnceLock::new();
    VARS.get_or_init(|| {
        let mut vars: Vec<String> = LOCAL.iter().map(|v| (*v).to_string()).collect();
        let listed = bare()
            .args(["rev-parse", "--local-env-vars"])
            .current_dir(std::env::temp_dir())
            .output()
            .ok()
            .filter(|out| out.status.success());
        if let Some(out) = listed {
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                let name = line.trim();
                if !name.is_empty() && !vars.iter().any(|v| v == name) {
                    vars.push(name.to_string());
                }
            }
        }
        vars
    })
}
