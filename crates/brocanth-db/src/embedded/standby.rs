//! An archive-fed standby, as the server sees it
//! (`docs/embedded-postgres-operations.md` §4.1, phase 7).
//!
//! The disk says what a cluster is: `data/standby.signal` makes it a
//! standby (E78). `brocanth-db-backup` clones one from the store and writes
//! that file; Postgres removes it when the standby is promoted. A start on a
//! standby:
//!
//! - adds `restore_command`, which copies each WAL file from
//!   `<dir>/restore-wal/`, where the application's prefetch task puts it;
//! - writes nothing: the superuser password and the application role's are
//!   the primary's (E79), checked by a connection and never set;
//! - needs those passwords given, or copied from the primary's `dir`
//!   ([`check_standby_passwords`]).
//!
//! [`stop_cluster`] stops the server on one data directory by its path,
//! with `pg_ctl stop -m fast`: the fence of an old primary (E23), and a
//! `db-upgrade` cut by a SIGKILL, whose servers `pg_ctl` started outside
//! the command's process group.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use super::{EmbeddedConfig, EmbeddedError, SuperuserClient};

/// The file that makes `data/` a standby. Postgres removes it when the
/// standby is promoted.
pub const STANDBY_SIGNAL: &str = "standby.signal";

/// The directory under [`EmbeddedConfig::dir`] that holds the WAL files a
/// replay reads: a standby's prefetch task, and a point-in-time recovery,
/// put them there; `restore_command` copies from it.
pub const RESTORE_WAL: &str = "restore-wal";

/// What the cluster under a directory is, read from the disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClusterRole {
    /// No `data/postgresql.conf`: no cluster yet.
    Empty,
    /// `data/standby.signal`: a standby that replays the WAL of another
    /// server, and serves nothing.
    Standby,
    /// A cluster that takes writes: one made by `initdb`, restored by
    /// `db-recover`, or a standby promoted.
    Primary,
}

/// What the cluster under `dir` is.
pub fn cluster_role(dir: &Path) -> ClusterRole {
    let data = dir.join("data");
    if !data.join("postgresql.conf").is_file() {
        ClusterRole::Empty
    } else if data.join(STANDBY_SIGNAL).exists() {
        ClusterRole::Standby
    } else {
        ClusterRole::Primary
    }
}

/// The settings a standby starts with, on the command line: each WAL file
/// comes from `restore-wal/` beside `data/`. The path is relative to the
/// data directory, so no character of `dir` needs quoting in the shell
/// that runs the command. A missing file is "not yet": Postgres asks again
/// every 5 s (`wal_retrieve_retry_interval`).
pub(crate) fn standby_options() -> Vec<(String, String)> {
    vec![
        (
            "restore_command".to_string(),
            format!("cp \"../{RESTORE_WAL}/%f\" \"%p\""),
        ),
        ("recovery_target_timeline".to_string(), "latest".to_string()),
    ]
}

/// Refuses a standby whose passwords are not known.
///
/// A standby is a copy of the primary's cluster: its superuser and its
/// application role have the primary's passwords, and a standby cannot
/// change them (it writes nothing). So each must be given
/// (`superuser_password`, `app_password`), or be in the files the primary
/// generated (`<dir>/password`, `<dir>/app_password`), copied there.
///
/// # Errors
///
/// [`EmbeddedError::Config`], with a `help:` line, naming what is missing.
pub fn check_standby_passwords(config: &EmbeddedConfig) -> Result<(), EmbeddedError> {
    let dir = std::path::absolute(&config.dir).unwrap_or_else(|_| config.dir.clone());
    let given = |value: &Option<String>| value.as_deref().is_some_and(|v| !v.is_empty());
    let mut missing = Vec::new();
    if !given(&config.superuser_password) && !dir.join("password").is_file() {
        missing.push(("superuser_password", "password"));
    }
    if config.app_role.is_some()
        && !given(&config.app_password)
        && !dir.join("app_password").is_file()
    {
        missing.push(("app_password", "app_password"));
    }
    if missing.is_empty() {
        return Ok(());
    }
    let keys: Vec<&str> = missing.iter().map(|(key, _)| *key).collect();
    let files: Vec<String> = missing
        .iter()
        .map(|(_, file)| format!("<dir>/{file}"))
        .collect();
    Err(EmbeddedError::Config {
        message: format!(
            "a standby holds a copy of the primary's cluster, with its passwords, and {} is not \
             given",
            keys.join(" and ")
        ),
        help: format!(
            "give the primary's {} as secrets (--db_embedded.<key>_file=PATH or _env=VAR), or \
             copy the primary's {} into {}",
            keys.join(" and "),
            files.join(" and "),
            dir.display()
        ),
    })
}

/// The superuser client of the server another process runs on
/// `config.dir`, such as the application: `None` when no process uses it.
/// `db-promote` connects through it.
///
/// # Errors
///
/// [`EmbeddedError::Config`] when `dir` holds no cluster or no superuser
/// password is known; [`EmbeddedError::Io`] when a lock file cannot be
/// read.
pub fn running_client(config: &EmbeddedConfig) -> Result<Option<SuperuserClient>, EmbeddedError> {
    let dir = super::existing_cluster(config)?;
    let Some(port) = super::running_elsewhere(&dir)? else {
        return Ok(None);
    };
    Ok(Some(SuperuserClient {
        password: super::superuser_password(&dir, config)?.value,
        socket: super::socket_dir(config, &dir)?,
        dir,
        port,
    }))
}

/// Stops the server that runs on `data`, found by its path through
/// `data/postmaster.pid`, with `pg_ctl stop -m fast` (open connections
/// close, each transaction in flight rolls back), and waits up to
/// `timeout`. `pg_ctl` is the binary to run; any major's stops any server.
///
/// `Ok(false)` when no server runs there. `pg_ctl` runs in a process group
/// of its own, which a timeout ends.
///
/// # Errors
///
/// [`EmbeddedError::Server`] when the server still runs after the call.
pub fn stop_cluster(pg_ctl: &Path, data: &Path, timeout: Duration) -> Result<bool, EmbeddedError> {
    if !data.join("postmaster.pid").exists() {
        return Ok(false);
    }
    let mut stop = Command::new(pg_ctl);
    stop.env("LC_ALL", "C")
        .arg("stop")
        .arg("-D")
        .arg(data)
        .args([
            "-m",
            "fast",
            "-w",
            "-t",
            &timeout.as_secs().max(1).to_string(),
        ])
        .stdin(Stdio::null());
    let stopped = super::upgrade::run_to_end(stop, None);
    if stopped.is_ok() {
        return Ok(true);
    }
    // A stale `postmaster.pid` names a process that is gone: nothing runs.
    let mut status = Command::new(pg_ctl);
    status
        .env("LC_ALL", "C")
        .arg("status")
        .arg("-D")
        .arg(data)
        .stdin(Stdio::null());
    if super::upgrade::run_to_end(status, None)
        .is_err_and(|text| text.contains("no server running"))
    {
        return Ok(false);
    }
    Err(EmbeddedError::Server {
        action: "stop",
        message: stopped.err().unwrap_or_default(),
        help: format!(
            "stop it by hand: `{} stop -D {} -m immediate`",
            pg_ctl.display(),
            data.display()
        ),
    })
}

/// A `pg_ctl` installed under `dir`: the current version's, else the newest
/// other one under `server/`. `None` when no binaries are installed.
pub fn installed_pg_ctl(dir: &Path) -> Option<PathBuf> {
    let current = super::binary(dir, "pg_ctl");
    if current.is_file() {
        return Some(current);
    }
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir.join("server"))
        .ok()?
        .flatten()
        .map(|entry| {
            entry
                .path()
                .join("bin")
                .join(format!("pg_ctl{}", std::env::consts::EXE_SUFFIX))
        })
        .filter(|path| path.is_file())
        .collect();
    found.sort();
    found.pop()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("brocanth-standby-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a temporary directory");
        dir
    }

    #[test]
    fn the_disk_says_whether_a_cluster_is_a_standby() {
        let dir = temp("role");
        assert_eq!(cluster_role(&dir), ClusterRole::Empty);
        std::fs::create_dir_all(dir.join("data")).unwrap();
        std::fs::write(dir.join("data/postgresql.conf"), "").unwrap();
        assert_eq!(cluster_role(&dir), ClusterRole::Primary);
        std::fs::write(dir.join("data").join(STANDBY_SIGNAL), "").unwrap();
        assert_eq!(cluster_role(&dir), ClusterRole::Standby);
        // A promotion removes the signal.
        std::fs::remove_file(dir.join("data").join(STANDBY_SIGNAL)).unwrap();
        assert_eq!(cluster_role(&dir), ClusterRole::Primary);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_standby_copies_its_wal_from_beside_the_data() {
        let options = standby_options();
        assert!(options.contains(&(
            "restore_command".to_string(),
            "cp \"../restore-wal/%f\" \"%p\"".to_string()
        )));
    }

    #[test]
    fn a_standby_needs_the_primarys_passwords_given_or_copied() {
        let dir = temp("passwords");
        let mut config = EmbeddedConfig::new(&dir, "app");
        config.app_role = Some("app".to_string());
        let refused = check_standby_passwords(&config)
            .expect_err("nothing given")
            .to_string();
        assert!(
            refused.contains("superuser_password and app_password"),
            "{refused}"
        );
        assert!(refused.contains("help: give the primary's"), "{refused}");
        config.superuser_password = Some("s".to_string());
        let refused = check_standby_passwords(&config)
            .expect_err("no app password")
            .to_string();
        assert!(!refused.contains("superuser_password"), "{refused}");
        std::fs::write(dir.join("app_password"), "copied").unwrap();
        check_standby_passwords(&config).expect("given and copied");
        config.superuser_password = None;
        std::fs::write(dir.join("password"), "copied").unwrap();
        check_standby_passwords(&config).expect("both copied");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn no_pid_file_means_no_server_to_stop() {
        let dir = temp("stop");
        let stopped = stop_cluster(
            Path::new("/nonexistent/pg_ctl"),
            &dir,
            Duration::from_secs(1),
        )
        .expect("nothing to stop");
        assert!(!stopped);
        assert_eq!(installed_pg_ctl(&dir), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
