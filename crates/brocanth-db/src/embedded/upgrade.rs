//! Major upgrades of the embedded cluster: `db-upgrade`
//! (`docs/embedded-postgres-operations.md` §5, E25 to E29, E70 to E77).
//!
//! The application is stopped. [`upgrade`] runs the steps of §5.2:
//!
//! 1. Find the old binaries: a complete `server/<old major>.*/`, else the
//!    archive [`EmbeddedConfig::upgrade_archive`] names, checked against
//!    [`PREVIOUS_ARCHIVE_SHA256`](super::PREVIOUS_ARCHIVE_SHA256) before
//!    extraction.
//! 2. Read the old cluster's checksum state (`pg_controldata`). A cluster
//!    that did not shut down cleanly is started and stopped once, so its
//!    WAL is replayed.
//! 3. `initdb` the new cluster into `data.next/`, with the same checksum
//!    state and superuser password, and `scram_only` on its `pg_hba.conf`.
//! 4. `pg_upgrade --check`. On a failure `data.next/` goes: nothing changed.
//! 5. A `pg_dump` of the database with the old binaries, to
//!    `<dir>/pre-upgrade-<old major>.dump` (E72).
//! 6. `pg_upgrade` in the chosen mode (E27).
//! 7. The swap: `data/` becomes `data.pg<old>/`, `data.next/` becomes
//!    `data/`, and a spool with files becomes `wal-spool.pg<old>/` (E73).
//! 8. `ALTER EXTENSION … UPDATE` where the installed version is not the
//!    default. The statistics pass runs at the next start (E74).
//!
//! `<dir>/upgrade.json`, the record, says where an upgrade is. A start
//! refuses a cut one; [`resume`] finishes a cut swap; [`rollback`] and
//! [`forget_old`] read it. Every child (`postgres`, `initdb`, `pg_dump`,
//! `pg_upgrade`, `vacuumdb`) runs in a process group of its own and is
//! stopped by the group.

use std::fs::TryLockError;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use postgresql_archive::configuration::theseus;
use serde::{Deserialize, Serialize};

use super::{
    check_recover_swap, install, lock_file, open_lock, scram_only, superuser_password, verify,
    write_private, EmbeddedConfig, EmbeddedError, CURRENT, PREVIOUS,
};

/// The record of an upgrade under [`EmbeddedConfig::dir`]: written before
/// `pg_upgrade` runs, kept after the swap for `--rollback`, removed by
/// `--forget-old` or a rollback.
pub const UPGRADE_RECORD: &str = "upgrade.json";

/// The directory the new cluster is made in, beside `data/`.
pub const DATA_NEXT: &str = "data.next";

/// The binaries an upgrade runs from the old release.
const OLD_BINARIES: &[&str] = &["postgres", "pg_ctl", "pg_controldata", "pg_dump", "psql"];

/// The binaries an upgrade runs from the new release, beside those a start
/// needs.
const NEW_BINARIES: &[&str] = &[
    "initdb",
    "pg_upgrade",
    "vacuumdb",
    "pg_resetwal",
    "pg_dumpall",
];

/// How `pg_upgrade` moves the files (E27).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UpgradeMode {
    /// Reflinks: almost no disk, and the old cluster stays whole.
    Clone,
    /// A copy: the size of `data/`, and the old cluster stays whole.
    Copy,
    /// Hard links: no disk; the old cluster is unsafe once the new one
    /// starts. Only when typed.
    Link,
    /// The files move into the new cluster (Postgres 18): the old cluster is
    /// gone. Only when typed.
    Swap,
}

impl UpgradeMode {
    /// Whether the old cluster stays whole, so a rollback is a rename.
    pub fn keeps_old(self) -> bool {
        matches!(self, Self::Clone | Self::Copy)
    }

    /// `clone`, `copy`, `link` or `swap`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Clone => "clone",
            Self::Copy => "copy",
            Self::Link => "link",
            Self::Swap => "swap",
        }
    }

    fn flag(self) -> &'static str {
        match self {
            Self::Clone => "--clone",
            Self::Copy => "--copy",
            Self::Link => "--link",
            Self::Swap => "--swap",
        }
    }
}

impl std::fmt::Display for UpgradeMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

impl FromStr for UpgradeMode {
    type Err = EmbeddedError;

    /// `clone`, `copy`, `link` or `swap`.
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "clone" => Ok(Self::Clone),
            "copy" => Ok(Self::Copy),
            "link" => Ok(Self::Link),
            "swap" => Ok(Self::Swap),
            other => Err(EmbeddedError::Config {
                message: format!("the upgrade mode is `{other}`"),
                help: "pass --mode=clone, copy, link or swap; without --mode, db-upgrade clones \
                       when the file system can, and copies otherwise"
                    .to_string(),
            }),
        }
    }
}

/// What a start does with a cluster of the previous major (E25).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UpgradeTrigger {
    /// Refuse, and name `db-upgrade`. `upgrade = "command"`.
    #[default]
    Command,
    /// Upgrade it first, in the default mode, then serve.
    /// `upgrade = "on-start"`.
    OnStart,
}

impl FromStr for UpgradeTrigger {
    type Err = EmbeddedError;

    /// `command` or `on-start`.
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "command" | "" => Ok(Self::Command),
            "on-start" => Ok(Self::OnStart),
            other => Err(EmbeddedError::Config {
                message: format!("`upgrade` is `{other}`"),
                help: "set `upgrade` under [db_embedded] to `command` (run `db-upgrade` by hand) \
                       or `on-start` (a start upgrades an older cluster first)"
                    .to_string(),
            }),
        }
    }
}

/// The flags of `db-upgrade`.
#[derive(Debug, Clone, Default)]
pub struct UpgradeOptions {
    /// `--mode`. `None`: clone when the file system can, else copy.
    pub mode: Option<UpgradeMode>,
    /// `--check`: steps 1 to 4, then `data.next/` goes.
    pub check_only: bool,
}

/// Where an upgrade is, in [`Record`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum State {
    /// `pg_upgrade` runs or was cut.
    Upgrading,
    /// The renames of the swap run or were cut.
    Swapping,
    /// The new cluster is `data/`; the old one is kept for a rollback.
    Upgraded,
    /// The renames of a rollback run or were cut.
    RollingBack,
}

/// `<dir>/upgrade.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Record {
    format: u32,
    state: State,
    mode: UpgradeMode,
    /// The old binaries' version, `server/<old_version>/`.
    old_version: String,
    /// The new binaries' version.
    new_version: String,
    /// The old cluster's name after the swap, `data.pg<old major>`.
    old_data: String,
    /// The old spool's name after the swap, when it held files.
    spool_aside: Option<String>,
    /// The dump of step 5.
    backup: String,
    /// When the upgrade started, `YYYYMMDD_HHMMSS` in UTC.
    started: String,
    /// The renames of the swap or the rollback, each `[from, to]` under
    /// `dir`, in order.
    renames: Vec<[String; 2]>,
    /// Step 8 has not run yet.
    extensions_pending: bool,
    /// The statistics pass has not finished yet.
    stats_pending: bool,
}

impl Record {
    fn old_major(&self) -> u32 {
        super::major_of(&self.old_version)
    }

    fn new_major(&self) -> u32 {
        super::major_of(&self.new_version)
    }
}

/// What [`upgrade`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Upgraded {
    /// The old release, such as `17.12.0`.
    pub old_version: String,
    /// The new release, [`super::POSTGRES_VERSION`].
    pub new_version: String,
    /// The mode `pg_upgrade` ran in (or was checked in).
    pub mode: UpgradeMode,
    /// `--check`: nothing changed.
    pub check_only: bool,
    /// The old cluster, kept for a rollback (clone, copy) or for a person
    /// (link, swap).
    pub old_data: Option<PathBuf>,
    /// The old spool, when it held files the store does not have yet.
    pub spool_aside: Option<PathBuf>,
    /// The dump of step 5.
    pub backup: Option<PathBuf>,
    /// Each extension updated, `<database>.<extension> <from> -> <to>`.
    pub extensions: Vec<String>,
    /// The time the command took.
    pub took: Duration,
}

impl Upgraded {
    /// The lines `db-upgrade` prints.
    pub fn render(&self) -> String {
        let mut out = String::new();
        if self.check_only {
            out.push_str(&format!(
                "db-upgrade: Postgres {} can upgrade to {} in {} mode; nothing changed ({}s)\n",
                self.old_version,
                self.new_version,
                self.mode,
                self.took.as_secs()
            ));
            return out;
        }
        out.push_str(&format!(
            "db-upgrade: upgraded Postgres {} to {} in {} mode ({}s)\n",
            self.old_version,
            self.new_version,
            self.mode,
            self.took.as_secs()
        ));
        if let Some(backup) = &self.backup {
            out.push_str(&format!("  backup: {}\n", backup.display()));
        }
        if let Some(old) = &self.old_data {
            if self.mode.keeps_old() {
                out.push_str(&format!(
                    "  old cluster: {} ({}); `db-upgrade --rollback` goes back to it, \
                     `db-upgrade --forget-old` deletes it\n",
                    old.display(),
                    human(dir_size(old))
                ));
            } else {
                out.push_str(&format!(
                    "  old cluster: {} is not usable after a {} upgrade; the backup is the way \
                     back; `db-upgrade --forget-old` deletes it\n",
                    old.display(),
                    self.mode
                ));
            }
        }
        if let Some(spool) = &self.spool_aside {
            out.push_str(&format!(
                "  old WAL spool: {} holds WAL the store may not have; a rollback puts it back\n",
                spool.display()
            ));
        }
        if self.extensions.is_empty() {
            out.push_str("  extensions: none to update\n");
        }
        for line in &self.extensions {
            out.push_str(&format!("  extension updated: {line}\n"));
        }
        out.push_str(
            "  statistics: the next start runs `vacuumdb --all --analyze-in-stages \
             --missing-stats-only` in the background\n",
        );
        out
    }
}

/// What [`rollback`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RolledBack {
    /// The release `data/` holds again.
    pub old_version: String,
    /// Where the upgraded cluster went.
    pub upgraded_aside: PathBuf,
}

impl RolledBack {
    /// The lines `db-upgrade --rollback` prints.
    pub fn render(&self) -> String {
        format!(
            "db-upgrade: data/ is the Postgres {} cluster again\n  the upgraded cluster: {} \
             ({}); its writes are only there\n  deploy the binary that runs Postgres {} before \
             the next start\n",
            self.old_version,
            self.upgraded_aside.display(),
            human(dir_size(&self.upgraded_aside)),
            self.old_version
        )
    }
}

/// What [`forget_old`] deleted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Forgotten {
    /// Each directory deleted.
    pub removed: Vec<PathBuf>,
    /// The bytes they held.
    pub freed: u64,
    /// The dump of step 5, kept.
    pub backup: PathBuf,
}

impl Forgotten {
    /// The lines `db-upgrade --forget-old` prints.
    pub fn render(&self) -> String {
        let mut out = format!(
            "db-upgrade: deleted the old cluster and binaries ({})\n",
            human(self.freed)
        );
        for path in &self.removed {
            out.push_str(&format!("  deleted {}\n", path.display()));
        }
        out.push_str(&format!(
            "  kept the backup {}: delete it when you no longer need it\n",
            self.backup.display()
        ));
        out
    }
}

/// The old cluster's major, when `data/PG_VERSION` names one older than
/// the binary's.
pub fn older_major(dir: &Path) -> Option<u32> {
    let text = std::fs::read_to_string(dir.join("data").join("PG_VERSION")).ok()?;
    let found: u32 = text.trim().parse().ok()?;
    (found < CURRENT.major()).then_some(found)
}

/// Upgrades the cluster of `config.dir` to [`super::POSTGRES_VERSION`]:
/// the steps of the module's documentation. The application must be
/// stopped.
///
/// # Errors
///
/// [`EmbeddedError`], with a `help:` line, when the application runs, the
/// cluster is not of the previous major, the old binaries cannot be found,
/// the check fails (nothing changed), the dump fails (nothing changed), or
/// `pg_upgrade` fails (in clone and copy mode nothing changed; in link and
/// swap mode the help names the dump).
pub fn upgrade(
    config: &EmbeddedConfig,
    options: &UpgradeOptions,
) -> Result<Upgraded, EmbeddedError> {
    run(config, options, false)?.ok_or_else(|| EmbeddedError::Config {
        message: "nothing to upgrade".to_string(),
        help: "data/ already holds a cluster of this major".to_string(),
    })
}

/// [`upgrade`] in the default mode, for a start with
/// [`UpgradeTrigger::OnStart`]. It does nothing when another process
/// upgraded first. The summary goes to stderr.
pub(crate) fn upgrade_on_start(config: &EmbeddedConfig) -> Result<(), EmbeddedError> {
    if let Some(done) = run(config, &UpgradeOptions::default(), true)? {
        for line in done.render().lines() {
            eprintln!("db_embedded: {line}");
        }
    }
    Ok(())
}

/// `dir` held for the upgrade: `setup.lock`, then `users.lock`, both
/// exclusive.
struct Held {
    _setup: std::fs::File,
    _users: std::fs::File,
}

fn hold(dir: &Path, setup: std::fs::File) -> Result<Held, EmbeddedError> {
    let path = dir.join("users.lock");
    let users = open_lock(&path)?;
    match users.try_lock() {
        Ok(()) => Ok(Held {
            _setup: setup,
            _users: users,
        }),
        Err(TryLockError::WouldBlock) => Err(EmbeddedError::Config {
            message: format!("a process runs the server of {}", dir.display()),
            help: "stop the application first: db-upgrade replaces the cluster under it"
                .to_string(),
        }),
        Err(TryLockError::Error(source)) => Err(EmbeddedError::Io {
            path: path.display().to_string(),
            source,
            help: "set `dir` under [db_embedded] to a directory on a local disk",
        }),
    }
}

/// The canonical `dir` of `config`, which must exist.
fn canonical_dir(config: &EmbeddedConfig) -> Result<PathBuf, EmbeddedError> {
    if cfg!(not(unix)) {
        return Err(EmbeddedError::Config {
            message: "db-upgrade runs on Linux and macOS only".to_string(),
            help: "upgrade with a dump: `db-backup <file>` with the old binary, `db-restore \
                   <file>` with the new one"
                .to_string(),
        });
    }
    std::fs::canonicalize(&config.dir).map_err(|source| EmbeddedError::Io {
        path: config.dir.display().to_string(),
        source,
        help: "pass the `dir` the application runs on (`--db_embedded.dir`)",
    })
}

/// The upgrade. `Ok(None)` with `on_start` when there is nothing to do.
fn run(
    config: &EmbeddedConfig,
    options: &UpgradeOptions,
    on_start: bool,
) -> Result<Option<Upgraded>, EmbeddedError> {
    let began = Instant::now();
    let dir = canonical_dir(config)?;
    let setup = lock_file(&dir.join("setup.lock"))?;
    check_recover_swap(&dir)?;
    if let Some(record) = read_record(&dir)? {
        match record.state {
            State::Upgrading if record.mode.keeps_old() => {
                // A clone or copy upgrade cut during `pg_upgrade`: `data/` is
                // whole. Start again, with no server `pg_upgrade` left on
                // either cluster (E86).
                no_users(&dir)?;
                stop_left_servers(&dir, config.timeout)?;
                remove_dir(&dir.join(DATA_NEXT))?;
                remove_file(&dir.join(UPGRADE_RECORD))?;
            }
            State::Upgraded if older_major(&dir).is_none() => {
                if on_start {
                    return Ok(None);
                }
                return Err(EmbeddedError::Config {
                    message: format!(
                        "data/ already holds the upgraded Postgres {} cluster",
                        record.new_version
                    ),
                    help: format!(
                        "nothing to upgrade; `db-upgrade --rollback` goes back to {} while it \
                         exists, and `db-upgrade --forget-old` deletes it",
                        dir.join(&record.old_data).display()
                    ),
                });
            }
            _ => return Err(refuse_record(&dir, &record)),
        }
    }
    let Some(old_major) = older_major(&dir) else {
        if on_start {
            return Ok(None);
        }
        super::check_major(&dir.join("data"))?;
        return Err(EmbeddedError::Config {
            message: format!(
                "{} holds no cluster older than Postgres {}",
                dir.join("data").display(),
                CURRENT.major()
            ),
            help: "nothing to upgrade: the application starts on it as it is".to_string(),
        });
    };
    if old_major != PREVIOUS.major() {
        return Err(EmbeddedError::Config {
            message: format!(
                "data/ holds a Postgres {old_major} cluster, and this binary upgrades from \
                 Postgres {} only",
                PREVIOUS.major()
            ),
            help: format!(
                "upgrade one major at a time with the brocanth release that runs Postgres {}, or \
                 dump and restore: `db-backup <file>` with the old binary, `db-restore <file>` \
                 with this one",
                old_major + 1
            ),
        });
    }
    let _held = hold(&dir, setup)?;
    let password = superuser_password(&dir, config)?.value;
    // 1. The binaries.
    let (old_bin, old_version) = old_binaries(&dir, old_major, config)?;
    let new_bin = new_binaries(config)?;
    let log = dir.join("upgrade.log");
    // 2. The old cluster.
    let data = dir.join("data");
    let mut old = control(&old_bin, &data)?;
    if old.state != "shut down" {
        // A crash left WAL to replay: pg_upgrade needs a clean shutdown.
        let server = ChildServer::start(&old_bin, &data, &log)?;
        server.wait_ready(&password, config.timeout)?;
        server.stop(config.timeout)?;
        old = control(&old_bin, &data)?;
    }
    // 3. The new cluster.
    let next = dir.join(DATA_NEXT);
    remove_dir(&next)?;
    initdb(&new_bin, &dir, &next, &password, old.checksums)?;
    // 4. The check, in the mode the upgrade will run in.
    let mode = match check(&dir, &old_bin, &new_bin, &password, options.mode, &log) {
        Ok(mode) => mode,
        Err(e) => {
            let _ = remove_dir(&next);
            return Err(e);
        }
    };
    if options.check_only {
        remove_dir(&next)?;
        return Ok(Some(Upgraded {
            old_version,
            new_version: CURRENT.version.to_string(),
            mode,
            check_only: true,
            old_data: None,
            spool_aside: None,
            backup: None,
            extensions: Vec::new(),
            took: began.elapsed(),
        }));
    }
    // 5. The backup.
    let backup = dir.join(format!("pre-upgrade-{old_major}.dump"));
    if let Err(e) = dump(&old_bin, &data, &backup, &password, config, &log) {
        let _ = remove_dir(&next);
        return Err(e);
    }
    // 6. pg_upgrade.
    let mut record = Record {
        format: 1,
        state: State::Upgrading,
        mode,
        old_version: old_version.clone(),
        new_version: CURRENT.version.to_string(),
        old_data: free_name(&dir, &format!("data.pg{old_major}")),
        spool_aside: None,
        backup: backup.display().to_string(),
        started: crate::stamp::now(),
        renames: Vec::new(),
        extensions_pending: true,
        stats_pending: true,
    };
    write_record(&dir, &record)?;
    let ran = pg_upgrade(&dir, &old_bin, &new_bin, &password, mode, false, &log);
    // pg_upgrade writes this into its working directory; --forget-old
    // deletes the old cluster instead.
    let _ = std::fs::remove_file(dir.join("delete_old_cluster.sh"));
    if let Err(output) = ran {
        let tail = failure_text(&next, &output);
        if mode.keeps_old() {
            let _ = remove_dir(&next);
            let _ = remove_file(&dir.join(UPGRADE_RECORD));
            return Err(EmbeddedError::Server {
                action: "upgrade",
                message: format!("pg_upgrade failed:\n{tail}"),
                help: format!(
                    "nothing changed: data/ is the Postgres {old_major} cluster, and {} its \
                     dump; {} has the whole log",
                    backup.display(),
                    log.display()
                ),
            });
        }
        return Err(EmbeddedError::Server {
            action: "upgrade",
            message: format!("pg_upgrade failed in {mode} mode:\n{tail}"),
            help: format!(
                "data/ may be changed: restore {} into a new cluster (`db-restore`), or start \
                 the old binary on data/ when its pg_controldata reads it; then delete {} and {}",
                backup.display(),
                next.display(),
                dir.join(UPGRADE_RECORD).display()
            ),
        });
    }
    // 7. The swap.
    let spool = dir.join(super::WAL_SPOOL);
    let mut renames = Vec::new();
    if std::fs::read_dir(&spool).is_ok_and(|mut entries| entries.next().is_some()) {
        let aside = free_name(&dir, &format!("{}.pg{old_major}", super::WAL_SPOOL));
        record.spool_aside = Some(aside.clone());
        renames.push([super::WAL_SPOOL.to_string(), aside]);
    }
    renames.push(["data".to_string(), record.old_data.clone()]);
    renames.push([DATA_NEXT.to_string(), "data".to_string()]);
    record.renames = renames;
    record.state = State::Swapping;
    write_record(&dir, &record)?;
    drive(&dir, &record.renames, usize::MAX)?;
    record.state = State::Upgraded;
    record.renames = Vec::new();
    write_record(&dir, &record)?;
    // 8. The extensions.
    let extensions = finish(&dir, &new_bin, &password, config, &mut record)?;
    Ok(Some(Upgraded {
        old_version,
        new_version: record.new_version.clone(),
        mode,
        check_only: false,
        old_data: Some(dir.join(&record.old_data)),
        spool_aside: record.spool_aside.as_ref().map(|name| dir.join(name)),
        backup: Some(backup),
        extensions,
        took: began.elapsed(),
    }))
}

/// Finishes a swap or a rollback a crash cut (`db-upgrade --resume`), and
/// the extension updates of step 8 when they did not run. Returns what it
/// did, in words.
///
/// # Errors
///
/// [`EmbeddedError`], with a `help:` line, when the application runs, no
/// record names a step to finish, or the directories are in no state the
/// swap leaves.
pub fn resume(config: &EmbeddedConfig) -> Result<String, EmbeddedError> {
    let dir = canonical_dir(config)?;
    let setup = lock_file(&dir.join("setup.lock"))?;
    let _held = hold(&dir, setup)?;
    // Nobody uses the server: one that runs on either cluster was left by a
    // `pg_upgrade` a SIGKILL cut (E86).
    let stopped = stop_left_servers(&dir, config.timeout)?;
    let Some(mut record) = read_record(&dir)? else {
        if !stopped.is_empty() {
            return Ok(stopped_text(&stopped));
        }
        return Err(EmbeddedError::Config {
            message: format!("{} does not exist", dir.join(UPGRADE_RECORD).display()),
            help: "no upgrade is cut: nothing to resume".to_string(),
        });
    };
    match record.state {
        State::Swapping => {
            drive(&dir, &record.renames, usize::MAX)?;
            record.state = State::Upgraded;
            record.renames = Vec::new();
            write_record(&dir, &record)?;
        }
        State::RollingBack => {
            drive(&dir, &record.renames, usize::MAX)?;
            remove_file(&dir.join(UPGRADE_RECORD))?;
            sync_dir(&dir)?;
            return Ok(format!(
                "db-upgrade: finished the rollback; data/ is the Postgres {} cluster",
                record.old_version
            ));
        }
        State::Upgraded if record.extensions_pending => {}
        State::Upgraded | State::Upgrading => return Err(refuse_record(&dir, &record)),
    }
    let new_bin = new_binaries(config)?;
    let password = superuser_password(&dir, config)?.value;
    let extensions = finish(&dir, &new_bin, &password, config, &mut record)?;
    Ok(format!(
        "db-upgrade: finished the upgrade to Postgres {}; {} extension(s) updated",
        record.new_version,
        extensions.len()
    ))
}

/// Stops a server left running on `data/` or `data.next/`, by its path
/// (`pg_ctl stop -m fast`). `pg_upgrade` starts each cluster through
/// `pg_ctl`, which detaches the server from the command's process group: a
/// SIGKILL of `db-upgrade` leaves it running. No other directory is
/// touched. The caller holds `setup.lock`, and no process uses the server.
fn stop_left_servers(dir: &Path, timeout: Duration) -> Result<Vec<PathBuf>, EmbeddedError> {
    let Some(pg_ctl) = super::installed_pg_ctl(dir) else {
        return Ok(Vec::new());
    };
    let mut stopped = Vec::new();
    for name in ["data", DATA_NEXT] {
        let data = dir.join(name);
        if super::stop_cluster(&pg_ctl, &data, timeout)? {
            eprintln!(
                "db-upgrade: stopped the server a cut upgrade left on {}",
                data.display()
            );
            stopped.push(data);
        }
    }
    Ok(stopped)
}

fn stopped_text(stopped: &[PathBuf]) -> String {
    let paths: Vec<String> = stopped.iter().map(|p| p.display().to_string()).collect();
    format!(
        "db-upgrade: stopped the server a cut upgrade left on {}; no upgrade is recorded",
        paths.join(" and ")
    )
}

/// Refuses while a process holds `users.lock`: the application runs, and
/// its server is not one an upgrade left.
fn no_users(dir: &Path) -> Result<(), EmbeddedError> {
    let path = dir.join("users.lock");
    let users = open_lock(&path)?;
    match users.try_lock() {
        Ok(()) => Ok(()),
        Err(TryLockError::WouldBlock) => Err(EmbeddedError::Config {
            message: format!("a process runs the server of {}", dir.display()),
            help: "stop the application first: db-upgrade replaces the cluster under it"
                .to_string(),
        }),
        Err(TryLockError::Error(source)) => Err(EmbeddedError::Io {
            path: path.display().to_string(),
            source,
            help: "set `dir` under [db_embedded] to a directory on a local disk",
        }),
    }
}

/// Goes back to the old cluster after a clone or copy upgrade
/// (`db-upgrade --rollback`): the upgraded `data/` becomes
/// `data.pg<new>-<time>/`, and `data.pg<old>/` becomes `data/` again. Writes
/// made on the upgraded cluster stay in the directory set aside.
///
/// # Errors
///
/// [`EmbeddedError`], with a `help:` line, when the application runs, no
/// upgrade is recorded, the upgrade ran in link or swap mode (the help
/// names the dump), or the old cluster is gone.
pub fn rollback(config: &EmbeddedConfig) -> Result<RolledBack, EmbeddedError> {
    let dir = canonical_dir(config)?;
    let setup = lock_file(&dir.join("setup.lock"))?;
    let _held = hold(&dir, setup)?;
    let Some(mut record) = read_record(&dir)? else {
        return Err(no_upgrade(&dir));
    };
    if record.state == State::RollingBack {
        drive(&dir, &record.renames, usize::MAX)?;
        remove_file(&dir.join(UPGRADE_RECORD))?;
        sync_dir(&dir)?;
        let aside = record
            .renames
            .iter()
            .find(|[from, _]| from == "data")
            .map_or_else(|| dir.join("data"), |[_, to]| dir.join(to));
        return Ok(RolledBack {
            old_version: record.old_version,
            upgraded_aside: aside,
        });
    }
    if record.state != State::Upgraded {
        return Err(refuse_record(&dir, &record));
    }
    if !record.mode.keeps_old() {
        return Err(EmbeddedError::Config {
            message: format!(
                "the upgrade ran in {} mode, and the old cluster is not usable after it",
                record.mode
            ),
            help: format!(
                "the way back is the backup {}: deploy the binary that runs Postgres {}, start \
                 it on an empty `dir`, stop it, and run `db-restore {}`",
                record.backup,
                record.old_major(),
                record.backup
            ),
        });
    }
    let old = dir.join(&record.old_data);
    if !old.join("PG_VERSION").is_file() {
        return Err(EmbeddedError::Config {
            message: format!("{} holds no cluster", old.display()),
            help: format!(
                "the old cluster is gone; the way back is the backup {}",
                record.backup
            ),
        });
    }
    let id = crate::stamp::now();
    let new_major = record.new_major();
    let upgraded = free_name(&dir, &format!("data.pg{new_major}-{id}"));
    let mut renames = Vec::new();
    if dir.join(super::WAL_SPOOL).exists() {
        let aside = free_name(&dir, &format!("{}.pg{new_major}-{id}", super::WAL_SPOOL));
        renames.push([super::WAL_SPOOL.to_string(), aside]);
    }
    if let Some(spool) = record.spool_aside.as_ref().filter(|s| dir.join(s).exists()) {
        renames.push([spool.clone(), super::WAL_SPOOL.to_string()]);
    }
    renames.push(["data".to_string(), upgraded.clone()]);
    renames.push([record.old_data.clone(), "data".to_string()]);
    record.state = State::RollingBack;
    record.renames = renames;
    write_record(&dir, &record)?;
    drive(&dir, &record.renames, usize::MAX)?;
    remove_file(&dir.join(UPGRADE_RECORD))?;
    sync_dir(&dir)?;
    Ok(RolledBack {
        old_version: record.old_version,
        upgraded_aside: dir.join(upgraded),
    })
}

/// Deletes the old cluster, its spool and the old major's binaries after an
/// upgrade (`db-upgrade --forget-old`), and the record: no rollback after
/// it. The dump stays.
///
/// # Errors
///
/// [`EmbeddedError`], with a `help:` line, when the application runs, no
/// upgrade is recorded, or a directory cannot be deleted.
pub fn forget_old(config: &EmbeddedConfig) -> Result<Forgotten, EmbeddedError> {
    let dir = canonical_dir(config)?;
    let setup = lock_file(&dir.join("setup.lock"))?;
    let _held = hold(&dir, setup)?;
    let Some(record) = read_record(&dir)? else {
        return Err(no_upgrade(&dir));
    };
    if record.state != State::Upgraded {
        return Err(refuse_record(&dir, &record));
    }
    let mut doomed = vec![dir.join(&record.old_data)];
    doomed.extend(record.spool_aside.as_ref().map(|s| dir.join(s)));
    let prefix = format!("{}.", record.old_major());
    if let Ok(entries) = std::fs::read_dir(dir.join("server")) {
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().starts_with(&prefix) {
                doomed.push(entry.path());
            }
        }
    }
    doomed.retain(|path| path.exists());
    let freed = doomed.iter().map(|path| dir_size(path)).sum();
    for path in &doomed {
        remove_dir(path)?;
    }
    remove_file(&dir.join(UPGRADE_RECORD))?;
    sync_dir(&dir)?;
    Ok(Forgotten {
        removed: doomed,
        freed,
        backup: PathBuf::from(record.backup),
    })
}

/// Refuses a start while an upgrade or its rollback is cut (§7), or
/// `data.next/` exists without `data/`. The caller holds `setup.lock`.
pub(crate) fn check_record(dir: &Path) -> Result<(), EmbeddedError> {
    if let Some(record) = read_record(dir)? {
        if record.state != State::Upgraded {
            return Err(refuse_record(dir, &record));
        }
    }
    let (next, data) = (dir.join(DATA_NEXT), dir.join("data"));
    if next.exists() && !data.exists() {
        return Err(EmbeddedError::Config {
            message: format!(
                "{} exists and {} does not: an upgrade stopped during its swap",
                next.display(),
                data.display()
            ),
            help: format!(
                "rename {} to {} when it holds the upgraded cluster, or delete it to start with \
                 an empty one",
                next.display(),
                data.display()
            ),
        });
    }
    Ok(())
}

/// The refusal of a record in `state`, with the way out.
fn refuse_record(dir: &Path, record: &Record) -> EmbeddedError {
    let path = dir.join(UPGRADE_RECORD);
    let (message, help) = match record.state {
        State::Upgrading => (
            format!(
                "{} says a db-upgrade stopped during pg_upgrade ({} mode)",
                path.display(),
                record.mode
            ),
            if record.mode.keeps_old() {
                "data/ is the old cluster, whole: run `db-upgrade` again, or start the old \
                 binary"
                    .to_string()
            } else {
                format!(
                    "data/ may be changed: restore {} into a new cluster (`db-restore`), or start \
                     the old binary on data/ when its pg_controldata reads it; then delete {} and \
                     {}",
                    record.backup,
                    dir.join(DATA_NEXT).display(),
                    path.display()
                )
            },
        ),
        State::Swapping => (
            format!(
                "{} says a db-upgrade stopped during its swap",
                path.display()
            ),
            "run `db-upgrade --resume` with the application stopped, which finishes the swap"
                .to_string(),
        ),
        State::RollingBack => (
            format!(
                "{} says a db-upgrade --rollback stopped during its swap",
                path.display()
            ),
            "run `db-upgrade --rollback` again with the application stopped, which finishes it"
                .to_string(),
        ),
        State::Upgraded => (
            format!(
                "{} says the extensions of the upgrade to Postgres {} are not updated yet",
                path.display(),
                record.new_version
            ),
            "run `db-upgrade --resume` with the application stopped".to_string(),
        ),
    };
    EmbeddedError::Config { message, help }
}

fn no_upgrade(dir: &Path) -> EmbeddedError {
    EmbeddedError::Config {
        message: format!(
            "{} does not exist: no upgrade is recorded",
            dir.join(UPGRADE_RECORD).display()
        ),
        help: "--rollback and --forget-old act on the last db-upgrade, until --forget-old"
            .to_string(),
    }
}

/// `name` under `dir`, or `name-2`, `name-3`… when it is taken.
fn free_name(dir: &Path, name: &str) -> String {
    let mut candidate = name.to_string();
    let mut n = 1;
    while dir.join(&candidate).exists() {
        n += 1;
        candidate = format!("{name}-{n}");
    }
    candidate
}

/// Step 1: the old binaries. A complete `server/<old major>.*/`, the newest
/// first; else the previous release, extracted from the archive
/// `upgrade_archive` names once it matches its pin.
fn old_binaries(
    dir: &Path,
    old_major: u32,
    config: &EmbeddedConfig,
) -> Result<(PathBuf, String), EmbeddedError> {
    let server = dir.join("server");
    let mut found: Vec<(Vec<u64>, String)> = std::fs::read_dir(&server)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|name| super::major_of(name) == old_major && !name.starts_with('.'))
        .filter(|name| has_binaries(&server.join(name).join("bin"), OLD_BINARIES))
        .filter_map(|name| {
            let parts: Option<Vec<u64>> = name.split('.').map(|p| p.parse().ok()).collect();
            parts.map(|parts| (parts, name))
        })
        .collect();
    found.sort();
    if let Some((_, name)) = found.pop() {
        return Ok((server.join(&name).join("bin"), name));
    }
    let Some(archive) = config
        .upgrade_archive
        .clone()
        .filter(|file| !file.as_os_str().is_empty())
    else {
        return Err(EmbeddedError::Config {
            message: format!(
                "no Postgres {old_major} binaries under {}, and no `upgrade_archive`",
                server.display()
            ),
            help: format!(
                "pass --db_embedded.upgrade_archive=<file> with {} from {}/releases/tag/{}; \
                 its SHA-256 must be {}",
                PREVIOUS.archive_name(),
                theseus::URL,
                PREVIOUS.version,
                PREVIOUS
                    .pinned(postgresql_archive::matcher::target())
                    .unwrap_or("(no archive for this target)")
            ),
        });
    };
    let bytes = std::fs::read(&archive).map_err(|e| EmbeddedError::Install {
        version: PREVIOUS.version,
        message: format!("`upgrade_archive` names {}: {e}", archive.display()),
        help: format!("set it to the path of {}", PREVIOUS.archive_name()),
    })?;
    verify(&bytes, PREVIOUS)?;
    let installed = server.join(PREVIOUS.version);
    let partial = server.join(format!(".{}.partial", PREVIOUS.version));
    let _ = std::fs::remove_dir_all(&partial);
    let _ = std::fs::remove_dir_all(&installed);
    std::fs::create_dir_all(&server).map_err(|e| io(&server, e))?;
    let target = partial.clone();
    super::on_own_runtime(move |runtime| {
        runtime
            .block_on(postgresql_archive::extract(theseus::URL, &bytes, &target))
            .map(|_| ())
            .map_err(|e| EmbeddedError::Install {
                version: PREVIOUS.version,
                message: e.to_string(),
                help: "delete the archive and download it again".to_string(),
            })
    })?;
    std::fs::rename(&partial, &installed).map_err(|e| io(&installed, e))?;
    Ok((installed.join("bin"), PREVIOUS.version.to_string()))
}

/// The new release's binaries, installed when missing, with the ones an
/// upgrade runs.
fn new_binaries(config: &EmbeddedConfig) -> Result<PathBuf, EmbeddedError> {
    let dir = super::absolute(&config.dir)?;
    let server = dir.join("server");
    let (task_config, task_server) = (config.clone(), server.clone());
    super::on_own_runtime(move |runtime| runtime.block_on(install(&task_server, &task_config)))?;
    let bin = server.join(CURRENT.version).join("bin");
    if !has_binaries(&bin, NEW_BINARIES) {
        return Err(EmbeddedError::Install {
            version: CURRENT.version,
            message: format!("{} lacks one of {}", bin.display(), NEW_BINARIES.join(", ")),
            help: format!(
                "delete {} and run the command again: it is extracted from the archive",
                bin.parent().unwrap_or(&bin).display()
            ),
        });
    }
    Ok(bin)
}

fn has_binaries(bin: &Path, names: &[&str]) -> bool {
    names
        .iter()
        .all(|name| std::fs::metadata(program(bin, name)).is_ok_and(|m| m.is_file() && m.len() > 0))
}

fn program(bin: &Path, name: &str) -> PathBuf {
    bin.join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
}

/// What `pg_controldata` says of a cluster that an upgrade needs.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Control {
    /// `Database cluster state`: `shut down`, `in production`, …
    state: String,
    /// `Data page checksum version` is not 0.
    checksums: bool,
}

fn control(bin: &Path, data: &Path) -> Result<Control, EmbeddedError> {
    let binary = program(bin, "pg_controldata");
    let out = Command::new(&binary)
        .env("LC_ALL", "C")
        .env("LANG", "C")
        .arg(data)
        .output()
        .map_err(|e| server_error("read the old cluster", format!("{}: {e}", binary.display())))?;
    let text = String::from_utf8_lossy(&out.stdout);
    match parse_control(&text) {
        Some(control) if out.status.success() => Ok(control),
        _ => Err(EmbeddedError::Server {
            action: "read the old cluster",
            message: String::from_utf8_lossy(&out.stderr).trim().to_string(),
            help: format!("pg_controldata could not read {}", data.display()),
        }),
    }
}

fn parse_control(text: &str) -> Option<Control> {
    let field = |label: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(label))
            .map(|rest| rest.trim_start_matches(':').trim().to_string())
    };
    Some(Control {
        state: field("Database cluster state")?,
        checksums: field("Data page checksum version")? != "0",
    })
}

/// Step 3: `initdb` into `next` with the superuser and password of the old
/// cluster and its checksum state, then `scram_only` on `pg_hba.conf`.
/// Encoding and locale need not match: `pg_upgrade` 16 and later gives the
/// new `template0` the old one's (E71).
fn initdb(
    bin: &Path,
    dir: &Path,
    next: &Path,
    password: &str,
    checksums: bool,
) -> Result<(), EmbeddedError> {
    let file = dir.join("password.upgrade");
    write_private(&file, password).map_err(|e| io(&file, e))?;
    let mut command = Command::new(program(bin, "initdb"));
    command
        .env("LC_ALL", "C")
        .env("LANG", "C")
        .arg("-D")
        .arg(next)
        .args([
            "-U",
            postgresql_embedded::BOOTSTRAP_SUPERUSER,
            "--auth=password",
        ])
        .arg(format!("--pwfile={}", file.display()))
        .args(["-E", "UTF8"])
        .arg(if checksums {
            "--data-checksums"
        } else {
            "--no-data-checksums"
        });
    let ran = run_to_end(command, None);
    let _ = std::fs::remove_file(&file);
    ran.map_err(|output| EmbeddedError::Server {
        action: "make the new cluster",
        message: output,
        help: "initdb refuses to run as root; check the free space of `dir`".to_string(),
    })?;
    let hba = next.join("pg_hba.conf");
    let text = std::fs::read_to_string(&hba).map_err(|e| io(&hba, e))?;
    std::fs::write(&hba, scram_only(&text)).map_err(|e| io(&hba, e))
}

/// Step 4: `pg_upgrade --check` in `mode`, or in clone mode then copy mode
/// when no mode is typed. Returns the mode that passed.
fn check(
    dir: &Path,
    old_bin: &Path,
    new_bin: &Path,
    password: &str,
    mode: Option<UpgradeMode>,
    log: &Path,
) -> Result<UpgradeMode, EmbeddedError> {
    let next = dir.join(DATA_NEXT);
    let checked = |mode| {
        if mode == UpgradeMode::Copy {
            enough_space(dir)?;
        }
        pg_upgrade(dir, old_bin, new_bin, password, mode, true, log)
            .map(|_| mode)
            .map_err(|output| check_failed(dir, &next, &output, mode))
    };
    if let Some(mode) = mode {
        return checked(mode);
    }
    match pg_upgrade(
        dir,
        old_bin,
        new_bin,
        password,
        UpgradeMode::Clone,
        true,
        log,
    ) {
        Ok(_) => Ok(UpgradeMode::Clone),
        Err(output) if cannot_clone(&output) => checked(UpgradeMode::Copy),
        Err(output) => Err(check_failed(dir, &next, &output, UpgradeMode::Clone)),
    }
}

/// Whether `pg_upgrade --clone` failed because the file system cannot
/// clone.
fn cannot_clone(output: &str) -> bool {
    output.contains("could not clone file") || output.contains("cloning not supported")
}

fn check_failed(dir: &Path, next: &Path, output: &str, mode: UpgradeMode) -> EmbeddedError {
    EmbeddedError::Server {
        action: "check the upgrade",
        message: format!(
            "pg_upgrade --check ({mode} mode) failed:\n{}",
            failure_text(next, output)
        ),
        help: format!(
            "nothing changed: fix what the check names (a missing library, a prepared \
             transaction, an incompatible type) and run `db-upgrade --check` again; {} has the \
             whole log",
            dir.join("upgrade.log").display()
        ),
    }
}

/// Refuses a copy upgrade when the free space of `dir` is under 1.1 times
/// the size of `data/`.
fn enough_space(dir: &Path) -> Result<(), EmbeddedError> {
    let need = dir_size(&dir.join("data"));
    let free = free_bytes(dir).unwrap_or(u64::MAX);
    if room_for_copy(free, need) {
        return Ok(());
    }
    Err(EmbeddedError::Config {
        message: format!(
            "a copy upgrade needs {} free beside data/, and {} has {}",
            human(need + need / 10),
            dir.display(),
            human(free)
        ),
        help: "free space on the volume, or take a backup and run `db-upgrade --mode=link`: no \
               disk, and no rollback but the backup"
            .to_string(),
    })
}

/// Whether `free` bytes hold a copy of `size` bytes with a tenth to spare.
fn room_for_copy(free: u64, size: u64) -> bool {
    u128::from(free) * 10 >= u128::from(size) * 11
}

#[cfg(unix)]
fn free_bytes(dir: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::zeroed();
    // SAFETY: `path` is a NUL-terminated string that lives for the call,
    // and `stat` is a buffer of the type `statvfs` writes.
    let done = unsafe { libc::statvfs(path.as_ptr(), stat.as_mut_ptr()) };
    if done != 0 {
        return None;
    }
    // SAFETY: `statvfs` returned 0, so it filled the buffer.
    let stat = unsafe { stat.assume_init() };
    #[allow(clippy::useless_conversion)]
    Some(u64::from(stat.f_bavail).saturating_mul(u64::from(stat.f_frsize)))
}

#[cfg(not(unix))]
fn free_bytes(_dir: &Path) -> Option<u64> {
    None
}

/// The arguments of `pg_upgrade`.
fn pg_upgrade_args(
    dir: &Path,
    old_bin: &Path,
    new_bin: &Path,
    socket: &Path,
    mode: UpgradeMode,
    check: bool,
) -> Vec<std::ffi::OsString> {
    let mut args: Vec<std::ffi::OsString> = vec![
        "--old-bindir".into(),
        old_bin.into(),
        "--new-bindir".into(),
        new_bin.into(),
        "--old-datadir".into(),
        dir.join("data").into(),
        "--new-datadir".into(),
        dir.join(DATA_NEXT).into(),
        "--socketdir".into(),
        socket.into(),
        // The socket directory is private: no other server holds a port.
        "--old-port".into(),
        "50432".into(),
        "--new-port".into(),
        "50433".into(),
        "--username".into(),
        postgresql_embedded::BOOTSTRAP_SUPERUSER.into(),
        mode.flag().into(),
    ];
    if check {
        args.push("--check".into());
    }
    args
}

/// Runs `pg_upgrade` in `dir` (it writes its scripts into its working
/// directory), its output appended to `log`. `Ok` with the output, or `Err`
/// with it.
fn pg_upgrade(
    dir: &Path,
    old_bin: &Path,
    new_bin: &Path,
    password: &str,
    mode: UpgradeMode,
    check: bool,
    log: &Path,
) -> Result<String, String> {
    let socket = SocketDir::new().map_err(|e| e.to_string())?;
    let mut command = Command::new(program(new_bin, "pg_upgrade"));
    command
        .current_dir(dir)
        .env("PGPASSWORD", password)
        .env("LC_ALL", "C")
        .env("LANG", "C")
        .args(pg_upgrade_args(
            dir,
            old_bin,
            new_bin,
            socket.path(),
            mode,
            check,
        ));
    run_to_end(command, Some(log))
}

/// The last lines of `output`, and the files `pg_upgrade` writes into
/// `<next>/pg_upgrade_output.d/` to name what failed.
fn failure_text(next: &Path, output: &str) -> String {
    let lines: Vec<&str> = output.lines().filter(|l| !l.trim().is_empty()).collect();
    let mut text = lines[lines.len().saturating_sub(15)..].join("\n");
    let mut files = Vec::new();
    collect_txt(&next.join("pg_upgrade_output.d"), &mut files);
    files.sort();
    for file in files {
        if let Ok(body) = std::fs::read_to_string(&file) {
            let body: String = body.chars().take(2000).collect();
            text.push_str(&format!("\n{}:\n{}", file.display(), body.trim_end()));
        }
    }
    text
}

fn collect_txt(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if path.file_name().is_some_and(|n| n != "log") {
                collect_txt(&path, out);
            }
        } else if path.extension().is_some_and(|e| e == "txt") {
            out.push(path);
        }
    }
}

/// Step 5: a `pg_dump --format=custom` of the database, by the old
/// binaries on the old cluster, written aside and renamed (mode `0600`).
fn dump(
    old_bin: &Path,
    data: &Path,
    file: &Path,
    password: &str,
    config: &EmbeddedConfig,
    log: &Path,
) -> Result<(), EmbeddedError> {
    let server = ChildServer::start(old_bin, data, log)?;
    server.wait_ready(password, config.timeout)?;
    let aside = file.with_extension("partial");
    let mut command = Command::new(program(old_bin, "pg_dump"));
    command
        .env("PGPASSWORD", password)
        .arg("--host")
        .arg(server.socket.path())
        .args(["--port", &ChildServer::PORT.to_string()])
        .args(["--username", postgresql_embedded::BOOTSTRAP_SUPERUSER])
        .args(["--no-password", "--format=custom", "--file"])
        .arg(&aside)
        .arg(&config.database);
    let dumped = run_to_end(command, None);
    let stopped = server.stop(config.timeout);
    if let Err(output) = dumped {
        let _ = std::fs::remove_file(&aside);
        return Err(EmbeddedError::Server {
            action: "back up before the upgrade",
            message: output,
            help: "nothing changed: fix what pg_dump says and run db-upgrade again".to_string(),
        });
    }
    stopped?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&aside, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::rename(&aside, file).map_err(|e| io(file, e))
}

/// Step 8: on the new cluster, `ALTER EXTENSION … UPDATE` in each database
/// that takes connections, for each extension whose installed version is
/// not the default. Then the record says so.
fn finish(
    dir: &Path,
    new_bin: &Path,
    password: &str,
    config: &EmbeddedConfig,
    record: &mut Record,
) -> Result<Vec<String>, EmbeddedError> {
    let server = ChildServer::start(new_bin, &dir.join("data"), &dir.join("upgrade.log"))?;
    server.wait_ready(password, config.timeout)?;
    let mut updated = Vec::new();
    let databases = server.psql(
        password,
        "postgres",
        "SELECT datname FROM pg_database WHERE datallowconn ORDER BY datname",
    )?;
    for database in databases.lines().filter(|l| !l.is_empty()) {
        let stale = server.psql(
            password,
            database,
            "SELECT name || '|' || installed_version || '|' || default_version \
             FROM pg_available_extensions WHERE installed_version IS NOT NULL \
             AND installed_version <> default_version ORDER BY name",
        )?;
        for line in stale.lines().filter(|l| !l.is_empty()) {
            let mut parts = line.split('|');
            let (Some(name), Some(from), Some(to)) = (parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            let sql = format!("ALTER EXTENSION \"{}\" UPDATE", name.replace('"', "\"\""));
            server.psql(password, database, &sql)?;
            updated.push(format!("{database}.{name} {from} -> {to}"));
        }
    }
    server.stop(config.timeout)?;
    record.extensions_pending = false;
    write_record(dir, record)?;
    Ok(updated)
}

/// The statistics pass of the first start after an upgrade (E29, E74):
/// `vacuumdb --all --analyze-in-stages --missing-stats-only` in the
/// background, a child in its own process group. When it succeeds, the
/// record says so; a stop of the server ends it first, and the next start
/// runs it again.
pub(crate) struct StatsPass {
    child: Arc<Mutex<Child>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl StatsPass {
    /// Starts the pass when the record of `dir` asks for it.
    pub(crate) fn start_if_pending(
        dir: &Path,
        port: u16,
        password: &str,
        socket: Option<&Path>,
    ) -> Option<Self> {
        let record = read_record(dir).ok().flatten()?;
        if record.state != State::Upgraded || !record.stats_pending {
            return None;
        }
        let log = dir.join("upgrade-stats.log");
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log)
            .ok()?;
        let err = file.try_clone().ok()?;
        let mut command = super::client(dir, "vacuumdb", port, password, socket);
        command
            .args(["--all", "--analyze-in-stages", "--missing-stats-only"])
            .stdin(Stdio::null())
            .stdout(Stdio::from(file))
            .stderr(Stdio::from(err));
        own_group(&mut command);
        let child = match command.spawn() {
            Ok(child) => child,
            Err(e) => {
                eprintln!("db_embedded: the statistics pass did not start: {e}");
                return None;
            }
        };
        let child = Arc::new(Mutex::new(child));
        let stop = Arc::new(AtomicBool::new(false));
        let (watched, flag, dir) = (child.clone(), stop.clone(), dir.to_path_buf());
        let thread = std::thread::spawn(move || {
            while !flag.load(Ordering::Acquire) {
                let status = watched
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .try_wait()
                    .ok()
                    .flatten();
                if let Some(status) = status {
                    if status.success() {
                        if let Ok(Some(mut record)) = read_record(&dir) {
                            record.stats_pending = false;
                            let _ = write_record(&dir, &record);
                        }
                    } else {
                        eprintln!(
                            "db_embedded: the statistics pass failed ({status}); read {}; the \
                             next start runs it again",
                            dir.join("upgrade-stats.log").display()
                        );
                    }
                    return;
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        });
        Some(Self {
            child,
            stop,
            thread: Some(thread),
        })
    }

    /// Ends the pass when it still runs, by its group.
    pub(crate) fn finish(mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        let mut child = self.child.lock().unwrap_or_else(PoisonError::into_inner);
        if child.try_wait().ok().flatten().is_none() {
            kill_group(&mut child);
        }
    }
}

/// Runs `command` to its end, in a process group of its own, stdin closed.
/// Its stdout and stderr go to `log` (appended) when given, and come back
/// as text: `Ok` on a zero exit, `Err` otherwise.
pub(crate) fn run_to_end(mut command: Command, log: Option<&Path>) -> Result<String, String> {
    let name = command.get_program().to_string_lossy().into_owned();
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    own_group(&mut command);
    let child = command.spawn().map_err(|e| format!("{name}: {e}"))?;
    let mut guard = GroupGuard(Some(child));
    let out = guard
        .0
        .take()
        .expect("spawned")
        .wait_with_output()
        .map_err(|e| format!("{name}: {e}"))?;
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    if let Some(log) = log {
        use std::io::Write;
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log)
        {
            let _ = writeln!(file, "$ {name}\n{text}");
        }
    }
    if out.status.success() {
        Ok(text)
    } else {
        Err(format!("{name} ({}):\n{}", out.status, text.trim()))
    }
}

/// A child that is killed by its group on drop, unless taken.
struct GroupGuard(Option<Child>);

impl Drop for GroupGuard {
    fn drop(&mut self) {
        if let Some(child) = &mut self.0 {
            kill_group(child);
        }
    }
}

fn own_group(command: &mut Command) {
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(command, 0);
    #[cfg(not(unix))]
    let _ = command;
}

/// A SIGKILL to the child's process group, then a wait for the leader.
#[cfg(unix)]
fn kill_group(child: &mut Child) {
    if let Ok(group) = libc::pid_t::try_from(child.id()) {
        // SAFETY: `killpg` reads no memory. The group id is the leader's pid
        // (`process_group(0)`), and the leader is not reaped yet, so the
        // group is the child's and no other.
        unsafe {
            libc::killpg(group, libc::SIGKILL);
        }
    }
    let _ = child.wait();
}

#[cfg(not(unix))]
fn kill_group(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// A private directory for a socket, removed on drop: in the temporary
/// directory, or in `/tmp` when that path is too long for a socket.
struct SocketDir(PathBuf);

impl SocketDir {
    fn new() -> Result<Self, EmbeddedError> {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let name = format!(
            "brocanth-up-{}-{}",
            std::process::id(),
            COUNT.fetch_add(1, Ordering::Relaxed)
        );
        for parent in [std::env::temp_dir(), PathBuf::from("/tmp")] {
            let dir = parent.join(&name);
            if dir.as_os_str().len() + "/.s.PGSQL.50433".len() > super::SOCKET_PATH_MAX {
                continue;
            }
            let mut builder = std::fs::DirBuilder::new();
            #[cfg(unix)]
            std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
            if builder.create(&dir).is_ok() {
                return Ok(Self(dir));
            }
        }
        Err(EmbeddedError::Config {
            message: "no directory for a socket: the temporary directory's path is too long, and \
                      /tmp cannot be written"
                .to_string(),
            help: "set TMPDIR to a short directory this process can write".to_string(),
        })
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for SocketDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `postgres` on a data directory, a child in its own process group, on a
/// private socket and no TCP port: the old cluster for the dump, the new
/// one for the extension updates.
struct ChildServer {
    child: Child,
    bin: PathBuf,
    log: PathBuf,
    socket: SocketDir,
}

impl ChildServer {
    /// The socket's port number: the directory is private.
    const PORT: u16 = 5432;

    fn start(bin: &Path, data: &Path, log: &Path) -> Result<Self, EmbeddedError> {
        let socket = SocketDir::new()?;
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log)
            .map_err(|e| io(log, e))?;
        let err = file.try_clone().map_err(|e| io(log, e))?;
        let mut command = Command::new(program(bin, "postgres"));
        command.arg("-D").arg(data);
        for (name, value) in [
            ("listen_addresses", String::new()),
            (
                "unix_socket_directories",
                socket.path().display().to_string(),
            ),
            ("port", Self::PORT.to_string()),
            ("lc_messages", "C".to_string()),
            ("logging_collector", "off".to_string()),
            ("archive_mode", "off".to_string()),
        ] {
            command.arg("-c").arg(format!("{name}={value}"));
        }
        command
            .stdin(Stdio::null())
            .stdout(Stdio::from(file))
            .stderr(Stdio::from(err));
        own_group(&mut command);
        let child = command.spawn().map_err(|e| {
            server_error(
                "start a server for the upgrade",
                format!("{}: {e}", program(bin, "postgres").display()),
            )
        })?;
        Ok(Self {
            child,
            bin: bin.to_path_buf(),
            log: log.to_path_buf(),
            socket,
        })
    }

    fn wait_ready(&self, password: &str, timeout: Duration) -> Result<(), EmbeddedError> {
        let deadline = Instant::now() + timeout;
        loop {
            match self.psql(password, "postgres", "SELECT 1") {
                Ok(_) => return Ok(()),
                Err(e) if Instant::now() >= deadline => return Err(e),
                Err(_) => std::thread::sleep(Duration::from_millis(200)),
            }
        }
    }

    fn psql(&self, password: &str, database: &str, sql: &str) -> Result<String, EmbeddedError> {
        let mut command = Command::new(program(&self.bin, "psql"));
        command
            .env("PGPASSWORD", password)
            .env("PGCONNECT_TIMEOUT", "10")
            .args(["-X", "-A", "-t", "-q", "-v", "ON_ERROR_STOP=1", "-h"])
            .arg(self.socket.path())
            .args([
                "-p",
                &Self::PORT.to_string(),
                "-U",
                postgresql_embedded::BOOTSTRAP_SUPERUSER,
                "-d",
                database,
                "-c",
                sql,
            ]);
        run_to_end(command, None).map_err(|output| EmbeddedError::Server {
            action: "run a statement for the upgrade",
            message: output,
            help: format!("read the server's log, {}", self.log.display()),
        })
    }

    /// A fast shutdown: SIGINT to the postmaster. Past `timeout`, the group
    /// gets a SIGKILL, and the error says so.
    fn stop(mut self, timeout: Duration) -> Result<(), EmbeddedError> {
        #[cfg(unix)]
        if let Ok(pid) = libc::pid_t::try_from(self.child.id()) {
            // SAFETY: `kill` reads no memory; the pid is this process's own
            // child, not yet reaped.
            unsafe {
                libc::kill(pid, libc::SIGINT);
            }
        }
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if self.child.try_wait().ok().flatten().is_some() {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        kill_group(&mut self.child);
        Err(server_error(
            "stop a server for the upgrade",
            format!(
                "it did not stop in {}s, and was killed; read {}",
                timeout.as_secs(),
                self.log.display()
            ),
        ))
    }
}

impl Drop for ChildServer {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            kill_group(&mut self.child);
        }
    }
}

/// The step after the renames that `states` describe: for each rename in
/// order, whether its source and its target exist. A pure function, so a
/// crash after any step finds the next one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RenameStep {
    /// Run this rename.
    Rename(usize),
    /// Every rename is done.
    Done,
    /// This rename can neither run nor be done: a person moved a directory.
    Stuck(usize),
}

fn next_rename(states: &[(bool, bool)]) -> RenameStep {
    // A rename is done when its source is gone and its target exists; a
    // later rename may make its source again (`data`), so the last done one
    // counts.
    let next = states
        .iter()
        .rposition(|&(from, to)| !from && to)
        .map_or(0, |i| i + 1);
    match states.get(next) {
        None => RenameStep::Done,
        Some(&(true, false)) => RenameStep::Rename(next),
        Some(_) => RenameStep::Stuck(next),
    }
}

/// Applies at most `steps` renames of `renames` under `dir`, each followed
/// by an `fsync` of `dir`. A test stops it early, as a crash would.
fn drive(dir: &Path, renames: &[[String; 2]], steps: usize) -> Result<(), EmbeddedError> {
    for _ in 0..steps {
        let states: Vec<(bool, bool)> = renames
            .iter()
            .map(|[from, to]| (dir.join(from).exists(), dir.join(to).exists()))
            .collect();
        match next_rename(&states) {
            RenameStep::Done => return Ok(()),
            RenameStep::Rename(i) => {
                let [from, to] = &renames[i];
                std::fs::rename(dir.join(from), dir.join(to))
                    .map_err(|e| io(&dir.join(from), e))?;
                sync_dir(dir)?;
            }
            RenameStep::Stuck(i) => {
                let [from, to] = &renames[i];
                return Err(EmbeddedError::Config {
                    message: format!(
                        "{} names the rename of {from} to {to}, and {from} {} while {to} {}",
                        dir.join(UPGRADE_RECORD).display(),
                        if states[i].0 { "exists" } else { "is missing" },
                        if states[i].1 { "exists" } else { "is missing" },
                    ),
                    help: format!(
                        "finish the renames by hand, in this order: {}; then delete {} when \
                         the last one makes data/ the cluster you want",
                        renames
                            .iter()
                            .map(|[f, t]| format!("{f} -> {t}"))
                            .collect::<Vec<_>>()
                            .join(", "),
                        dir.join(UPGRADE_RECORD).display()
                    ),
                });
            }
        }
    }
    Ok(())
}

fn read_record(dir: &Path) -> Result<Option<Record>, EmbeddedError> {
    let path = dir.join(UPGRADE_RECORD);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io(&path, e)),
    };
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|e| EmbeddedError::Config {
            message: format!("{} does not read: {e}", path.display()),
            help: "an upgrade wrote it: data/ is the cluster that PG_VERSION names, data.pg<old>/ \
                   the old one; delete the file once data/ is the cluster you want"
                .to_string(),
        })
}

/// Writes the record aside, syncs it, renames it in, and syncs `dir`.
fn write_record(dir: &Path, record: &Record) -> Result<(), EmbeddedError> {
    let path = dir.join(UPGRADE_RECORD);
    let aside = dir.join(format!("{UPGRADE_RECORD}.partial"));
    let body = serde_json::to_vec_pretty(record).expect("plain data serialises");
    let written = (|| {
        use std::io::Write;
        let mut file = std::fs::File::create(&aside)?;
        file.write_all(&body)?;
        file.sync_all()?;
        std::fs::rename(&aside, &path)
    })();
    written.map_err(|e| io(&path, e))?;
    sync_dir(dir)
}

fn sync_dir(dir: &Path) -> Result<(), EmbeddedError> {
    #[cfg(unix)]
    {
        std::fs::File::open(dir)
            .and_then(|d| d.sync_all())
            .map_err(|e| io(dir, e))
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        Ok(())
    }
}

fn remove_dir(path: &Path) -> Result<(), EmbeddedError> {
    match std::fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(io(path, e)),
    }
}

fn remove_file(path: &Path) -> Result<(), EmbeddedError> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(io(path, e)),
    }
}

/// The bytes the files under `path` hold; links are not followed.
fn dir_size(path: &Path) -> u64 {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return 0;
    };
    if !meta.is_dir() {
        return meta.len();
    }
    std::fs::read_dir(path)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| dir_size(&entry.path()))
        .sum()
}

/// `bytes` as `12.3 MB`.
fn human(bytes: u64) -> String {
    let units = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1000.0 && unit < units.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", units[unit])
    }
}

fn io(path: &Path, source: std::io::Error) -> EmbeddedError {
    EmbeddedError::Io {
        path: path.display().to_string(),
        source,
        help: "check the directory's permissions and free space; `db-upgrade --resume` finishes \
               a swap the record names",
    }
}

fn server_error(action: &'static str, message: String) -> EmbeddedError {
    EmbeddedError::Server {
        action,
        message,
        help: "check that the binaries are installed; Postgres refuses to run as root".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("brocanth-up-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a temporary directory");
        dir
    }

    #[test]
    fn modes_and_triggers_parse_and_refuse_with_help() {
        for mode in ["clone", "copy", "link", "swap"] {
            assert_eq!(mode.parse::<UpgradeMode>().unwrap().name(), mode);
        }
        assert!("clone".parse::<UpgradeMode>().unwrap().keeps_old());
        assert!("copy".parse::<UpgradeMode>().unwrap().keeps_old());
        assert!(!"link".parse::<UpgradeMode>().unwrap().keeps_old());
        assert!(!"swap".parse::<UpgradeMode>().unwrap().keeps_old());
        let refused = "fast".parse::<UpgradeMode>().unwrap_err().to_string();
        assert!(refused.contains("help:"), "{refused}");
        assert_eq!(
            "on-start".parse::<UpgradeTrigger>().unwrap(),
            UpgradeTrigger::OnStart
        );
        assert_eq!(
            "command".parse::<UpgradeTrigger>().unwrap(),
            UpgradeTrigger::Command
        );
        let refused = "always".parse::<UpgradeTrigger>().unwrap_err().to_string();
        assert!(refused.contains("help:"), "{refused}");
    }

    #[test]
    fn the_arguments_name_both_clusters_the_socket_and_the_mode() {
        let args = pg_upgrade_args(
            Path::new("/v"),
            Path::new("/v/server/17.12.0/bin"),
            Path::new("/v/server/18.7.0/bin"),
            Path::new("/tmp/s"),
            UpgradeMode::Clone,
            true,
        );
        let text: Vec<String> = args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let pair = |flag: &str| {
            let i = text.iter().position(|a| a == flag).expect(flag);
            text[i + 1].clone()
        };
        assert_eq!(pair("--old-bindir"), "/v/server/17.12.0/bin");
        assert_eq!(pair("--new-bindir"), "/v/server/18.7.0/bin");
        assert_eq!(pair("--old-datadir"), "/v/data");
        assert_eq!(pair("--new-datadir"), "/v/data.next");
        assert_eq!(pair("--socketdir"), "/tmp/s");
        assert_eq!(pair("--username"), "postgres");
        assert!(text.contains(&"--clone".to_string()));
        assert!(text.contains(&"--check".to_string()));
        let real = pg_upgrade_args(
            Path::new("/v"),
            Path::new("/o"),
            Path::new("/n"),
            Path::new("/s"),
            UpgradeMode::Swap,
            false,
        );
        assert!(real.iter().any(|a| a == "--swap"));
        assert!(!real.iter().any(|a| a == "--check"));
        assert!(!real
            .iter()
            .any(|a| a.to_string_lossy().contains("PGPASSWORD")));
    }

    #[test]
    fn a_clone_failure_falls_back_and_a_copy_needs_room() {
        assert!(cannot_clone(
            "could not clone file between old and new data directories: Operation not supported"
        ));
        assert!(cannot_clone("file cloning not supported on this platform"));
        assert!(!cannot_clone("old cluster does not use data checksums"));
        assert!(room_for_copy(110, 100));
        assert!(!room_for_copy(109, 100));
        assert!(room_for_copy(u64::MAX, u64::MAX / 2));
    }

    #[test]
    fn pg_controldata_gives_the_state_and_the_checksums() {
        let text = "Database cluster state:               shut down\n\
                    Data page checksum version:           0\n";
        assert_eq!(
            parse_control(text),
            Some(Control {
                state: "shut down".to_string(),
                checksums: false
            })
        );
        let on = "Database cluster state: in production\nData page checksum version: 1\n";
        assert!(parse_control(on).unwrap().checksums);
        assert_eq!(parse_control("Database cluster state: shut down\n"), None);
    }

    #[test]
    fn each_rename_state_has_one_next_step() {
        use RenameStep::*;
        // data -> data.pg17, data.next -> data.
        assert_eq!(next_rename(&[(true, false), (true, true)]), Rename(0));
        assert_eq!(next_rename(&[(false, true), (true, false)]), Rename(1));
        assert_eq!(next_rename(&[(true, true), (false, true)]), Done);
        assert_eq!(next_rename(&[]), Done);
        // A person moved data.next away before the second rename.
        assert_eq!(next_rename(&[(false, true), (false, false)]), Stuck(1));
        // Nothing where the first rename starts.
        assert_eq!(next_rename(&[(false, false), (true, false)]), Stuck(0));
    }

    fn renames() -> Vec<[String; 2]> {
        vec![
            ["wal-spool".to_string(), "wal-spool.pg17".to_string()],
            ["data".to_string(), "data.pg17".to_string()],
            ["data.next".to_string(), "data".to_string()],
        ]
    }

    fn volume(name: &str) -> PathBuf {
        let dir = temp(name);
        for (sub, text) in [("data", "17"), ("data.next", "18"), ("wal-spool", "wal")] {
            std::fs::create_dir(dir.join(sub)).unwrap();
            std::fs::write(dir.join(sub).join("PG_VERSION"), text).unwrap();
        }
        dir
    }

    fn read(path: PathBuf) -> String {
        std::fs::read_to_string(path).unwrap()
    }

    #[test]
    fn a_crash_after_each_rename_is_finished_by_the_next_drive() {
        for steps in 0..=3 {
            let dir = volume(&format!("crash-{steps}"));
            drive(&dir, &renames(), steps).unwrap();
            drive(&dir, &renames(), usize::MAX).unwrap();
            assert_eq!(read(dir.join("data/PG_VERSION")), "18", "{steps}");
            assert_eq!(read(dir.join("data.pg17/PG_VERSION")), "17");
            assert_eq!(read(dir.join("wal-spool.pg17/PG_VERSION")), "wal");
            assert!(!dir.join("data.next").exists());
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn a_state_no_rename_leaves_is_refused_and_changes_nothing() {
        let dir = volume("stuck");
        drive(&dir, &renames(), 2).unwrap();
        std::fs::remove_dir_all(dir.join("data.next")).unwrap();
        let refused = drive(&dir, &renames(), usize::MAX)
            .expect_err("stuck")
            .to_string();
        assert!(refused.contains("data.next is missing"), "{refused}");
        assert!(refused.contains("help:"), "{refused}");
        assert!(dir.join("data.pg17").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn record(state: State, mode: UpgradeMode) -> Record {
        Record {
            format: 1,
            state,
            mode,
            old_version: "17.12.0".to_string(),
            new_version: "18.7.0".to_string(),
            old_data: "data.pg17".to_string(),
            spool_aside: None,
            backup: "/v/pre-upgrade-17.dump".to_string(),
            started: "20261227_101500".to_string(),
            renames: Vec::new(),
            extensions_pending: false,
            stats_pending: true,
        }
    }

    #[test]
    fn the_record_reads_back_and_a_start_refuses_a_cut_upgrade() {
        let dir = temp("record");
        assert_eq!(read_record(&dir).unwrap(), None);
        check_record(&dir).expect("no record");
        let done = record(State::Upgraded, UpgradeMode::Clone);
        write_record(&dir, &done).unwrap();
        assert_eq!(read_record(&dir).unwrap(), Some(done.clone()));
        check_record(&dir).expect("an upgraded cluster starts");
        for (state, mode, says) in [
            (
                State::Upgrading,
                UpgradeMode::Copy,
                "run `db-upgrade` again",
            ),
            (State::Upgrading, UpgradeMode::Link, "pre-upgrade-17.dump"),
            (State::Swapping, UpgradeMode::Clone, "db-upgrade --resume"),
            (State::RollingBack, UpgradeMode::Clone, "--rollback"),
        ] {
            write_record(&dir, &record(state, mode)).unwrap();
            let refused = check_record(&dir).expect_err("refused").to_string();
            assert!(refused.contains(says), "{state:?} {mode}: {refused}");
            assert!(refused.contains("help:"), "{refused}");
        }
        std::fs::write(dir.join(UPGRADE_RECORD), "not json").unwrap();
        assert!(check_record(&dir).is_err());
        std::fs::remove_file(dir.join(UPGRADE_RECORD)).unwrap();
        std::fs::create_dir(dir.join(DATA_NEXT)).unwrap();
        let refused = check_record(&dir).expect_err("no data/").to_string();
        assert!(refused.contains("data.next"), "{refused}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_taken_name_gets_a_number() {
        let dir = temp("names");
        assert_eq!(free_name(&dir, "data.pg17"), "data.pg17");
        std::fs::create_dir(dir.join("data.pg17")).unwrap();
        assert_eq!(free_name(&dir, "data.pg17"), "data.pg17-2");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_old_binaries_need_the_previous_archive_and_its_pin() {
        let dir = temp("old-bin");
        std::fs::create_dir_all(dir.join("data")).unwrap();
        let mut config = EmbeddedConfig::new(&dir, "app");
        let refused = old_binaries(&dir, 17, &config)
            .expect_err("none")
            .to_string();
        assert!(refused.contains(&PREVIOUS.archive_name()), "{refused}");
        assert!(refused.contains("upgrade_archive"), "{refused}");
        // A file that is not the release archive: nothing is extracted.
        let fake = dir.join("fake.tar.gz");
        std::fs::write(&fake, b"not the archive").unwrap();
        config.upgrade_archive = Some(fake);
        let refused = old_binaries(&dir, 17, &config)
            .expect_err("pin")
            .to_string();
        assert!(refused.contains("nothing was extracted"), "{refused}");
        assert!(!dir.join("server").join(PREVIOUS.version).exists());
        // A complete copy on the volume is taken first, the newest minor.
        for version in ["17.11.0", "17.12.0"] {
            let bin = dir.join("server").join(version).join("bin");
            std::fs::create_dir_all(&bin).unwrap();
            for name in OLD_BINARIES {
                std::fs::write(program(&bin, name), "x").unwrap();
            }
        }
        let (bin, version) = old_binaries(&dir, 17, &config).expect("found");
        assert_eq!(version, "17.12.0");
        assert!(bin.ends_with("server/17.12.0/bin"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sizes_read_as_people_write_them() {
        assert_eq!(human(512), "512 B");
        assert_eq!(human(1_500), "1.5 KB");
        assert_eq!(human(33_000_000), "33.0 MB");
    }
}
