//! A Postgres server started from the binary: for development with the
//! `db-embedded` module, and for production too with `db-embedded-prod`.
//!
//! The plugin of either module starts the server before the `db` plugin
//! opens its pool, and hands `db` the URL through [`EmbeddedUrl`]. The pool
//! stays `db`'s. This module opens no pool.
//!
//! Built on `postgresql_embedded`, with one pinned Postgres release,
//! [`POSTGRES_VERSION`], and one pinned SHA-256 per target,
//! [`ARCHIVE_SHA256`]. Every archive is checked against the pin before it
//! is extracted, whatever its source. A build needs no network. The first
//! start installs the binaries from the first of:
//!
//! 1. the archive bundled into the binary at build time
//!    (`BROCANTH_POSTGRES_BUNDLE=<file> cargo build`, see [`bundled`]);
//! 2. [`EmbeddedConfig::archive`], then the file that [`ARCHIVE_ENV`]
//!    (`BROCANTH_POSTGRES_ARCHIVE`) names;
//! 3. in [`Mode::Development`] only: the cache,
//!    `~/.theseus/postgresql/postgresql-<version>-<target>.tar.gz`, then one
//!    download from the GitHub releases of `theseus-rs/postgresql-binaries`,
//!    written to the cache. `GITHUB_TOKEN` lifts the API rate limit.
//!
//! A later start finds the binaries under `server/` and reads no archive.
//!
//! The directories, under [`EmbeddedConfig::dir`]:
//!
//! - `server/<version>/`: the extracted binaries, once (270 MB on macOS).
//! - `data/`: the cluster. It survives a restart.
//! - `password`: the superuser password, made at the first start, mode
//!   `0600`, unless [`EmbeddedConfig::superuser_password`] gives it.
//!   `app_password`: the application role's, when there is one.
//! - with [`Listen::Socket`] and no [`EmbeddedConfig::socket_dir`]: the
//!   Unix socket, `.s.PGSQL.<port>`.
//! - `setup.lock`, `users.lock`: see [`EmbeddedPostgres::start`].
//!
//! [`Mode::Development`]: one server per directory, shared. Every
//! [`EmbeddedPostgres`] on one directory shares it: the handles of one
//! process through a registry keyed by the canonical directory, the
//! processes through the two lock files. The last handle released stops it.
//!
//! [`Mode::Production`]: one process owns the server, the directory is an
//! absolute path, the start never downloads, and the server log goes to
//! stderr. `docs/embedded-postgres-production.md` has the reasons.
//!
//! Every call blocks. Each one runs on a thread of its own with its own
//! runtime, so a plugin hook calls it on any runtime, current-thread
//! included, and a command calls it with none.

use std::collections::HashMap;
use std::fs::{File, TryLockError};
use std::io::{Read, Seek, SeekFrom};
use std::mem::ManuallyDrop;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use postgresql_archive::configuration::theseus;
use postgresql_embedded::{PostgreSQL, Settings, Status, VersionReq};
use sha2::{Digest, Sha256};
use sqlx::Connection;
use thiserror::Error;

pub use crate::embedded_pins::{
    pinned_sha256, previous_pinned_sha256, ARCHIVE_SHA256, POSTGRES_VERSION,
    PREVIOUS_ARCHIVE_SHA256, PREVIOUS_VERSION,
};

pub mod replication;
pub mod standby;
pub mod upgrade;

pub use replication::{StreamingPrimary, StreamingStandby};
pub use standby::{
    check_standby_passwords, cluster_role, installed_pg_ctl, running_client, stop_cluster,
    ClusterRole, RESTORE_WAL, STANDBY_SIGNAL,
};
pub use upgrade::{UpgradeMode, UpgradeTrigger};

/// One pinned release: its version and the SHA-256 of its archive per
/// target. Every archive is checked against one before it is extracted.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Pins {
    pub(crate) version: &'static str,
    table: &'static [(&'static str, &'static str)],
}

/// The release the server runs.
pub(crate) const CURRENT: Pins = Pins {
    version: POSTGRES_VERSION,
    table: ARCHIVE_SHA256,
};

/// One release of the previous major, for `db-upgrade` (E26).
pub(crate) const PREVIOUS: Pins = Pins {
    version: PREVIOUS_VERSION,
    table: PREVIOUS_ARCHIVE_SHA256,
};

impl Pins {
    /// The major version: the first number of the version.
    pub(crate) fn major(self) -> u32 {
        major_of(self.version)
    }

    /// `postgresql-<version>-<target>.tar.gz`, the release asset's name.
    pub(crate) fn archive_name(self) -> String {
        format!(
            "postgresql-{}-{}.tar.gz",
            self.version,
            postgresql_archive::matcher::target()
        )
    }

    fn pinned(self, target: &str) -> Option<&'static str> {
        self.table
            .iter()
            .find(|(t, _)| *t == target)
            .map(|(_, hash)| *hash)
    }
}

/// The first number of a version such as `18.7.0`; 0 when it does not read.
pub(crate) fn major_of(version: &str) -> u32 {
    version
        .split('.')
        .next()
        .and_then(|m| m.parse().ok())
        .unwrap_or(0)
}

/// The variable that names an archive file to install from, in place of the
/// cache and the download: `postgresql-<POSTGRES_VERSION>-<target>.tar.gz`
/// from the releases of `theseus-rs/postgresql-binaries`.
pub const ARCHIVE_ENV: &str = "BROCANTH_POSTGRES_ARCHIVE";

/// The archive `build.rs` embedded, after it checked the pin.
#[cfg(brocanth_bundled)]
const BUNDLED: Option<&[u8]> = Some(include_bytes!(env!("BROCANTH_POSTGRES_BUNDLED_FILE")));
#[cfg(not(brocanth_bundled))]
const BUNDLED: Option<&[u8]> = None;

/// Whether this binary carries the archive: it was built with
/// `BROCANTH_POSTGRES_BUNDLE` set to the archive file. A first start then
/// reads no file and no network.
pub fn bundled() -> bool {
    BUNDLED.is_some()
}

/// The binaries a start, a backup and a restore run, `pg_controldata`,
/// which [`cluster_identity`] reads, `pg_basebackup`, which a base backup
/// runs through [`SuperuserClient`], and `pg_verifybackup` and `psql`,
/// which a point-in-time recovery and its verification run
/// (`docs/embedded-postgres-operations.md` §3.5, §3.8). A copy of
/// `server/<version>/` without one of them is not installed, and is
/// extracted again.
const REQUIRED_BINARIES: &[&str] = &[
    "postgres",
    "pg_ctl",
    "initdb",
    "pg_dump",
    "pg_restore",
    "pg_controldata",
    "pg_basebackup",
    "pg_verifybackup",
    "psql",
];

/// The directory under [`EmbeddedConfig::dir`] where a point-in-time
/// recovery builds the restored cluster before it swaps it in for `data/`
/// (`docs/embedded-postgres-operations.md` §3.5, E14).
pub const DATA_RESTORE: &str = "data.restore";

/// The marker a point-in-time recovery writes under [`EmbeddedConfig::dir`]
/// before its first rename, and removes after its last. While it exists, a
/// start is refused: the swap of `data.restore/` for `data/` is not done.
pub const RECOVER_SWAP: &str = "recover.swap";

/// The directory under [`EmbeddedConfig::dir`] where `basic_archive` copies
/// each finished WAL file, with [`EmbeddedConfig::wal_archiving`]. An
/// uploader in the application moves each file to the store and deletes it
/// (`docs/embedded-postgres-operations.md` E2, E3).
pub const WAL_SPOOL: &str = "wal-spool";

/// WAL archiving into [`WAL_SPOOL`]: Postgres copies each finished WAL file
/// there with `basic_archive` (a copy, an `fsync` and a rename, and no
/// shell), and marks it done only once the copy is durable.
///
/// Each start sets `archive_mode = on`, `archive_library = basic_archive`,
/// `basic_archive.archive_directory` and `archive_timeout` on the command
/// line. `server_settings` may not set them then, nor `archive_command` or
/// `restore_command`. Unix only (E32).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalArchiving {
    /// `archive_timeout`: the longest a quiet server keeps a WAL file open
    /// before it hands it to the archiver. It bounds what a lost volume
    /// loses. At least one second; 60 by default (E4).
    pub timeout: Duration,
}

impl Default for WalArchiving {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(60),
        }
    }
}

/// Settings [`WalArchiving`] sets: a free-form entry may not name them
/// while it is on.
const ARCHIVE_SETTINGS: &[&str] = &[
    "archive_mode",
    "archive_library",
    "archive_command",
    "archive_timeout",
    "basic_archive.archive_directory",
    "restore_command",
];

/// The URL of the running embedded server, for the `db` plugin.
///
/// The embedded plugin inserts it into the application's services in
/// `configure`. The `db` plugin, registered after it, reads it in its own
/// `configure` and opens the pool on it in place of `[db] url`.
#[derive(Clone)]
pub struct EmbeddedUrl(pub String);

impl std::fmt::Debug for EmbeddedUrl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("EmbeddedUrl").field(&"<redacted>").finish()
    }
}

/// How the server treats its directory and the other processes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    /// Every process on the directory shares one server; the last one
    /// stops it. The directory may be relative. A first start may download
    /// the archive.
    #[default]
    Development,
    /// One process owns the server: a second one is refused. The directory
    /// is an absolute path outside the temporary directory. A start never
    /// downloads and never reads the per-user cache. The server log goes to
    /// stderr.
    Production,
}

/// Where the server listens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Listen {
    /// TCP on localhost, on [`EmbeddedConfig::port`]. `listen = "tcp"`.
    #[default]
    Tcp,
    /// A Unix socket only, in [`EmbeddedConfig::socket_dir`], with no TCP
    /// port open. `listen = "socket"`. Unix only.
    Socket,
}

impl FromStr for Listen {
    type Err = EmbeddedError;

    /// `tcp` or `socket`.
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "tcp" => Ok(Self::Tcp),
            "socket" => Ok(Self::Socket),
            other => Err(EmbeddedError::Config {
                message: format!("`listen` is `{other}`"),
                help: "set `listen` under [db_embedded] to `tcp` (localhost) or `socket` (a Unix \
                       socket only)"
                    .to_string(),
            }),
        }
    }
}

/// Server settings, passed to `postgres` with `-c` at each start. `None`
/// or an empty value keeps the Postgres default, so the default
/// `ServerSettings` changes nothing.
///
/// On the command line, not in `postgresql.auto.conf`: the config stays
/// the one source, a setting removed from it goes back to the default at
/// the next start, and nothing is written into `data/`. `ALTER SYSTEM`
/// cannot override them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServerSettings {
    /// `shared_buffers`, such as `256MB`.
    pub shared_buffers: Option<String>,
    /// `max_connections`.
    pub max_connections: Option<u32>,
    /// `work_mem`, such as `16MB`.
    pub work_mem: Option<String>,
    /// `log_rotation_age`, such as `1d`. With it or
    /// [`Self::log_rotation_size`], Postgres's logging collector writes the
    /// server log to `data/log/`, one file per rotation.
    pub log_rotation_age: Option<String>,
    /// `log_rotation_size`, such as `100MB`.
    pub log_rotation_size: Option<String>,
    /// Any other setting, each `name = value`. A value may stand in single
    /// quotes, and holds no other quote. Applied last: it may replace the
    /// collector's `log_filename`, for example.
    pub other: Vec<String>,
}

/// The language of the server's messages, set at each start. The start
/// reads `data/start.log` to tell a taken port from another failure
/// ([`port_taken`]), and Postgres translates those lines under any other
/// value. A user `lc_messages` is refused, not applied after it.
const MESSAGES_LOCALE: &str = "C";

/// Settings brocanth sets itself: a free-form entry may not name them.
const OWNED_SETTINGS: &[&str] = &[
    "listen_addresses",
    "port",
    "unix_socket_directories",
    "data_directory",
    "config_file",
    "hba_file",
    "ident_file",
    "external_pid_file",
    "logging_collector",
];

/// The typed settings of [`ServerSettings`].
const TYPED_SETTINGS: &[&str] = &[
    "shared_buffers",
    "max_connections",
    "work_mem",
    "log_rotation_age",
    "log_rotation_size",
];

impl ServerSettings {
    /// Whether Postgres's logging collector runs: a rotation is set.
    pub fn collector(&self) -> bool {
        let set = |v: &Option<String>| v.as_deref().is_some_and(|v| !v.is_empty());
        set(&self.log_rotation_age) || set(&self.log_rotation_size)
    }

    /// Each setting as a name and its value, unquoted, in the order they
    /// apply.
    ///
    /// # Errors
    ///
    /// [`EmbeddedError::Config`], with a `help:` line, for an entry that is
    /// not `name = value`, names a setting brocanth sets or a typed one, or
    /// holds a quote, a line break or a NUL.
    pub fn options(&self) -> Result<Vec<(String, String)>, EmbeddedError> {
        let mut out = Vec::new();
        let typed = [
            ("shared_buffers", self.shared_buffers.clone()),
            (
                "max_connections",
                self.max_connections.map(|n| n.to_string()),
            ),
            ("work_mem", self.work_mem.clone()),
            ("log_rotation_age", self.log_rotation_age.clone()),
            ("log_rotation_size", self.log_rotation_size.clone()),
        ];
        for (name, value) in typed {
            if let Some(value) = value.filter(|v| !v.is_empty()) {
                out.push((name.to_string(), value));
            }
        }
        if self.collector() {
            // A file per rotation, under `data/log/`; Postgres deletes none.
            for (name, value) in [
                ("logging_collector", "on"),
                ("log_directory", "log"),
                ("log_filename", "postgresql-%Y-%m-%d_%H%M%S.log"),
            ] {
                out.push((name.to_string(), value.to_string()));
            }
        }
        for entry in &self.other {
            out.push(free_form_setting(entry)?);
        }
        for (name, value) in &out {
            if value.contains(['\'', '\n', '\r', '\0']) {
                return Err(EmbeddedError::Config {
                    message: format!("the value of the server setting `{name}` has a quote, a line break or a NUL"),
                    help: "give a value on one line with no quote; a whole value may stand in single quotes"
                        .to_string(),
                });
            }
        }
        Ok(out)
    }
}

/// `name = value`, the name checked, the value without its single quotes.
fn free_form_setting(entry: &str) -> Result<(String, String), EmbeddedError> {
    let help = "write each entry of `server_settings` under [db_embedded] as `name = value`, \
                with a lower-case Postgres setting name";
    let malformed = || EmbeddedError::Config {
        message: format!("the server setting `{entry}` is not `name = value`"),
        help: help.to_string(),
    };
    let (name, value) = entry.split_once('=').ok_or_else(malformed)?;
    let (name, value) = (name.trim(), value.trim());
    let fine = name.starts_with(|c: char| c.is_ascii_lowercase() || c == '_')
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '.');
    if !fine {
        return Err(malformed());
    }
    if name == "lc_messages" {
        return Err(EmbeddedError::Config {
            message: "the server setting `lc_messages` is one brocanth sets".to_string(),
            help: "remove it from `server_settings`: the server logs in English (`C`), so the \
                   start can read its log; a client may still run `SET lc_messages` in a session"
                .to_string(),
        });
    }
    if OWNED_SETTINGS.contains(&name) {
        return Err(EmbeddedError::Config {
            message: format!("the server setting `{name}` is one brocanth sets"),
            help: "remove it from `server_settings`: `listen` and `socket_dir` choose where the \
                   server listens, and a log rotation turns the collector on"
                .to_string(),
        });
    }
    if TYPED_SETTINGS.contains(&name) {
        return Err(EmbeddedError::Config {
            message: format!("the server setting `{name}` is in `server_settings`"),
            help: format!("set `{name}` under [db_embedded], and remove it from `server_settings`"),
        });
    }
    let value = value
        .strip_prefix('\'')
        .and_then(|v| v.strip_suffix('\''))
        .unwrap_or(value);
    Ok((name.to_string(), value.to_string()))
}

/// `value` as one word for the shell `pg_ctl` starts the server through:
/// as it is when it holds only safe characters, otherwise in single quotes.
/// [`ServerSettings::options`] refuses a value with a quote.
fn shell_value(value: &str) -> String {
    let safe = !value.is_empty()
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._:/+-".contains(c));
    if safe {
        value.to_string()
    } else {
        format!("'{value}'")
    }
}

/// Where the server lives and what it serves.
#[derive(Clone)]
pub struct EmbeddedConfig {
    /// The directory for the binaries, the data and the passwords. Relative
    /// to the working directory: `cargo run` starts in the project root.
    pub dir: PathBuf,
    /// The port on localhost. 0 takes a free one at each start, and another
    /// when a process takes it first. A fixed port never changes.
    pub port: u16,
    /// The database the URL names, created at the first start.
    pub database: String,
    /// The longest `initdb` or `pg_ctl` may take, each.
    pub timeout: Duration,
    /// Shared or owned. See [`Mode`].
    pub mode: Mode,
    /// An archive file to install from, checked against the pin. Before
    /// [`ARCHIVE_ENV`]; after the bundled archive.
    pub archive: Option<PathBuf>,
    /// The role the URL connects as, when it is not the superuser. The start
    /// creates it (`LOGIN CREATEROLE`, no `SUPERUSER`, `CREATEDB` or
    /// `BYPASSRLS`), gives it a password in `app_password` and makes it the
    /// owner of the database.
    pub app_role: Option<String>,
    /// The application role's password, from a secret the operator keeps.
    /// `None`: a generated one, kept in `<dir>/app_password`. Given, each
    /// start sets it on the role and removes `<dir>/app_password`. Needs
    /// [`Self::app_role`].
    pub app_password: Option<String>,
    /// TCP on localhost, or a Unix socket only.
    pub listen: Listen,
    /// The directory of the Unix socket, with [`Listen::Socket`]. `None`:
    /// [`Self::dir`]. The socket's path must fit the system's limit (103
    /// bytes on macOS, 107 on Linux): a longer one is refused at start.
    pub socket_dir: Option<PathBuf>,
    /// The superuser's password, from a secret the operator keeps. `None`:
    /// a generated one, kept in `<dir>/password`.
    ///
    /// Given, the start writes no `password` file: `initdb` reads it from a
    /// file that is removed after the first start. A value the cluster does
    /// not accept is set on it at the start, from an old password: the
    /// content of `<dir>/password`, or
    /// [`Self::superuser_password_previous`]. With neither, it is refused.
    pub superuser_password: Option<String>,
    /// The superuser's old password, to change it to
    /// [`Self::superuser_password`] on an existing cluster. Tried only when
    /// the cluster refuses the new one; harmless once the change is made.
    pub superuser_password_previous: Option<String>,
    /// Server settings and log rotation. The default changes nothing. A
    /// process that joins a running development server does not apply its
    /// own.
    pub server: ServerSettings,
    /// WAL archiving into `<dir>/wal-spool/`. `None`: off, as before. A
    /// process that joins a running development server does not apply it.
    pub wal_archiving: Option<WalArchiving>,
    /// What a start does with a cluster of the previous major: refuse and
    /// name `db-upgrade` ([`UpgradeTrigger::Command`], the default), or
    /// upgrade it first ([`UpgradeTrigger::OnStart`])
    /// (`docs/embedded-postgres-operations.md` E25).
    pub upgrade: UpgradeTrigger,
    /// The previous major's archive, for an upgrade when `server/<old>/` is
    /// gone from the volume: checked against [`PREVIOUS_ARCHIVE_SHA256`]
    /// before extraction (E26).
    pub upgrade_archive: Option<PathBuf>,
    /// Streaming replication, the primary's side: one more listen address,
    /// TLS, the `hostssl replication` lines, the replication role and the
    /// slot caps (`docs/embedded-postgres-operations.md` §4.2). `None`:
    /// localhost only, as before. Production mode only.
    pub streaming: Option<StreamingPrimary>,
    /// Streaming replication, the standby's side: on a standby, the start
    /// adds `primary_conninfo` and `primary_slot_name` beside the store's
    /// `restore_command`, and writes `<dir>/replication.pgpass`, which the
    /// stop removes (§4.2). `None`: the standby reads the store only.
    pub streaming_standby: Option<StreamingStandby>,
}

impl std::fmt::Debug for EmbeddedConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EmbeddedConfig")
            .field("dir", &self.dir)
            .field("port", &self.port)
            .field("database", &self.database)
            .field("timeout", &self.timeout)
            .field("mode", &self.mode)
            .field("archive", &self.archive)
            .field("app_role", &self.app_role)
            .field(
                "app_password",
                &self.app_password.as_ref().map(|_| "<redacted>"),
            )
            .field("listen", &self.listen)
            .field("socket_dir", &self.socket_dir)
            .field(
                "superuser_password",
                &self.superuser_password.as_ref().map(|_| "<redacted>"),
            )
            .field(
                "superuser_password_previous",
                &self
                    .superuser_password_previous
                    .as_ref()
                    .map(|_| "<redacted>"),
            )
            .field("server", &self.server)
            .field("wal_archiving", &self.wal_archiving)
            .field("upgrade", &self.upgrade)
            .field("upgrade_archive", &self.upgrade_archive)
            .field("streaming", &self.streaming)
            .field("streaming_standby", &self.streaming_standby)
            .finish()
    }
}

impl EmbeddedConfig {
    /// A development server under `dir` that serves `database`, on a free
    /// port, connected as the superuser.
    pub fn new(dir: impl Into<PathBuf>, database: impl Into<String>) -> Self {
        Self {
            dir: dir.into(),
            port: 0,
            database: database.into(),
            timeout: Duration::from_secs(60),
            mode: Mode::Development,
            archive: None,
            app_role: None,
            app_password: None,
            listen: Listen::Tcp,
            socket_dir: None,
            superuser_password: None,
            superuser_password_previous: None,
            server: ServerSettings::default(),
            wal_archiving: None,
            upgrade: UpgradeTrigger::Command,
            upgrade_archive: None,
            streaming: None,
            streaming_standby: None,
        }
    }
}

/// What went wrong while the server started or stopped.
///
/// No variant holds the URL: it carries the password.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum EmbeddedError {
    /// The configuration cannot work. Nothing started.
    #[error("embedded Postgres: {message}\nhelp: {help}")]
    Config {
        /// What is wrong.
        message: String,
        /// What to change.
        help: String,
    },
    /// The files under the directory could not be read or written.
    #[error("embedded Postgres: {path}: {source}\nhelp: {help}")]
    Io {
        /// The file or directory.
        path: String,
        /// The operating system's error.
        #[source]
        source: std::io::Error,
        /// What to check.
        help: &'static str,
    },
    /// The archive could not be read, downloaded, checked or extracted.
    #[error("embedded Postgres could not install {version}: {message}\nhelp: {help}")]
    Install {
        /// [`POSTGRES_VERSION`].
        version: &'static str,
        /// What failed.
        message: String,
        /// What to do next.
        help: String,
    },
    /// `initdb`, `pg_ctl`, a client binary or a setup statement failed.
    #[error("embedded Postgres could not {action}: {message}\nhelp: {help}")]
    Server {
        /// `start`, `stop`, `create the database`, `back up`, `restore`.
        action: &'static str,
        /// What the server or the command said.
        message: String,
        /// What to do next.
        help: String,
    },
}

/// A handle on the server of one directory. Release it with
/// [`EmbeddedPostgres::stop`]; a drop releases it too.
///
/// In [`Mode::Development`] every handle on one directory shares one
/// server, in this process and across processes, and the last handle
/// released stops it. In [`Mode::Production`] there is one handle.
pub struct EmbeddedPostgres {
    /// `None` once released.
    shared: Option<Arc<Mutex<Shared>>>,
    dir: PathBuf,
    url: String,
    redacted: String,
    data_dir: PathBuf,
    port: u16,
}

impl std::fmt::Debug for EmbeddedPostgres {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EmbeddedPostgres")
            .field("url", &self.redacted)
            .field("version", &POSTGRES_VERSION)
            .finish()
    }
}

/// The server of one directory, as this process sees it.
#[derive(Default)]
struct Shared {
    /// The handles of this process that hold the server.
    users: usize,
    /// Set while `users > 0`.
    running: Option<Running>,
}

struct Running {
    /// The settings the server answers on: the port is the real one.
    settings: Settings,
    /// A lock on `users.lock`, held while this process uses the server:
    /// shared in development, exclusive in production. The operating
    /// system drops it when the process dies.
    _in_use: File,
    /// Production: the thread that copies the server log to stderr.
    follower: Option<Follower>,
    /// The statistics pass of the first start after a major upgrade
    /// (`vacuumdb --missing-stats-only`, E29), stopped before the server.
    stats: Option<upgrade::StatsPass>,
}

/// One entry per canonical directory, for the life of the process.
fn registry(dir: &Path) -> Arc<Mutex<Shared>> {
    static REGISTRY: LazyLock<Mutex<HashMap<PathBuf, Arc<Mutex<Shared>>>>> =
        LazyLock::new(Mutex::default);
    let mut map = REGISTRY.lock().unwrap_or_else(PoisonError::into_inner);
    map.entry(dir.to_path_buf()).or_default().clone()
}

impl EmbeddedPostgres {
    /// Starts the server of `config.dir`, or joins it in development.
    ///
    /// The first start installs the binaries and initialises `data/`. Every
    /// call creates `config.database` if it is missing, and the application
    /// role when [`EmbeddedConfig::app_role`] names one.
    ///
    /// Two lock files in the directory order the processes:
    ///
    /// - `setup.lock`, exclusive, is held while a process installs,
    ///   initialises, starts, joins or stops. A second process waits for the
    ///   first to finish, and `initdb` runs once.
    /// - `users.lock` is held by each process that uses the server: shared
    ///   in development, so a second process joins; exclusive in
    ///   production, so a second process is refused. A process that dies,
    ///   `kill -9` included, drops its lock. A server that runs while nobody
    ///   holds `users.lock` is an orphan: the next start stops it and starts
    ///   it again.
    ///
    /// # Errors
    ///
    /// [`EmbeddedError`], with a `help:` line, when the configuration cannot
    /// work (a production directory that is relative, a cluster of another
    /// major version, a server another process owns, a socket path over the
    /// system's limit, a superuser password that is not the cluster's), a
    /// directory cannot be
    /// written, the archive cannot be installed or does not match its pin,
    /// the port is taken, or the server does not answer.
    pub fn start(config: &EmbeddedConfig) -> Result<Self, EmbeddedError> {
        Self::start_with(config, free_port)
    }

    /// [`EmbeddedPostgres::start`], with `pick` in place of [`free_port`]
    /// for `port = 0`. A test passes a port another process holds.
    fn start_with(
        config: &EmbeddedConfig,
        mut pick: impl FnMut() -> std::io::Result<u16> + Send + 'static,
    ) -> Result<Self, EmbeddedError> {
        if config.database.is_empty() {
            return Err(EmbeddedError::Config {
                message: "the database name is empty".to_string(),
                help: "set `database` under [db_embedded] to the name of the database to create"
                    .to_string(),
            });
        }
        if let Some(role) = &config.app_role {
            check_role_name(role)?;
        }
        if app_password(config)?.is_some() && config.app_role.is_none() {
            return Err(EmbeddedError::Config {
                message: "`app_password` is set, and no application role is".to_string(),
                help: "set `app_role` on the config, or unset `app_password`: the pool connects \
                       as the superuser"
                    .to_string(),
            });
        }
        config.server.options()?;
        check_wal_archiving(config)?;
        replication::check(config)?;
        if config.mode == Mode::Production {
            check_production_dir(&config.dir)?;
        }
        let dir = absolute(&config.dir)?;
        std::fs::create_dir_all(&dir).map_err(|source| EmbeddedError::Io {
            path: dir.display().to_string(),
            source,
            help: "set `dir` under [db_embedded] to a directory this process can write",
        })?;
        let dir = std::fs::canonicalize(&dir).map_err(|source| EmbeddedError::Io {
            path: dir.display().to_string(),
            source,
            help: "set `dir` under [db_embedded] to a directory this process can read",
        })?;
        if config.upgrade == UpgradeTrigger::OnStart && upgrade::older_major(&dir).is_some() {
            // Takes the locks itself, and does nothing when another process
            // upgraded first.
            upgrade::upgrade_on_start(config)?;
        }
        check_major(&dir.join("data"))?;
        if cluster_role(&dir) == ClusterRole::Standby {
            check_standby_passwords(config)?;
        }
        let socket = socket_dir(config, &dir)?;
        let shared = registry(&dir);
        let (config, held) = (config.clone(), shared.clone());
        let task_dir = dir.clone();
        let (url, port) = on_own_runtime(move |runtime| {
            let dir = task_dir;
            // Held to the end: the handles of this process take turns.
            let mut guard = held.lock().unwrap_or_else(PoisonError::into_inner);
            let state: &mut Shared = &mut guard;
            if config.mode == Mode::Production && state.running.is_some() {
                return Err(owned(&dir, "this process"));
            }
            let _setup = lock_file(&dir.join("setup.lock"))?;
            // Under `setup.lock`: a `db-recover` holds it from its start to
            // the end of its swap, so this sees the swap done or cut.
            check_recover_swap(&dir)?;
            upgrade::check_record(&dir)?;
            runtime.block_on(async {
                if state.running.is_none() {
                    state.running = Some(join_or_start(&dir, &config, socket, &mut pick).await?);
                }
                state.users += 1;
                let settings = state.running.as_ref().map(|r| r.settings.clone());
                let settings = settings.expect("set above");
                match connect_url(&dir, &settings, &config).await {
                    Ok(url) => Ok((url, settings.port)),
                    Err(e) => {
                        let _ = release(state, &dir).await;
                        Err(e)
                    }
                }
            })
        })?;
        let redacted = redact(&url);
        Ok(Self {
            shared: Some(shared),
            data_dir: dir.join("data"),
            dir,
            url,
            redacted,
            port,
        })
    }

    /// The URL the pool opens: user, password, port and database.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// [`Self::url`] with the password replaced, for a log line.
    pub fn redacted_url(&self) -> &str {
        &self.redacted
    }

    /// The server's version: [`POSTGRES_VERSION`].
    pub fn version(&self) -> &str {
        POSTGRES_VERSION
    }

    /// The cluster's directory.
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// The spool `basic_archive` copies finished WAL files into, with
    /// [`EmbeddedConfig::wal_archiving`]: `<dir>/wal-spool`.
    pub fn wal_spool(&self) -> PathBuf {
        self.dir.join(WAL_SPOOL)
    }

    /// The cluster's system identifier and timeline, from `pg_controldata`.
    ///
    /// # Errors
    ///
    /// See [`cluster_identity`].
    pub fn cluster(&self) -> Result<ClusterIdentity, EmbeddedError> {
        cluster_identity(&self.dir)
    }

    /// The port the server answers on, on localhost. With
    /// [`Listen::Socket`], the number in the socket's name,
    /// `.s.PGSQL.<port>`: no TCP port is open.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// What a client binary of the installed server needs to connect to
    /// this server as the superuser: `pg_basebackup` for a base backup
    /// (`docs/embedded-postgres-operations.md` §3.3). `config` is the one
    /// this server started with: it gives the password and the socket.
    ///
    /// # Errors
    ///
    /// [`EmbeddedError::Config`] when the superuser password cannot be
    /// read, or the socket directory is not one the system can bind.
    pub fn superuser_client(
        &self,
        config: &EmbeddedConfig,
    ) -> Result<SuperuserClient, EmbeddedError> {
        Ok(SuperuserClient {
            dir: self.dir.clone(),
            port: self.port,
            password: superuser_password(&self.dir, config)?.value,
            socket: socket_dir(config, &self.dir)?,
        })
    }

    /// Releases this handle. The last handle on the directory, in every
    /// process, stops the server with `pg_ctl stop -m fast` and waits for it:
    /// open connections are closed, and each transaction in flight rolls
    /// back. Close the pool first.
    ///
    /// A server that already stopped is not an error: Ctrl-C in a terminal
    /// reaches the server too, and it stops on its own.
    ///
    /// # Errors
    ///
    /// [`EmbeddedError::Server`] when the server still runs after the call.
    pub fn stop(mut self) -> Result<(), EmbeddedError> {
        self.release()
    }

    fn release(&mut self) -> Result<(), EmbeddedError> {
        let Some(shared) = self.shared.take() else {
            return Ok(());
        };
        let dir = self.dir.clone();
        on_own_runtime(move |runtime| {
            let mut guard = shared.lock().unwrap_or_else(PoisonError::into_inner);
            let _setup = lock_file(&dir.join("setup.lock"))?;
            runtime.block_on(release(&mut guard, &dir))
        })
    }
}

impl Drop for EmbeddedPostgres {
    fn drop(&mut self) {
        // A panic or an early error: release the server, and stop it when
        // this was the last handle. Nobody reads an error here.
        let _ = self.release();
    }
}

/// Installs and initialises when needed, then joins the server another
/// process runs (development), or starts it. The caller holds `setup.lock`.
///
/// `socket` is the socket's directory with [`Listen::Socket`]. Every process
/// on one `dir` must listen the same way: a process joins with its own
/// setting.
async fn join_or_start(
    dir: &Path,
    config: &EmbeddedConfig,
    socket: Option<PathBuf>,
    pick: &mut dyn FnMut() -> std::io::Result<u16>,
) -> Result<Running, EmbeddedError> {
    let password = superuser_password(dir, config)?;
    let given = password.given;
    let mut settings = Settings {
        installation_dir: dir.join("server"),
        // Generated: the file keeps it. Given: initdb reads it from a file
        // that `initialise` writes and removes.
        password_file: if given {
            dir.join("password.initdb")
        } else {
            dir.join("password")
        },
        data_dir: dir.join("data"),
        host: "localhost".to_string(),
        port: config.port,
        password: url_encoded(&password.value),
        version: pinned_version(),
        // The cluster survives the process: a stop keeps the files.
        temporary: false,
        timeout: Some(config.timeout),
        socket_dir: socket.clone(),
        ..settings_without_temp_dirs()
    };
    // `-c name=value` options, through the shell `pg_ctl` runs.
    for (name, value) in config.server.options()? {
        settings.configuration.insert(name, shell_value(&value));
    }
    // Untranslated log lines, whatever locale initdb wrote into
    // postgresql.conf: `port_taken` reads them.
    settings
        .configuration
        .insert("lc_messages".to_string(), MESSAGES_LOCALE.to_string());
    // On the command line, so no edit of postgresql.conf opens the server
    // to the network. Empty: no TCP port at all, the socket only. Streaming
    // adds its one address (§4.2).
    let listen = replication::listen_addresses(config, socket.is_some());
    settings
        .configuration
        .insert("listen_addresses".to_string(), shell_value(&listen));
    if let Some(streaming) = &config.streaming {
        for (name, value) in replication::options(streaming) {
            settings.configuration.insert(name, shell_value(&value));
        }
    }
    if let Some(archiving) = &config.wal_archiving {
        for (name, value) in archive_options(dir, archiving)? {
            settings.configuration.insert(name, shell_value(&value));
        }
    }
    // A standby replays the WAL its prefetch task puts in `restore-wal/`
    // (docs/embedded-postgres-operations.md §4.1); a streaming one streams
    // from the primary first, with the password in the passfile that libpq
    // reads (§4.2).
    if cluster_role(dir) == ClusterRole::Standby {
        for (name, value) in standby::standby_options() {
            settings.configuration.insert(name, shell_value(&value));
        }
        if let Some(standby) = &config.streaming_standby {
            replication::write_passfile(dir, &standby.password)?;
            for (name, value) in replication::standby_options(dir, standby)? {
                settings.configuration.insert(name, shell_value(&value));
            }
        }
    }
    install(&settings.installation_dir, config).await?;
    initialise(&settings, given.then_some(password.value.as_str())).await?;
    let users_file = dir.join("users.lock");
    let users = open_lock(&users_file)?;
    let lock_io = |source| EmbeddedError::Io {
        path: users_file.display().to_string(),
        source,
        help: "set `dir` under [db_embedded] to a directory on a local disk",
    };
    let mut server = ManuallyDrop::new(PostgreSQL::new(settings));
    let log = dir.join("data/start.log");
    match users.try_lock() {
        Ok(()) => {
            // No other process uses the server. A `postmaster.pid` is an
            // orphan's, from a process killed with its server running, or a
            // stale file: `pg_ctl stop` ends the one, the start removes the
            // other. Postgres replays its WAL after a crash.
            if server.status() == Status::Started {
                let _ = server.stop().await;
            }
            let log_start = std::fs::metadata(&log).map_or(0, |m| m.len());
            let data = dir.join("data");
            // Postgres reads it at its start: the streaming lines, or none.
            replication::sync_hba(&data, config.streaming.as_ref())?;
            let collected = config.server.collector().then(|| {
                let before = collector_file(&data).map(|file| {
                    let length = std::fs::metadata(&file).map_or(0, |m| m.len());
                    (file, length)
                });
                (data, before)
            });
            start_server(&mut server, config, &log, pick).await?;
            let settings = server.settings().clone();
            // This process started the server: no other one runs older
            // binaries of this directory (E30).
            prune_minors(&dir.join("server"));
            let stats = upgrade::StatsPass::start_if_pending(
                dir,
                settings.port,
                &password.value,
                socket.as_deref(),
            );
            if config.mode == Mode::Production {
                // Kept exclusive: a second process is refused.
                return Ok(Running {
                    settings,
                    _in_use: users,
                    follower: Some(Follower::start(log, log_start, collected)),
                    stats,
                });
            }
            // Still under `setup.lock`: no process sees the switch.
            users.unlock().map_err(lock_io)?;
            users.lock_shared().map_err(lock_io)?;
            Ok(Running {
                settings,
                _in_use: users,
                follower: None,
                stats,
            })
        }
        Err(TryLockError::WouldBlock) if config.mode == Mode::Production => {
            Err(owned(dir, "another process"))
        }
        Err(TryLockError::WouldBlock) => {
            // Another process holds the server and started it under
            // `setup.lock`: take its port. A production owner holds the
            // lock exclusive, and is not joined.
            match users.try_lock_shared() {
                Ok(()) => {}
                Err(TryLockError::WouldBlock) => return Err(owned(dir, "another process")),
                Err(TryLockError::Error(source)) => return Err(lock_io(source)),
            }
            let mut settings = server.settings().clone();
            settings.port = running_port(&settings.data_dir)?;
            Ok(Running {
                settings,
                _in_use: users,
                follower: None,
                stats: None,
            })
        }
        Err(TryLockError::Error(source)) => Err(lock_io(source)),
    }
}

/// How many ports a start with `port = 0` tries.
const PORT_TRIES: usize = 5;

/// A port free on localhost now. Another process can take it before the
/// server binds it: [`start_server`] then picks again.
fn free_port() -> std::io::Result<u16> {
    Ok(std::net::TcpListener::bind(("127.0.0.1", 0))?
        .local_addr()?
        .port())
}

/// Starts `server`, which no process runs. With `port = 0`, `pick` gives
/// the port. When the start log shows that another process holds it, the
/// server starts again on a new port, at most [`PORT_TRIES`] times. A fixed
/// port never changes: its failure is the error.
async fn start_server(
    server: &mut ManuallyDrop<PostgreSQL>,
    config: &EmbeddedConfig,
    log: &Path,
    pick: &mut dyn FnMut() -> std::io::Result<u16>,
) -> Result<(), EmbeddedError> {
    let picked = config.port == 0;
    let error = |message: String| EmbeddedError::Server {
        action: "start",
        message,
        help: if picked {
            format!(
                "read {}; when each picked port was taken, stop the process that \
                 starts servers on localhost, or set a fixed `port` under [db_embedded]; \
                 Postgres refuses to run as root",
                log.display()
            )
        } else {
            format!(
                "read {}; a taken port is fixed by `port = 0` under [db_embedded]; \
                 Postgres refuses to run as root",
                log.display()
            )
        },
    };
    for tries in 1..=PORT_TRIES {
        if picked {
            let mut settings = server.settings().clone();
            settings.port = pick().map_err(|e| error(format!("no free port on localhost: {e}")))?;
            // Assigned whole: the old handle is not dropped, so nothing stops.
            *server = ManuallyDrop::new(PostgreSQL::new(settings));
        }
        let mut from = std::fs::metadata(log).map_or(0, |m| m.len());
        let started = server.start().await;
        let port = server.settings().port;
        let taken = picked && port_taken(&read_from(log, &mut from), port);
        let message = match started {
            Ok(()) if !taken => return Ok(()),
            // One address of `localhost` is another process's: a client
            // that resolves to it reaches that process.
            Ok(()) => {
                let _ = server.stop().await;
                format!("another process holds port {port} on one address of localhost")
            }
            Err(e) => e.to_string(),
        };
        if !taken || tries == PORT_TRIES {
            return Err(error(message));
        }
    }
    unreachable!("the last try returns")
}

/// Whether a start log says that another process holds `port`: a bind that
/// failed, or the socket's lock file. The start sets `lc_messages` to
/// [`MESSAGES_LOCALE`], so Postgres writes these lines in English on every
/// locale.
fn port_taken(log: &str, port: u16) -> bool {
    let lock = format!(".s.PGSQL.{port}.lock");
    log.lines()
        .any(|line| line.contains("Address already in use") || line.contains(&lock))
}

/// The refusal of a second owner of a production server.
fn owned(dir: &Path, who: &str) -> EmbeddedError {
    EmbeddedError::Config {
        message: format!(
            "{who} runs the server of {} in production mode, and one process owns it",
            dir.display()
        ),
        help: "stop the other process first, or give this one its own `dir`; `db-backup` \
               reads a running server without owning it"
            .to_string(),
    }
}

/// Drops one user. The last user of this process drops the process's
/// `users.lock`, and stops the server when no other process holds one. The
/// caller holds `setup.lock`.
async fn release(state: &mut Shared, dir: &Path) -> Result<(), EmbeddedError> {
    state.users = state.users.saturating_sub(1);
    if state.users > 0 {
        return Ok(());
    }
    let Some(Running {
        settings,
        _in_use: in_use,
        follower,
        stats,
    }) = state.running.take()
    else {
        return Ok(());
    };
    // Before the server: it would fail on the stop anyway.
    if let Some(stats) = stats {
        stats.finish();
    }
    drop(in_use);
    let stopped = stop_if_last(settings, dir).await;
    // The one copy of a secret on the volume that streaming adds: gone
    // while the server is (§4.2).
    replication::remove_passfile(dir);
    // After the stop, so the shutdown lines reach stderr too.
    if let Some(follower) = follower {
        follower.finish();
    }
    stopped
}

async fn stop_if_last(settings: Settings, dir: &Path) -> Result<(), EmbeddedError> {
    let users = open_lock(&dir.join("users.lock"))?;
    if users.try_lock().is_err() {
        // Another process uses the server: it stops it.
        return Ok(());
    }
    let server = ManuallyDrop::new(PostgreSQL::new(settings));
    if server.status() != Status::Started {
        return Ok(());
    }
    match server.stop().await {
        Ok(()) => Ok(()),
        Err(_) if server.status() != Status::Started => Ok(()),
        Err(e) => Err(EmbeddedError::Server {
            action: "stop",
            message: e.to_string(),
            help: format!(
                "read {}; `pg_ctl stop -D {}` stops it by hand",
                dir.join("data/start.log").display(),
                dir.join("data").display()
            ),
        }),
    }
}

/// Runs `initdb` once, into `data.partial/`, and renames it to `data/`: a
/// process killed during `initdb` leaves no `data/` that looks initialised.
/// The caller holds `setup.lock`.
///
/// `given` is a superuser password the operator gave: it is written to
/// `settings.password_file` for `initdb`, and the file is removed after.
/// Without it, the file is the generated `password`, and it stays.
async fn initialise(settings: &Settings, given: Option<&str>) -> Result<(), EmbeddedError> {
    let data = &settings.data_dir;
    if data.join("postgresql.conf").exists() {
        return Ok(());
    }
    let io = |path: &Path, source| EmbeddedError::Io {
        path: path.display().to_string(),
        source,
        help: "set `dir` under [db_embedded] to a directory this process can write",
    };
    if let Some(password) = given {
        let file = &settings.password_file;
        write_private(file, password).map_err(|e| io(file, e))?;
    }
    let done = initdb(settings, data).await;
    if given.is_some() {
        let _ = std::fs::remove_file(&settings.password_file);
    }
    done
}

/// `initdb` into `data.partial/`, `scram-sha-256` in its `pg_hba.conf`, and
/// the rename to `data`.
async fn initdb(settings: &Settings, data: &Path) -> Result<(), EmbeddedError> {
    let io = |path: &Path, source| EmbeddedError::Io {
        path: path.display().to_string(),
        source,
        help: "set `dir` under [db_embedded] to a directory this process can write",
    };
    if data.exists() {
        // Empty: remove it so the rename succeeds. Not empty: refuse, the
        // files are someone's.
        std::fs::remove_dir(data).map_err(|_| EmbeddedError::Server {
            action: "set up",
            message: format!("{} has files but no cluster", data.display()),
            help: format!(
                "an initdb stopped halfway: delete {} and start again",
                data.display()
            ),
        })?;
    }
    let partial = data.with_extension("partial");
    if partial.exists() {
        std::fs::remove_dir_all(&partial).map_err(|e| io(&partial, e))?;
    }
    let mut init = settings.clone();
    init.data_dir.clone_from(&partial);
    let mut server = ManuallyDrop::new(PostgreSQL::new(init));
    server.setup().await.map_err(|e| EmbeddedError::Server {
        action: "set up",
        message: e.to_string(),
        help: format!(
            "delete {} to install and initialise it again; initdb refuses to run as root",
            data.parent().unwrap_or(data).display()
        ),
    })?;
    let hba = partial.join("pg_hba.conf");
    let text = std::fs::read_to_string(&hba).map_err(|e| io(&hba, e))?;
    std::fs::write(&hba, scram_only(&text)).map_err(|e| io(&hba, e))?;
    std::fs::rename(&partial, data).map_err(|e| io(data, e))
}

/// `pg_hba.conf` with each `password` method replaced by `scram-sha-256`:
/// `initdb --auth=password` accepts a password sent in clear text.
fn scram_only(hba: &str) -> String {
    let mut out = String::with_capacity(hba.len() + 64);
    for line in hba.lines() {
        let rule = !line.trim_start().starts_with('#');
        match line.trim_end().strip_suffix("password") {
            Some(head) if rule && head.ends_with(char::is_whitespace) => {
                out.push_str(head);
                out.push_str("scram-sha-256");
            }
            _ => out.push_str(line),
        }
        out.push('\n');
    }
    out
}

/// Sets a changed superuser password, creates the database when it is
/// missing, and the application role when the config names one; returns
/// the URL the pool opens. The caller holds `setup.lock`, so two processes
/// do not both create them.
async fn connect_url(
    dir: &Path,
    settings: &Settings,
    config: &EmbeddedConfig,
) -> Result<String, EmbeddedError> {
    if cluster_role(dir) == ClusterRole::Standby {
        return standby_url(dir, settings, config).await;
    }
    sync_superuser(dir, settings, &superuser_password(dir, config)?).await?;
    if config.mode == Mode::Production {
        // The replication role, with the password of this start, or no
        // `LOGIN` once streaming is off.
        // Not on a standby: it is read-only, and takes the role from the
        // primary's WAL.
        let mut conn = superuser(settings).await?;
        let standby: bool = sqlx::query_scalar("SELECT pg_is_in_recovery()")
            .fetch_one(&mut conn)
            .await
            .map_err(|e| create_error(&e.to_string()))?;
        if !standby {
            for sql in replication::role_statements(config.streaming.as_ref()) {
                execute(&mut conn, &sql, "set up the replication role").await?;
            }
        }
        let _ = conn.close().await;
    }
    let database = &config.database;
    let server = ManuallyDrop::new(PostgreSQL::new(settings.clone()));
    let exists = server
        .database_exists(database)
        .await
        .map_err(|e| create_error(&e.to_string()))?;
    if !exists {
        server
            .create_database(database)
            .await
            .map_err(|e| create_error(&e.to_string()))?;
    }
    let Some(role) = &config.app_role else {
        return Ok(settings.url(database));
    };
    let file = dir.join("app_password");
    let given = app_password(config)?;
    let password = match given {
        Some(given) => given.to_string(),
        None => secret(&file)?,
    };
    let mut conn = superuser(settings).await?;
    let quoted = quote_ident(role);
    for sql in [
        format!(
            "DO $$ BEGIN IF NOT EXISTS (SELECT FROM pg_roles WHERE rolname = '{role}') \
             THEN CREATE ROLE {quoted} LOGIN; END IF; END $$"
        ),
        format!("ALTER ROLE {quoted} WITH LOGIN NOSUPERUSER NOCREATEDB CREATEROLE NOBYPASSRLS"),
        // At each start: a changed `app_password` takes effect here.
        password_statement(role, &password),
        format!("ALTER DATABASE {} OWNER TO {quoted}", quote_ident(database)),
    ] {
        execute(&mut conn, &sql, "create the application role").await?;
    }
    let _ = conn.close().await;
    if given.is_some() && file.exists() {
        // The store holds it: the volume keeps no copy.
        std::fs::remove_file(&file).map_err(|source| EmbeddedError::Io {
            path: file.display().to_string(),
            source,
            help: "delete the file by hand: the role has the password `app_password` gives",
        })?;
    }
    // The server's own URL, socket included, with the role's name and
    // password.
    let mut app = settings.clone();
    app.username.clone_from(role);
    app.password = url_encoded(&password);
    Ok(app.url(database))
}

/// The URL of a standby, which writes nothing: each password is the
/// primary's, checked by a connection and never set (E79). The database and
/// the role come from the primary too.
async fn standby_url(
    dir: &Path,
    settings: &Settings,
    config: &EmbeddedConfig,
) -> Result<String, EmbeddedError> {
    let not_primarys = |key: &str| EmbeddedError::Config {
        message: format!(
            "the standby of {} refused `{key}`: a standby holds the primary's cluster, with the \
             primary's passwords",
            dir.display()
        ),
        help: format!(
            "give the primary's `{key}` (--db_embedded.{key}_file=PATH or _env=VAR), or copy the \
             primary's file into {}",
            dir.display()
        ),
    };
    let superuser = superuser_password(dir, config)?;
    match connect_as_superuser(settings, &superuser.value).await {
        Ok(conn) => {
            let _ = conn.close().await;
        }
        Err(e) if refused_password(&e) => return Err(not_primarys("superuser_password")),
        Err(e) => return Err(create_error(&e.to_string())),
    }
    let Some(role) = &config.app_role else {
        return Ok(settings.url(&config.database));
    };
    let password = match app_password(config)? {
        Some(given) => given.to_string(),
        None => secret(&dir.join("app_password"))?,
    };
    let mut app = settings.clone();
    app.username.clone_from(role);
    app.password = url_encoded(&password);
    let url = app.url(&config.database);
    match sqlx::PgConnection::connect(&url).await {
        Ok(conn) => {
            let _ = conn.close().await;
            Ok(url)
        }
        Err(e) if refused_password(&e) => Err(not_primarys("app_password")),
        Err(e) => Err(create_error(&e.to_string())),
    }
}

/// The application role's password from [`EmbeddedConfig::app_password`],
/// when it gives one. Refused with a line break or a NUL.
fn app_password(config: &EmbeddedConfig) -> Result<Option<&str>, EmbeddedError> {
    let given = config.app_password.as_deref().filter(|v| !v.is_empty());
    if given.is_some_and(|v| v.contains(['\n', '\r', '\0'])) {
        return Err(EmbeddedError::Config {
            message: "`app_password` has a line break or a NUL".to_string(),
            help: "give a password on one line; a file may end with one line break".to_string(),
        });
    }
    Ok(given)
}

/// A connection to the `postgres` database as the superuser.
async fn superuser(settings: &Settings) -> Result<sqlx::PgConnection, EmbeddedError> {
    let mut admin = settings.clone();
    admin.username = postgresql_embedded::BOOTSTRAP_SUPERUSER.to_string();
    sqlx::PgConnection::connect(&admin.url(postgresql_embedded::BOOTSTRAP_DATABASE))
        .await
        .map_err(|e| create_error(&e.to_string()))
}

async fn execute(
    conn: &mut sqlx::PgConnection,
    sql: &str,
    action: &'static str,
) -> Result<(), EmbeddedError> {
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .execute(conn)
        .await
        .map(|_| ())
        .map_err(|e| EmbeddedError::Server {
            action,
            message: e.to_string(),
            help: "read the server's message above; the statement ran as the superuser".to_string(),
        })
}

/// `"name"`, with each `"` doubled.
fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// A role name the start writes into SQL unquoted in one place: lower-case
/// letters, digits and `_`, at most 63 bytes.
fn check_role_name(role: &str) -> Result<(), EmbeddedError> {
    let fine = !role.is_empty()
        && role.len() <= 63
        && role
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        && !role.starts_with(|c: char| c.is_ascii_digit());
    if fine {
        return Ok(());
    }
    Err(EmbeddedError::Config {
        message: format!("`{role}` is not a role name the server can create"),
        help: "use lower-case letters, digits and `_`, starting with a letter, at most 63 \
               characters"
            .to_string(),
    })
}

/// The longest Unix socket path the system takes, without the final NUL:
/// `sun_path` is 108 bytes on Linux, 104 on macOS and the BSDs. Postgres
/// refuses a longer one, and its message names no setting.
const SOCKET_PATH_MAX: usize = if cfg!(target_os = "linux") { 107 } else { 103 };

/// The socket's directory with [`Listen::Socket`]: the configured one, or
/// `dir`. `None` with [`Listen::Tcp`].
///
/// Refuses a path the system cannot bind, so the start fails here with a
/// `help:` line and not in the server's log.
fn socket_dir(config: &EmbeddedConfig, dir: &Path) -> Result<Option<PathBuf>, EmbeddedError> {
    if config.listen == Listen::Tcp {
        return Ok(None);
    }
    if cfg!(not(unix)) {
        return Err(EmbeddedError::Config {
            message: "`listen` is `socket`, and this system has no Unix socket for Postgres"
                .to_string(),
            help: "set `listen` under [db_embedded] to `tcp`".to_string(),
        });
    }
    let socket = match &config.socket_dir {
        Some(found) if !found.as_os_str().is_empty() => absolute(found)?,
        _ => dir.to_path_buf(),
    };
    check_socket_dir(&socket)?;
    Ok(Some(socket))
}

/// The socket's path fits [`SOCKET_PATH_MAX`] with the longest port, and
/// the directory survives the shell `pg_ctl` starts the server through.
fn check_socket_dir(socket: &Path) -> Result<(), EmbeddedError> {
    let help = "set `socket_dir` under [db_embedded] to a short absolute directory, such as \
                /run/<app>";
    let text = socket.to_string_lossy();
    if text.contains(|c: char| c.is_whitespace() || "'\"\\$`".contains(c)) {
        return Err(EmbeddedError::Config {
            message: format!("the socket directory {text} has a space or a quote"),
            help: help.to_string(),
        });
    }
    let longest = socket.join(".s.PGSQL.65535");
    let length = longest.as_os_str().len();
    if length <= SOCKET_PATH_MAX {
        return Ok(());
    }
    Err(EmbeddedError::Config {
        message: format!(
            "the socket path {} is {length} bytes, and this system takes at most \
             {SOCKET_PATH_MAX}",
            longest.display()
        ),
        help: help.to_string(),
    })
}

/// Refuses a [`WalArchiving`] that cannot work: on Windows (E32), with a
/// timeout under one second, or with a `server_settings` entry that names a
/// setting it sets.
fn check_wal_archiving(config: &EmbeddedConfig) -> Result<(), EmbeddedError> {
    let Some(archiving) = &config.wal_archiving else {
        return Ok(());
    };
    if cfg!(not(unix)) {
        return Err(EmbeddedError::Config {
            message: "WAL archiving runs on Linux and macOS only".to_string(),
            help: "turn the backup module off on this system, and back up with `db-backup`"
                .to_string(),
        });
    }
    if archiving.timeout < Duration::from_secs(1) {
        return Err(EmbeddedError::Config {
            message: "`archive_timeout` is under one second".to_string(),
            help: "set `archive_timeout` under [db_embedded_backup] to at least \"1s\"; \"60s\" \
                   bounds what a lost volume loses to one minute"
                .to_string(),
        });
    }
    for entry in &config.server.other {
        let name = entry
            .split_once('=')
            .map_or(entry.as_str(), |(n, _)| n)
            .trim();
        if ARCHIVE_SETTINGS.contains(&name) {
            return Err(EmbeddedError::Config {
                message: format!(
                    "the server setting `{name}` is one WAL archiving sets, and it is on"
                ),
                help: "remove it from `server_settings`: the backup module archives WAL through \
                       `basic_archive`; to run another archiver, turn the backup module off"
                    .to_string(),
            });
        }
    }
    Ok(())
}

/// The settings of [`WalArchiving`], and the spool, made with mode `0700`.
fn archive_options(
    dir: &Path,
    archiving: &WalArchiving,
) -> Result<Vec<(String, String)>, EmbeddedError> {
    let spool = dir.join(WAL_SPOOL);
    let text = spool.to_string_lossy().into_owned();
    if text.contains(['\'', '\n', '\r', '\0']) {
        return Err(EmbeddedError::Config {
            message: format!("the WAL spool {text} has a quote, a line break or a NUL"),
            help: "set `dir` under [db_embedded] to a path without them".to_string(),
        });
    }
    std::fs::create_dir_all(&spool).map_err(|source| EmbeddedError::Io {
        path: text.clone(),
        source,
        help: "set `dir` under [db_embedded] to a directory this process can write",
    })?;
    // The spool holds every row that changes: readable by its owner only.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&spool, std::fs::Permissions::from_mode(0o700));
    }
    Ok(vec![
        ("archive_mode".to_string(), "on".to_string()),
        ("archive_library".to_string(), "basic_archive".to_string()),
        ("basic_archive.archive_directory".to_string(), text),
        (
            "archive_timeout".to_string(),
            format!("{}s", archiving.timeout.as_secs()),
        ),
    ])
}

/// Which cluster a directory holds, as `pg_controldata` reads it from
/// `data/global/pg_control`. The store names a backup chain after it
/// (`docs/embedded-postgres-operations.md` E10).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClusterIdentity {
    /// `Database system identifier`: `initdb` picks it, and a restore or
    /// `pg_upgrade` gives a new cluster a new one.
    pub system_identifier: u64,
    /// `Latest checkpoint's TimeLineID`: 1 after `initdb`, one more after
    /// each promotion or point-in-time recovery.
    pub timeline: u32,
    /// The major version: the first number of [`POSTGRES_VERSION`].
    pub major: u32,
}

/// The [`ClusterIdentity`] of the cluster under `dir`, from the installed
/// `pg_controldata`. It reads a running cluster too.
///
/// # Errors
///
/// [`EmbeddedError`], with a `help:` line, when `dir` holds no cluster or
/// `pg_controldata` fails or prints no identifier.
pub fn cluster_identity(dir: &Path) -> Result<ClusterIdentity, EmbeddedError> {
    let binary = dir
        .join("server")
        .join(POSTGRES_VERSION)
        .join("bin")
        .join(format!("pg_controldata{}", std::env::consts::EXE_SUFFIX));
    let mut command = Command::new(&binary);
    // Labels in English, whatever the locale.
    command
        .env("LC_ALL", "C")
        .env("LANG", "C")
        .arg(dir.join("data"));
    let out = command.output().map_err(|e| EmbeddedError::Server {
        action: "read the cluster's identity",
        message: format!("{}: {e}", binary.display()),
        help: "start the application once on this `dir`, so the binaries are installed".to_string(),
    })?;
    let text = String::from_utf8_lossy(&out.stdout);
    let field = |label: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(label))
            .map(|rest| rest.trim_start_matches(':').trim().to_string())
    };
    let parsed = (|| {
        Some(ClusterIdentity {
            system_identifier: field("Database system identifier")?.parse().ok()?,
            timeline: field("Latest checkpoint's TimeLineID")?.parse().ok()?,
            major: POSTGRES_VERSION.split('.').next()?.parse().ok()?,
        })
    })();
    match parsed {
        Some(identity) if out.status.success() => Ok(identity),
        _ => Err(EmbeddedError::Server {
            action: "read the cluster's identity",
            message: String::from_utf8_lossy(&out.stderr).trim().to_string(),
            help: format!(
                "pg_controldata could not read {}: start the application once on this `dir`",
                dir.join("data").display()
            ),
        }),
    }
}

/// `server/<version>/bin/<name>` under `dir`: a binary of the installed
/// server.
pub fn binary(dir: &Path, name: &str) -> PathBuf {
    dir.join("server")
        .join(POSTGRES_VERSION)
        .join("bin")
        .join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
}

/// Installs the server's binaries under `config.dir` when they are
/// missing, from the same sources and with the same pin check as a start,
/// and returns their directory, `server/<version>/bin`. A point-in-time
/// recovery onto a new volume needs them before any cluster exists.
///
/// # Errors
///
/// [`EmbeddedError`], with a `help:` line, when the directory cannot be
/// written, or the archive cannot be found or does not match its pin.
pub fn install_binaries(config: &EmbeddedConfig) -> Result<PathBuf, EmbeddedError> {
    let dir = absolute(&config.dir)?;
    std::fs::create_dir_all(&dir).map_err(|source| EmbeddedError::Io {
        path: dir.display().to_string(),
        source,
        help: "set `dir` under [db_embedded] to a directory this process can write",
    })?;
    let server = dir.join("server");
    let (config, task_server) = (config.clone(), server.clone());
    on_own_runtime(move |runtime| runtime.block_on(install(&task_server, &config)))?;
    Ok(server.join(POSTGRES_VERSION).join("bin"))
}

/// `dir` held for a command that needs the application stopped, such as a
/// point-in-time recovery: `setup.lock` and `users.lock`, both exclusive. A
/// start waits on `setup.lock` until the lock is dropped, so it never sees
/// the cluster half replaced.
#[derive(Debug)]
pub struct StoppedLock {
    _setup: File,
    _users: File,
}

/// Locks `dir` (created when it is missing) for a command that needs the
/// application stopped. It waits while a start or a stop holds
/// `setup.lock`, then refuses when a process uses the server.
///
/// # Errors
///
/// [`EmbeddedError::Config`] when a process holds `users.lock`: the
/// application runs. [`EmbeddedError::Io`] when a lock file cannot be
/// opened.
pub fn lock_stopped(dir: &Path) -> Result<StoppedLock, EmbeddedError> {
    std::fs::create_dir_all(dir).map_err(|source| EmbeddedError::Io {
        path: dir.display().to_string(),
        source,
        help: "set `dir` under [db_embedded] to a directory this process can write",
    })?;
    let setup = lock_file(&dir.join("setup.lock"))?;
    let path = dir.join("users.lock");
    let users = open_lock(&path)?;
    match users.try_lock() {
        Ok(()) => Ok(StoppedLock {
            _setup: setup,
            _users: users,
        }),
        Err(TryLockError::WouldBlock) => Err(EmbeddedError::Config {
            message: format!("a process runs the server of {}", dir.display()),
            help: "stop the application first: this command replaces the cluster under it"
                .to_string(),
        }),
        Err(TryLockError::Error(source)) => Err(EmbeddedError::Io {
            path: path.display().to_string(),
            source,
            help: "set `dir` under [db_embedded] to a directory on a local disk",
        }),
    }
}

/// The superuser password the next start of `config` connects with: the
/// one the config gives, or the generated one in `<dir>/password`. With
/// neither and no cluster under `dir`, a new one is generated into that
/// file, as a first start does. A point-in-time recovery sets it on the
/// restored cluster (`docs/embedded-postgres-operations.md` E16).
///
/// # Errors
///
/// [`EmbeddedError::Config`] when `dir` holds a cluster and no password is
/// given or kept, or a given one has a line break.
pub fn superuser_password_value(config: &EmbeddedConfig) -> Result<String, EmbeddedError> {
    let dir = absolute(&config.dir)?;
    superuser_password(&dir, config).map(|p| p.value)
}

/// Sets the superuser's password of the stopped cluster in `data` in
/// single-user mode, which needs no password (production §8): the
/// binary `postgres` of `bin` reads the statement on its stdin, so the
/// password is never on a command line. The statement logs nothing.
///
/// # Errors
///
/// [`EmbeddedError`], with a `help:` line, when the password has a line
/// break, `postgres` cannot start (a server runs on `data`), or the
/// statement fails.
pub fn set_superuser_password_single_user(
    bin: &Path,
    data: &Path,
    password: &str,
) -> Result<(), EmbeddedError> {
    use std::io::Write;
    if password.is_empty() || password.contains(['\n', '\r', '\0']) {
        return Err(EmbeddedError::Config {
            message: "the superuser password is empty, or has a line break or a NUL".to_string(),
            help: "give a password on one line; a file may end with one line break".to_string(),
        });
    }
    let program = bin.join(format!("postgres{}", std::env::consts::EXE_SUFFIX));
    let failed = |message: String| EmbeddedError::Server {
        action: "set the superuser password",
        message,
        help: format!(
            "stop any server on {} and run the command again; by hand: `{} --single -D {} \
             postgres`, then `ALTER ROLE postgres PASSWORD '<the password>';` and Ctrl-D",
            data.display(),
            program.display(),
            data.display()
        ),
    };
    let mut child = Command::new(&program)
        .env("LC_ALL", "C")
        .env("LANG", "C")
        .arg("--single")
        .arg("-D")
        .arg(data)
        .args(["-c", "lc_messages=C"])
        .arg(postgresql_embedded::BOOTSTRAP_DATABASE)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| failed(format!("{}: {e}", program.display())))?;
    let statement = password_statement(postgresql_embedded::BOOTSTRAP_SUPERUSER, password);
    let written = child
        .stdin
        .take()
        .expect("piped")
        .write_all(format!("{statement}\n").as_bytes());
    let out = child
        .wait_with_output()
        .map_err(|e| failed(format!("{}: {e}", program.display())))?;
    let said = String::from_utf8_lossy(&out.stderr);
    let refused = said
        .lines()
        .any(|line| line.contains("ERROR:") || line.contains("FATAL:") || line.contains("PANIC:"));
    if out.status.success() && !refused && written.is_ok() {
        return Ok(());
    }
    Err(failed(format!(
        "postgres --single ({}): {}",
        out.status,
        said.trim()
    )))
}

/// The superuser's password, and where it came from.
struct Password {
    value: String,
    /// From [`EmbeddedConfig::superuser_password`], not the generated file.
    given: bool,
    /// Old passwords the cluster may still have, to change it to `value`
    /// from: [`EmbeddedConfig::superuser_password_previous`], then the
    /// content of `<dir>/password` when it differs from `value`.
    previous: Vec<String>,
}

/// The superuser's password: the one the config gives, or the generated
/// one in `<dir>/password`, made at the first start.
///
/// A given password that differs from the file is the new one, and the
/// file holds the old one: [`sync_superuser`] makes the change. A cluster
/// with neither is refused: a new generated password would not be the
/// cluster's.
fn superuser_password(dir: &Path, config: &EmbeddedConfig) -> Result<Password, EmbeddedError> {
    let file = dir.join("password");
    let cluster = dir.join("data/postgresql.conf").is_file();
    let given = config
        .superuser_password
        .as_deref()
        .filter(|value| !value.is_empty());
    let previous = config
        .superuser_password_previous
        .as_deref()
        .filter(|value| !value.is_empty());
    let Some(given) = given else {
        if previous.is_some() {
            return Err(EmbeddedError::Config {
                message: "`superuser_password_previous` is set, and `superuser_password` is not"
                    .to_string(),
                help: "set `superuser_password` to the new password, or unset \
                       `superuser_password_previous`"
                    .to_string(),
            });
        }
        if cluster && !file.exists() {
            return Err(EmbeddedError::Config {
                message: format!(
                    "{} holds a cluster, and no superuser password is set: no \
                     `superuser_password` and no {}",
                    dir.join("data").display(),
                    file.display()
                ),
                help: "pass the password the cluster was created with: \
                       --db_embedded.superuser_password_file=PATH or \
                       --db_embedded.superuser_password_env=VAR"
                    .to_string(),
            });
        }
        return Ok(Password {
            value: secret(&file)?,
            given: false,
            previous: Vec::new(),
        });
    };
    for (key, value) in [
        ("superuser_password", Some(given)),
        ("superuser_password_previous", previous),
    ] {
        if value.is_some_and(|v| v.contains(['\n', '\r', '\0'])) {
            return Err(EmbeddedError::Config {
                message: format!("`{key}` has a line break or a NUL"),
                help: "give a password on one line; a file may end with one line break".to_string(),
            });
        }
    }
    let mut old: Vec<String> = previous.map(str::to_string).into_iter().collect();
    if let Ok(kept) = std::fs::read_to_string(&file) {
        let kept = kept.trim();
        if kept != given && !kept.is_empty() && !old.iter().any(|o| o == kept) {
            old.push(kept.to_string());
        }
    }
    Ok(Password {
        value: given.to_string(),
        given: true,
        previous: old,
    })
}

/// Sets the superuser's password to the given one when the cluster refuses
/// it and accepts an old one ([`Password::previous`]). Then removes a
/// `<dir>/password` that holds another password: with a given password the
/// volume keeps no copy.
///
/// Nothing is recorded: the change is one statement, so the cluster holds
/// the old password or the new one. A start after a crash tries the new one
/// first, then the old ones again, and a start with the new one alone
/// works.
async fn sync_superuser(
    dir: &Path,
    settings: &Settings,
    password: &Password,
) -> Result<(), EmbeddedError> {
    if !password.given || password.previous.is_empty() {
        return Ok(());
    }
    let file = dir.join("password");
    let stale = std::fs::read_to_string(&file).is_ok_and(|kept| kept.trim() != password.value);
    let remove_stale = || {
        if stale {
            std::fs::remove_file(&file).map_err(|source| EmbeddedError::Io {
                path: file.display().to_string(),
                source,
                help: "delete the file by hand: the cluster has the password `superuser_password` \
                       gives",
            })?;
        }
        Ok(())
    };
    match connect_as_superuser(settings, &password.value).await {
        Ok(conn) => {
            let _ = conn.close().await;
            return remove_stale();
        }
        Err(e) if !refused_password(&e) => return Err(create_error(&e.to_string())),
        Err(_) => {}
    }
    for old in &password.previous {
        let mut conn = match connect_as_superuser(settings, old).await {
            Ok(conn) => conn,
            Err(e) if refused_password(&e) => continue,
            Err(e) => return Err(create_error(&e.to_string())),
        };
        let sql = password_statement(postgresql_embedded::BOOTSTRAP_SUPERUSER, &password.value);
        execute(&mut conn, &sql, "change the superuser password").await?;
        let _ = conn.close().await;
        return remove_stale();
    }
    Err(lost_password(dir))
}

/// A connection to the `postgres` database as the superuser, with
/// `password`, and the error as sqlx gives it.
async fn connect_as_superuser(
    settings: &Settings,
    password: &str,
) -> Result<sqlx::PgConnection, sqlx::Error> {
    let mut admin = settings.clone();
    admin.username = postgresql_embedded::BOOTSTRAP_SUPERUSER.to_string();
    admin.password = url_encoded(password);
    sqlx::PgConnection::connect(&admin.url(postgresql_embedded::BOOTSTRAP_DATABASE)).await
}

/// Whether the server refused the password (SQLSTATE `28P01`).
fn refused_password(error: &sqlx::Error) -> bool {
    error
        .as_database_error()
        .and_then(|e| e.code())
        .is_some_and(|code| code == "28P01")
}

/// The statements that set `role`'s password. The session turns statement
/// logging off first: an error logs the statement with the password, and
/// in production the server log goes to stderr. The password is a string
/// literal with each `'` doubled, under `standard_conforming_strings`.
fn password_statement(role: &str, password: &str) -> String {
    format!(
        "SET log_statement = none; SET log_min_error_statement = panic; \
         SET log_min_duration_statement = -1; SET standard_conforming_strings = on; \
         ALTER ROLE {} PASSWORD '{}'",
        quote_ident(role),
        password.replace('\'', "''")
    )
}

/// The refusal when the cluster accepts neither the given password nor an
/// old one: the steps to set it in single-user mode, which needs no
/// password.
fn lost_password(dir: &Path) -> EmbeddedError {
    let postgres = dir
        .join("server")
        .join(POSTGRES_VERSION)
        .join("bin")
        .join("postgres");
    EmbeddedError::Config {
        message: "the cluster accepts neither `superuser_password` nor an old password \
                  (`superuser_password_previous`, <dir>/password)"
            .to_string(),
        help: format!(
            "with the old password lost, stop the application, run `{} --single -D {} postgres` \
             as the user that owns the directory, type `ALTER ROLE postgres PASSWORD '<the new \
             one>';` and Ctrl-D, then start again",
            postgres.display(),
            dir.join("data").display()
        ),
    }
}

/// `value` with every byte but `A-Z a-z 0-9 - . _ ~` percent-encoded, for
/// the password part of a URL. sqlx decodes it.
fn url_encoded(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Production keeps its data where a restart finds it: an absolute path,
/// outside the system's temporary directory.
fn check_production_dir(dir: &Path) -> Result<(), EmbeddedError> {
    let help = "pass --db_embedded.dir=<absolute path> on a volume that survives a restart, \
                such as /var/lib/<app>";
    if !dir.is_absolute() {
        return Err(EmbeddedError::Config {
            message: format!(
                "`dir` is {}, a relative path, and production needs an absolute one",
                dir.display()
            ),
            help: help.to_string(),
        });
    }
    let temp = std::env::temp_dir();
    let canonical = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let under_temp = dir.starts_with(&temp)
        || canonical(dir).starts_with(canonical(&temp))
        || dir.starts_with(canonical(&temp));
    if under_temp {
        return Err(EmbeddedError::Config {
            message: format!(
                "`dir` is {}, under the temporary directory {}",
                dir.display(),
                temp.display()
            ),
            help: help.to_string(),
        });
    }
    Ok(())
}

/// Refuses a cluster of another major version: Postgres cannot read its
/// files. An older one names `db-upgrade` (E25); a newer one, the dump.
fn check_major(data: &Path) -> Result<(), EmbeddedError> {
    let Ok(found) = std::fs::read_to_string(data.join("PG_VERSION")) else {
        return Ok(());
    };
    let found = found.trim();
    let major = CURRENT.major().to_string();
    if found == major {
        return Ok(());
    }
    if found.parse::<u32>().is_ok_and(|old| old < CURRENT.major()) {
        return Err(EmbeddedError::Config {
            message: format!(
                "{} holds a Postgres {found} cluster, and this binary runs Postgres \
                 {POSTGRES_VERSION}",
                data.display()
            ),
            help: format!(
                "upgrade it with the application stopped: `db-upgrade --check`, then \
                 `db-upgrade` (it backs up first, and `db-upgrade --rollback` goes back); or set \
                 `upgrade = \"on-start\"` under [db_embedded] to upgrade at start; a major \
                 other than {} needs a dump: `db-backup <file>` with the old binary, \
                 `db-restore <file>` with this one",
                PREVIOUS.major()
            ),
        });
    }
    Err(EmbeddedError::Config {
        message: format!(
            "{} holds a Postgres {found} cluster, and this binary runs Postgres {POSTGRES_VERSION}",
            data.display()
        ),
        help: format!(
            "Postgres cannot read the files of another major version, and the start does not \
             upgrade them: with the binary that runs Postgres {found}, run `db-backup <file>`; \
             start this one once on an empty `dir`, stop it, and run `db-restore <file>`"
        ),
    })
}

/// Refuses a start while a point-in-time recovery's swap is not done
/// (`docs/embedded-postgres-operations.md` §7): with no `data/`, a start
/// would `initdb` an empty cluster beside the restored one. The caller
/// holds `setup.lock`.
fn check_recover_swap(dir: &Path) -> Result<(), EmbeddedError> {
    let (marker, restore, data) = (
        dir.join(RECOVER_SWAP),
        dir.join(DATA_RESTORE),
        dir.join("data"),
    );
    if marker.exists() {
        return Err(EmbeddedError::Config {
            message: format!(
                "{} exists: a db-recover stopped during its swap of {} for {}",
                marker.display(),
                restore.display(),
                data.display()
            ),
            help: format!(
                "run `db-recover --resume` with the application stopped, which finishes the \
                 swap; by hand: rename {} to data.before-<time> when it holds a cluster, rename \
                 {} to {}, and delete {}",
                data.display(),
                restore.display(),
                data.display(),
                marker.display()
            ),
        });
    }
    if restore.exists() && !data.exists() {
        return Err(EmbeddedError::Config {
            message: format!(
                "{} exists and {} does not: a db-recover stopped before its swap",
                restore.display(),
                data.display()
            ),
            help: format!(
                "run the db-recover again with the application stopped (it deletes the unfinished \
                 directory first), or delete {} to start with an empty cluster",
                restore.display()
            ),
        });
    }
    Ok(())
}

/// The port in `postmaster.pid`: its fourth line.
fn running_port(data_dir: &Path) -> Result<u16, EmbeddedError> {
    let file = data_dir.join("postmaster.pid");
    let text = std::fs::read_to_string(&file).unwrap_or_default();
    text.lines()
        .nth(3)
        .and_then(|line| line.trim().parse().ok())
        .ok_or_else(|| EmbeddedError::Server {
            action: "join the running server",
            message: format!(
                "another process uses {}, and {} names no port",
                data_dir.display(),
                file.display()
            ),
            help: "stop the other application on this `dir` and start again".to_string(),
        })
}

fn open_lock(path: &Path) -> Result<File, EmbeddedError> {
    std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .map_err(|source| EmbeddedError::Io {
            path: path.display().to_string(),
            source,
            help: "set `dir` under [db_embedded] to a directory this process can write",
        })
}

/// Opens `path` and locks it, exclusive; it waits for the lock.
fn lock_file(path: &Path) -> Result<File, EmbeddedError> {
    let file = open_lock(path)?;
    file.lock().map_err(|source| EmbeddedError::Io {
        path: path.display().to_string(),
        source,
        help: "set `dir` under [db_embedded] to a directory on a local disk",
    })?;
    Ok(file)
}

/// The URL with its password replaced.
fn redact(url: &str) -> String {
    match (url.find("://"), url.rfind('@')) {
        (Some(scheme), Some(at)) => {
            let user_start = scheme + 3;
            let user_end = url[user_start..at].find(':').map_or(at, |i| user_start + i);
            format!("{}:<redacted>{}", &url[..user_end], &url[at..])
        }
        _ => "<redacted>".to_string(),
    }
}

fn pinned_version() -> VersionReq {
    VersionReq::parse(&format!("={POSTGRES_VERSION}")).expect("POSTGRES_VERSION is a version")
}

/// `postgresql-<version>-<target>.tar.gz`, the release asset's name.
fn archive_name() -> String {
    CURRENT.archive_name()
}

/// The cached archive, shared by every checkout on the machine.
fn cached_archive() -> Option<PathBuf> {
    cached_archive_of(CURRENT)
}

/// The cached archive of `pins`'s release.
fn cached_archive_of(pins: Pins) -> Option<PathBuf> {
    std::env::home_dir().map(|home| home.join(".theseus/postgresql").join(pins.archive_name()))
}

/// The previous major's archive ([`PREVIOUS_VERSION`]), from the cache, or
/// downloaded and checked against [`PREVIOUS_ARCHIVE_SHA256`] when the
/// cache does not hold it. For the upgrade test and a tool that prepares an
/// `upgrade_archive`; production never downloads.
///
/// # Errors
///
/// [`EmbeddedError::Install`] when the download fails or the archive does
/// not match its pin.
pub fn fetch_previous_archive() -> Result<PathBuf, EmbeddedError> {
    if let Some(file) = cached_archive_of(PREVIOUS).filter(|file| file.is_file()) {
        let bytes = std::fs::read(&file).map_err(|e| EmbeddedError::Install {
            version: PREVIOUS_VERSION,
            message: format!("{}: {e}", file.display()),
            help: "delete the file, and it is downloaded again".to_string(),
        })?;
        verify(&bytes, PREVIOUS)?;
        return Ok(file);
    }
    on_own_runtime(|runtime| runtime.block_on(download(PREVIOUS)))?;
    cached_archive_of(PREVIOUS)
        .filter(|file| file.is_file())
        .ok_or_else(|| EmbeddedError::Install {
            version: PREVIOUS_VERSION,
            message: "the archive was downloaded, and the cache could not be written".to_string(),
            help: "check that the home directory is writable".to_string(),
        })
}

/// The archive file on this machine: the one [`ARCHIVE_ENV`] names, or the
/// cache when it holds it. A test that starts a production server passes it
/// as [`EmbeddedConfig::archive`].
pub fn local_archive() -> Option<PathBuf> {
    std::env::var_os(ARCHIVE_ENV)
        .map(PathBuf::from)
        .or_else(|| cached_archive().filter(|file| file.is_file()))
}

/// Whether a first start can install [`POSTGRES_VERSION`] with no network:
/// the archive is bundled, [`ARCHIVE_ENV`] is set, or the cache holds the
/// archive. A test that starts a real server reads it to skip on a machine
/// with none of them.
pub fn archive_on_machine() -> bool {
    bundled() || local_archive().is_some()
}

/// Whether the cache holds the previous major's archive
/// ([`PREVIOUS_VERSION`]): the upgrade test reads it to skip offline.
pub fn previous_archive_on_machine() -> bool {
    cached_archive_of(PREVIOUS).is_some_and(|file| file.is_file())
}

/// The cached archive, downloaded and checked against the pin when the
/// cache does not hold it. For a test or a tool that needs the file; a
/// start does this itself in development.
///
/// # Errors
///
/// [`EmbeddedError::Install`] when the download fails or the archive does
/// not match its pin.
pub fn fetch_archive() -> Result<PathBuf, EmbeddedError> {
    if let Some(file) = local_archive() {
        return Ok(file);
    }
    let bytes = on_own_runtime(|runtime| runtime.block_on(download(CURRENT)))?;
    verify(&bytes, CURRENT)?;
    cached_archive()
        .filter(|file| file.is_file())
        .ok_or_else(|| {
            install_error(
                "the archive was downloaded, and the cache could not be written".to_string(),
                "check that the home directory is writable",
            )
        })
}

/// Extracts [`POSTGRES_VERSION`] into `server/<version>/` unless every
/// binary in [`REQUIRED_BINARIES`] is there.
///
/// An incomplete copy (a cache that keeps directories and drops files) is
/// removed first. The extraction goes to a directory beside it and is
/// renamed into place, so a process killed halfway leaves no directory that
/// looks installed.
async fn install(server_dir: &Path, config: &EmbeddedConfig) -> Result<(), EmbeddedError> {
    let installed = server_dir.join(POSTGRES_VERSION);
    if is_installed(&installed) {
        return Ok(());
    }
    let io = |path: &Path, source| EmbeddedError::Io {
        path: path.display().to_string(),
        source,
        help: "set `dir` under [db_embedded] to a directory this process can write",
    };
    if installed.exists() {
        std::fs::remove_dir_all(&installed).map_err(|e| io(&installed, e))?;
    }
    let bytes = archive_bytes(config).await?;
    verify(&bytes, CURRENT)?;
    let partial = server_dir.join(format!(".{POSTGRES_VERSION}.partial"));
    let _ = std::fs::remove_dir_all(&partial);
    postgresql_archive::extract(theseus::URL, &bytes, &partial)
        .await
        .map_err(|e| {
            install_error(
                e.to_string(),
                "delete the `server` directory and start again",
            )
        })?;
    std::fs::rename(&partial, &installed).map_err(|e| io(&installed, e))
}

/// Deletes every `server/<version>/` of the current major but the current
/// one and the newest older one, after a clean start (E30): a minor keeps
/// the file format, so the previous binaries are a rollback, and each more
/// copy costs about 100 MB. Another major's copies stay: `db-upgrade` and
/// its rollback read them. Best effort: a copy that cannot be deleted
/// stays.
fn prune_minors(server_dir: &Path) {
    let Ok(entries) = std::fs::read_dir(server_dir) else {
        return;
    };
    let names: Vec<String> = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    for name in minors_to_prune(&names, POSTGRES_VERSION) {
        let _ = std::fs::remove_dir_all(server_dir.join(name));
    }
}

/// The names [`prune_minors`] deletes: the versions of `current`'s major,
/// but `current` and the newest older one. Names that are not a version
/// (`.18.7.0.partial`) stay.
fn minors_to_prune(names: &[String], current: &str) -> Vec<String> {
    let parse = |name: &str| -> Option<Vec<u64>> {
        name.split('.').map(|part| part.parse().ok()).collect()
    };
    let Some(now) = parse(current) else {
        return Vec::new();
    };
    let mut older: Vec<(Vec<u64>, &String)> = names
        .iter()
        .filter_map(|name| parse(name).map(|v| (v, name)))
        .filter(|(v, _)| v.first() == now.first() && *v < now)
        .collect();
    older.sort();
    older.pop();
    older.into_iter().map(|(_, name)| name.clone()).collect()
}

/// Whether `dir` holds every binary in [`REQUIRED_BINARIES`], each a file
/// that is not empty.
fn is_installed(dir: &Path) -> bool {
    REQUIRED_BINARIES.iter().all(|name| {
        let file = dir
            .join("bin")
            .join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
        std::fs::metadata(file).is_ok_and(|m| m.is_file() && m.len() > 0)
    })
}

/// Checks `bytes` against the SHA-256 `pins` holds for this target.
pub(crate) fn verify(bytes: &[u8], pins: Pins) -> Result<(), EmbeddedError> {
    let target = postgresql_archive::matcher::target();
    let version = pins.version;
    let error = |message: String, help: String| EmbeddedError::Install {
        version,
        message,
        help,
    };
    let Some(pinned) = pins.pinned(target) else {
        return Err(error(
            format!("Postgres {version} has no archive for {target}"),
            "run on one of the targets in brocanth_db::embedded::ARCHIVE_SHA256".to_string(),
        ));
    };
    let found = sha256_hex(bytes);
    if found == pinned {
        return Ok(());
    }
    Err(error(
        format!(
            "the archive's SHA-256 is {found}, and brocanth-db pins {pinned} for {}; nothing \
             was extracted",
            pins.archive_name()
        ),
        format!(
            "the file is not the release archive: delete it and download {} again from \
             {}/releases/tag/{version}",
            pins.archive_name(),
            theseus::URL
        ),
    ))
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The archive, from the first source that has it: the bundled bytes,
/// [`EmbeddedConfig::archive`], [`ARCHIVE_ENV`], then in development the
/// cache or a download. The caller checks the pin.
async fn archive_bytes(config: &EmbeddedConfig) -> Result<Vec<u8>, EmbeddedError> {
    if let Some(bytes) = BUNDLED {
        // A copy: `extract` takes a `Vec`.
        return Ok(bytes.to_vec());
    }
    let named = config
        .archive
        .clone()
        .filter(|file| !file.as_os_str().is_empty())
        .map(|file| (file, "`archive` under [db_embedded]".to_string()))
        .or_else(|| {
            std::env::var_os(ARCHIVE_ENV)
                .filter(|v| !v.is_empty())
                .map(|file| (PathBuf::from(file), ARCHIVE_ENV.to_string()))
        });
    if let Some((file, from)) = named {
        return std::fs::read(&file).map_err(|e| {
            install_error(
                format!("{from} names {}: {e}", file.display()),
                format!("set it to the path of {}", archive_name()),
            )
        });
    }
    if config.mode == Mode::Production {
        return Err(install_error(
            "production never downloads the archive, and none is bundled, named or installed"
                .to_string(),
            format!(
                "bundle it (`BROCANTH_POSTGRES_BUNDLE=<file> cargo build --release`), or pass \
                 --db_embedded.archive=<file> with {} from {}/releases/tag/{POSTGRES_VERSION}",
                archive_name(),
                theseus::URL
            ),
        ));
    }
    if let Some(bytes) = cached_archive().and_then(|file| std::fs::read(file).ok()) {
        return Ok(bytes);
    }
    download(CURRENT).await
}

/// One download of `pins`'s release from GitHub, written to the cache once
/// it matches its pin.
async fn download(pins: Pins) -> Result<Vec<u8>, EmbeddedError> {
    let version = VersionReq::parse(&format!("={}", pins.version)).expect("a pinned version");
    let (_, bytes) = postgresql_archive::get_archive(theseus::URL, &version)
        .await
        .map_err(|e| EmbeddedError::Install {
            version: pins.version,
            message: format!("the download failed: {e}"),
            help: format!(
                "the first start downloads {} from {}/releases: check the network, set \
                 GITHUB_TOKEN behind a rate limit, or download it by hand and set {ARCHIVE_ENV} \
                 to its path",
                pins.archive_name(),
                theseus::URL
            ),
        })?;
    // Not cached unless it matches the pin.
    verify(&bytes, pins)?;
    if let Some(file) = cached_archive_of(pins) {
        // Best effort: a cache that cannot be written costs a download at the
        // next install, nothing more. Written aside and renamed, so a reader
        // never sees half a file.
        let aside = file.with_extension(format!("{}.partial", std::process::id()));
        let written = file
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(&aside, &bytes))
            .and_then(|()| std::fs::rename(&aside, &file));
        if written.is_err() {
            let _ = std::fs::remove_file(&aside);
        }
    }
    Ok(bytes)
}

fn install_error(message: String, help: impl Into<String>) -> EmbeddedError {
    EmbeddedError::Install {
        version: POSTGRES_VERSION,
        message,
        help: help.into(),
    }
}

fn create_error(message: &str) -> EmbeddedError {
    EmbeddedError::Server {
        action: "create the database",
        message: message.to_string(),
        help: "the server started and refused the superuser password: to change it, give the \
               old one too (--db_embedded.superuser_password_previous_file=PATH or \
               --db_embedded.superuser_password_previous_env=VAR), and the start sets the new \
               one; or set `superuser_password` back to the old one"
            .to_string(),
    }
}

/// `Settings::new` makes a temporary data directory and password file and
/// keeps them. This takes its other defaults and removes those two, so a
/// start leaves nothing in the temporary directory.
fn settings_without_temp_dirs() -> Settings {
    let defaults = Settings::new();
    let _ = std::fs::remove_dir(&defaults.data_dir);
    if let Some(dir) = defaults.password_file.parent() {
        let _ = std::fs::remove_dir(dir);
    }
    defaults
}

fn absolute(dir: &Path) -> Result<PathBuf, EmbeddedError> {
    std::path::absolute(dir).map_err(|source| EmbeddedError::Io {
        path: dir.display().to_string(),
        source,
        help: "start the process from a directory that exists",
    })
}

/// A password: the file's, or a new one written to it with mode `0600`.
///
/// For the superuser, `initdb` reads the file once, when it creates the
/// cluster, so the two stay together. A new one is 32 bytes from the
/// operating system's random source, in hex.
fn secret(file: &Path) -> Result<String, EmbeddedError> {
    let io = |source| EmbeddedError::Io {
        path: file.display().to_string(),
        source,
        help: "delete the `password` file and `data/` beside it together, and start again",
    };
    match std::fs::read_to_string(file) {
        Ok(found) if !found.trim().is_empty() => return Ok(found.trim().to_string()),
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(io(e)),
    }
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| io(std::io::Error::other(e.to_string())))?;
    let made: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    write_private(file, &made).map_err(io)?;
    Ok(made)
}

/// Writes `contents` to `path`, readable by its owner only.
fn write_private(path: &Path, contents: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.create(true).truncate(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        options.mode(0o600);
        let mut file = options.open(path)?;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        file.write_all(contents.as_bytes())
    }
    #[cfg(not(unix))]
    {
        options.open(path)?.write_all(contents.as_bytes())
    }
}

/// Production: copies each new line of the server's log file to stderr,
/// with the prefix `postgres: `. `pg_ctl` detaches the server and writes its
/// log to a file; a container platform collects stderr only.
struct Follower {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Follower {
    /// Follows `log` from byte `from`.
    ///
    /// `collected`: with the logging collector, the data directory and the
    /// collector's file before the start with its length. The follower then
    /// follows the file `current_logfiles` names too, and the next one at
    /// each rotation; `log` keeps the lines from before the collector runs.
    fn start(
        log: PathBuf,
        from: u64,
        collected: Option<(PathBuf, Option<(PathBuf, u64)>)>,
    ) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let thread = std::thread::spawn(move || {
            let mut main = Source::new(log, from);
            let mut current: Option<Source> = None;
            loop {
                let last = flag.load(Ordering::Acquire);
                main.copy();
                if let Some((data, before)) = &collected {
                    let file = collector_file(data)
                        .filter(|file| Some(file) != current.as_ref().map(|s| &s.path));
                    if let Some(file) = file {
                        // A rotation: the rest of the old file, then the new.
                        if let Some(mut old) = current.take() {
                            old.copy();
                            old.flush();
                        }
                        let from = match before {
                            Some((path, length)) if *path == file => *length,
                            _ => 0,
                        };
                        current = Some(Source::new(file, from));
                    }
                    if let Some(source) = &mut current {
                        source.copy();
                    }
                }
                if last {
                    main.flush();
                    if let Some(source) = &mut current {
                        source.flush();
                    }
                    return;
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        });
        Self {
            stop,
            thread: Some(thread),
        }
    }

    /// Copies what is left, and ends the thread.
    fn finish(mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// A log file the follower copies to stderr.
struct Source {
    path: PathBuf,
    offset: u64,
    /// The start of a line not yet ended.
    pending: String,
}

impl Source {
    fn new(path: PathBuf, offset: u64) -> Self {
        Self {
            path,
            offset,
            pending: String::new(),
        }
    }

    /// Copies each new whole line, with the prefix `postgres: `.
    fn copy(&mut self) {
        let read = read_from(&self.path, &mut self.offset);
        self.pending.push_str(&read);
        while let Some(end) = self.pending.find('\n') {
            eprintln!("postgres: {}", &self.pending[..end]);
            self.pending.drain(..=end);
        }
    }

    /// Copies a line the file did not end.
    fn flush(&mut self) {
        if !self.pending.is_empty() {
            eprintln!("postgres: {}", self.pending);
            self.pending.clear();
        }
    }
}

/// The file the logging collector writes now: the `stderr` line of
/// `<data>/current_logfiles`, relative to `data`.
fn collector_file(data: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(data.join("current_logfiles")).ok()?;
    text.lines()
        .find_map(|line| line.strip_prefix("stderr "))
        .map(|file| data.join(file.trim()))
}

/// What `log` holds after `offset`, as text; moves `offset` to its end.
fn read_from(log: &Path, offset: &mut u64) -> String {
    let Ok(mut file) = File::open(log) else {
        return String::new();
    };
    if file.seek(SeekFrom::Start(*offset)).is_err() {
        return String::new();
    }
    let mut bytes = Vec::new();
    if file.read_to_end(&mut bytes).is_err() {
        return String::new();
    }
    *offset += bytes.len() as u64;
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Writes a `pg_dump --format=custom` of `config.database` to `file`.
///
/// When a process runs the server of `config.dir`, the dump connects to it
/// and owns nothing: the application keeps serving. Otherwise this starts
/// the server for the dump, in `config.mode`, and stops it. The dump is
/// written aside and renamed, so `file` is whole or absent.
///
/// # Errors
///
/// [`EmbeddedError`], with a `help:` line, when `dir` holds no cluster, the
/// server cannot start, or `pg_dump` fails.
pub fn backup(config: &EmbeddedConfig, file: &Path) -> Result<(), EmbeddedError> {
    let dir = existing_cluster(config)?;
    let password = superuser_password(&dir, config)?.value;
    let socket = socket_dir(config, &dir)?;
    let aside = file.with_extension("partial");
    let run = |port: u16| {
        let mut dump = client(&dir, "pg_dump", port, &password, socket.as_deref());
        dump.arg("--format=custom")
            .arg("--file")
            .arg(&aside)
            .arg(&config.database);
        run_client(dump, "back up")?;
        // The dump holds every row: readable by its owner only.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&aside, std::fs::Permissions::from_mode(0o600));
        }
        std::fs::rename(&aside, file).map_err(|source| EmbeddedError::Io {
            path: file.display().to_string(),
            source,
            help: "write the backup to a directory this process can write",
        })
    };
    if let Some(port) = running_elsewhere(&dir)? {
        return run(port);
    }
    let server = EmbeddedPostgres::start(config)?;
    let done = run(server.port());
    server.stop()?;
    done
}

/// Replaces `config.database` with the content of a `pg_dump
/// --format=custom` file, such as one [`backup`] wrote.
///
/// The application must be stopped: the call is refused while a process
/// runs the server. It starts the server, restores into a new database in
/// one transaction, and swaps the names only when the restore succeeded, so
/// a failed restore leaves the database as it was. Then it stops the
/// server.
///
/// The roles the dump names (the application role, and roles a migration
/// created) must exist: restore into the directory the dump came from, or
/// start the application once on the new directory first.
///
/// # Errors
///
/// [`EmbeddedError`], with a `help:` line, when a process runs the server,
/// `file` cannot be read, or `pg_restore` fails.
pub fn restore(config: &EmbeddedConfig, file: &Path) -> Result<(), EmbeddedError> {
    if !file.is_file() {
        return Err(EmbeddedError::Config {
            message: format!("{} is not a file", file.display()),
            help: "pass the path of a file `db-backup` wrote".to_string(),
        });
    }
    let dir = existing_cluster(config)?;
    if running_elsewhere(&dir)?.is_some() {
        return Err(EmbeddedError::Config {
            message: format!("a process runs the server of {}", dir.display()),
            help: "stop the application, run the restore, and start the application again"
                .to_string(),
        });
    }
    let database = config.database.clone();
    let incoming = format!("{database}_restore");
    let previous = format!("{database}_previous");
    if previous.len() > 63 {
        return Err(EmbeddedError::Config {
            message: format!("the database name `{database}` is too long to restore beside"),
            help: "use a database name of at most 54 characters".to_string(),
        });
    }
    let password = superuser_password(&dir, config)?.value;
    let socket = socket_dir(config, &dir)?;
    let server = EmbeddedPostgres::start(config)?;
    let port = server.port();
    let settings = admin_settings(&dir, port, &password, socket.clone());
    let owner = config
        .app_role
        .clone()
        .unwrap_or_else(|| postgresql_embedded::BOOTSTRAP_SUPERUSER.to_string());
    let (q_db, q_in, q_prev) = (
        quote_ident(&database),
        quote_ident(&incoming),
        quote_ident(&previous),
    );
    let sql = |statements: Vec<String>| {
        let settings = settings.clone();
        on_own_runtime(move |runtime| {
            runtime.block_on(async {
                let mut conn = superuser(&settings).await?;
                for statement in &statements {
                    execute(&mut conn, statement, "restore").await?;
                }
                let _ = conn.close().await;
                Ok(())
            })
        })
    };
    let done = sql(vec![
        format!("DROP DATABASE IF EXISTS {q_in}"),
        format!("CREATE DATABASE {q_in} OWNER {}", quote_ident(&owner)),
    ])
    .and_then(|()| {
        let mut load = client(&dir, "pg_restore", port, &password, socket.as_deref());
        load.args(["--exit-on-error", "--single-transaction", "--dbname"])
            .arg(&incoming)
            .arg(file);
        run_client(load, "restore").inspect_err(|_| {
            let _ = sql(vec![format!("DROP DATABASE IF EXISTS {q_in}")]);
        })
    })
    .and_then(|()| {
        sql(vec![
            format!("DROP DATABASE IF EXISTS {q_prev}"),
            format!("ALTER DATABASE {q_db} RENAME TO {q_prev}"),
            format!("ALTER DATABASE {q_in} RENAME TO {q_db}"),
            format!("DROP DATABASE {q_prev}"),
        ])
    });
    server.stop()?;
    done
}

/// The canonical `config.dir`, when it holds a cluster.
fn existing_cluster(config: &EmbeddedConfig) -> Result<PathBuf, EmbeddedError> {
    let dir = std::fs::canonicalize(&config.dir).unwrap_or_else(|_| config.dir.clone());
    if dir.join("data/postgresql.conf").is_file() {
        return Ok(dir);
    }
    Err(EmbeddedError::Config {
        message: format!("{} holds no cluster", dir.display()),
        help: "pass the `dir` the application runs on (`--db_embedded.dir`), or start the \
               application once to create it"
            .to_string(),
    })
}

/// The port of the server another handle runs on `dir`, or `None` when
/// nobody holds `users.lock`.
fn running_elsewhere(dir: &Path) -> Result<Option<u16>, EmbeddedError> {
    let users = open_lock(&dir.join("users.lock"))?;
    match users.try_lock() {
        Ok(()) => Ok(None),
        Err(TryLockError::WouldBlock) => running_port(&dir.join("data")).map(Some),
        Err(TryLockError::Error(source)) => Err(EmbeddedError::Io {
            path: dir.join("users.lock").display().to_string(),
            source,
            help: "set `dir` under [db_embedded] to a directory on a local disk",
        }),
    }
}

/// The superuser's settings for the server on `port`, through `socket`
/// when it listens on one.
fn admin_settings(dir: &Path, port: u16, password: &str, socket: Option<PathBuf>) -> Settings {
    Settings {
        installation_dir: dir.join("server").join(POSTGRES_VERSION),
        password_file: dir.join("password"),
        data_dir: dir.join("data"),
        host: "localhost".to_string(),
        port,
        password: url_encoded(password),
        version: pinned_version(),
        temporary: false,
        socket_dir: socket,
        ..settings_without_temp_dirs()
    }
}

/// A client binary of the installed server, connected to one running
/// server as the superuser: [`EmbeddedPostgres::superuser_client`].
///
/// The password goes in `PGPASSWORD`, never on the command line, where `ps`
/// shows it. `Debug` leaves it out.
#[derive(Clone)]
pub struct SuperuserClient {
    dir: PathBuf,
    port: u16,
    password: String,
    socket: Option<PathBuf>,
}

impl std::fmt::Debug for SuperuserClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SuperuserClient")
            .field("dir", &self.dir)
            .field("port", &self.port)
            .field("socket", &self.socket)
            .finish_non_exhaustive()
    }
}

impl SuperuserClient {
    /// The server's directory (`dir` of its config, canonical): the spool
    /// is `<dir>/wal-spool`, and `pg_controldata` reads `<dir>/data`.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The binary `name` of `server/<version>/bin` (`pg_basebackup`, …),
    /// with `--host`, `--port`, `--username` and `--no-password` set, and
    /// the password in its environment. The caller adds its own arguments.
    pub fn command(&self, name: &str) -> Command {
        client(
            &self.dir,
            name,
            self.port,
            &self.password,
            self.socket.as_deref(),
        )
    }
}

/// A client binary of the installed server, connected as the superuser to
/// the server on `port`, through `socket` when it listens on one. The
/// password goes in `PGPASSWORD`, never on the command line.
fn client(dir: &Path, name: &str, port: u16, password: &str, socket: Option<&Path>) -> Command {
    let binary = dir
        .join("server")
        .join(POSTGRES_VERSION)
        .join("bin")
        .join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    let mut command = Command::new(binary);
    // A host that starts with `/` is a socket directory to libpq.
    let host = socket.map_or_else(|| "localhost".into(), |dir| dir.as_os_str().to_owned());
    command
        .env("PGPASSWORD", password)
        .arg("--host")
        .arg(host)
        .args(["--port", &port.to_string()])
        .args(["--username", postgresql_embedded::BOOTSTRAP_SUPERUSER])
        .arg("--no-password");
    command
}

fn run_client(mut command: Command, action: &'static str) -> Result<(), EmbeddedError> {
    let program = command.get_program().to_string_lossy().into_owned();
    let out = command.output().map_err(|e| EmbeddedError::Server {
        action,
        message: format!("{program}: {e}"),
        help: "start the application once on this `dir`, so the binaries are installed".to_string(),
    })?;
    if out.status.success() {
        return Ok(());
    }
    Err(EmbeddedError::Server {
        action,
        message: String::from_utf8_lossy(&out.stderr).trim().to_string(),
        help: format!("{program} failed with the message above; nothing was replaced"),
    })
}

/// Runs `work` to the end on a new thread with a current-thread runtime.
///
/// A plugin hook is synchronous and may run inside the application's
/// runtime, where `block_on` panics. A thread of its own has no runtime.
fn on_own_runtime<F, T>(work: F) -> Result<T, EmbeddedError>
where
    F: FnOnce(&tokio::runtime::Runtime) -> Result<T, EmbeddedError> + Send + 'static,
    T: Send + 'static,
{
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|source| EmbeddedError::Io {
                path: "a Tokio runtime".to_string(),
                source,
                help: "the process could not make a thread's runtime: check its limits",
            })?;
        work(&runtime)
    })
    .join()
    .unwrap_or_else(|_| {
        Err(EmbeddedError::Server {
            action: "start or stop",
            message: "the thread that drives it panicked".to_string(),
            help: "read the panic message above; it names the cause".to_string(),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("brocanth-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a temporary directory");
        dir
    }

    #[test]
    fn a_start_refuses_a_recovery_swap_that_is_not_done() {
        let dir = temp("recover-swap");
        assert!(check_recover_swap(&dir).is_ok(), "an empty dir");
        std::fs::create_dir_all(dir.join(DATA_RESTORE)).unwrap();
        let cut = check_recover_swap(&dir)
            .expect_err("data.restore and no data")
            .to_string();
        assert!(cut.contains("stopped before its swap"), "{cut}");
        assert!(cut.contains("help: "), "{cut}");
        std::fs::create_dir_all(dir.join("data")).unwrap();
        assert!(check_recover_swap(&dir).is_ok(), "a leftover beside data/");
        std::fs::write(dir.join(RECOVER_SWAP), "{}").unwrap();
        let pending = check_recover_swap(&dir).expect_err("a marker").to_string();
        assert!(pending.contains("db-recover --resume"), "{pending}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wal_archiving_sets_basic_archive_into_the_spool() {
        let dir = temp("wal-spool");
        let options = archive_options(&dir, &WalArchiving::default()).expect("the options");
        let spool = dir.join(WAL_SPOOL);
        assert_eq!(
            options,
            [
                ("archive_mode".to_string(), "on".to_string()),
                ("archive_library".to_string(), "basic_archive".to_string()),
                (
                    "basic_archive.archive_directory".to_string(),
                    spool.display().to_string()
                ),
                ("archive_timeout".to_string(), "60s".to_string()),
            ]
        );
        assert!(spool.is_dir());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&spool).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wal_archiving_refuses_what_it_cannot_run() {
        let mut config = EmbeddedConfig::new("tmp/postgres", "app");
        assert!(check_wal_archiving(&config).is_ok(), "off checks nothing");
        config.server.other = vec!["archive_command = 'cp %p /x/%f'".to_string()];
        assert!(
            check_wal_archiving(&config).is_ok(),
            "an operator's own archiver stays possible without the module"
        );
        config.wal_archiving = Some(WalArchiving::default());
        for entry in [
            "archive_command = 'cp %p /x/%f'",
            "archive_mode=off",
            "archive_library = basic_archive",
            "basic_archive.archive_directory = '/x'",
            "archive_timeout = 5min",
            "restore_command = 'cp /x/%f %p'",
        ] {
            config.server.other = vec![entry.to_string()];
            let error = check_wal_archiving(&config).expect_err(entry).to_string();
            assert!(error.contains("one WAL archiving sets"), "{entry}: {error}");
            assert!(error.contains("\nhelp: "), "{entry}: {error}");
        }
        config.server.other = vec!["wal_compression = zstd".to_string()];
        assert!(check_wal_archiving(&config).is_ok());
        config.wal_archiving = Some(WalArchiving {
            timeout: Duration::from_millis(500),
        });
        let error = check_wal_archiving(&config)
            .expect_err("too short")
            .to_string();
        assert!(error.contains("under one second"), "{error}");
    }

    #[test]
    fn a_directory_with_no_cluster_has_no_identity() {
        let dir = temp("no-cluster");
        let error = cluster_identity(&dir).expect_err("no binaries").to_string();
        assert!(error.contains("read the cluster's identity"), "{error}");
        assert!(error.contains("help: "), "{error}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_password_is_made_once_and_read_back() {
        let dir = temp("embedded");
        let file = dir.join("password");
        let made = secret(&file).expect("made");
        assert_eq!(made.len(), 64);
        assert!(made.chars().all(|c| c.is_ascii_hexdigit()), "{made}");
        assert_eq!(secret(&file).expect("read"), made);
        assert_ne!(secret(&dir.join("other")).expect("made"), made);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&file)
                .expect("metadata")
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600, "{mode:o}");
        }
        std::fs::remove_dir_all(&dir).expect("removed");
    }

    #[test]
    fn a_redacted_url_keeps_all_but_the_password() {
        assert_eq!(
            redact("postgresql://postgres:secret@localhost:5432/app"),
            "postgresql://postgres:<redacted>@localhost:5432/app"
        );
    }

    #[test]
    fn the_port_is_the_fourth_line_of_postmaster_pid() {
        let dir = temp("pid");
        std::fs::write(
            dir.join("postmaster.pid"),
            "123\n/data\n1700000000\n54321\n",
        )
        .expect("written");
        assert_eq!(running_port(&dir).expect("a port"), 54321);
        std::fs::remove_dir_all(&dir).expect("removed");
        assert!(running_port(&dir).is_err());
    }

    #[test]
    fn neither_debug_form_prints_the_url() {
        let url = EmbeddedUrl("postgresql://postgres:secret@localhost:1/x".to_string());
        assert!(!format!("{url:?}").contains("secret"));
    }

    #[test]
    fn an_empty_database_name_is_refused_with_help() {
        let refused = EmbeddedPostgres::start(&EmbeddedConfig::new("unused", ""))
            .expect_err("no database name");
        let text = refused.to_string();
        assert!(text.contains("help:"), "{text}");
    }

    #[test]
    fn every_supported_target_has_a_pin() {
        assert_eq!(ARCHIVE_SHA256.len(), 8);
        for (target, hash) in ARCHIVE_SHA256 {
            assert_eq!(hash.len(), 64, "{target}");
            assert!(
                hash.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')),
                "{target}"
            );
        }
        assert!(pinned_sha256(postgresql_archive::matcher::target()).is_some());
        assert!(pinned_sha256("riscv64gc-unknown-linux-gnu").is_none());
    }

    #[test]
    fn the_previous_major_has_a_pin_for_every_target() {
        assert_eq!(PREVIOUS.major() + 1, CURRENT.major());
        let targets = |table: &[(&'static str, &'static str)]| -> Vec<&'static str> {
            table.iter().map(|(t, _)| *t).collect()
        };
        assert_eq!(targets(PREVIOUS_ARCHIVE_SHA256), targets(ARCHIVE_SHA256));
        for (target, hash) in PREVIOUS_ARCHIVE_SHA256 {
            assert_eq!(hash.len(), 64, "{target}");
            assert!(
                hash.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')),
                "{target}"
            );
            assert_ne!(Some(*hash), pinned_sha256(target), "{target}");
        }
        assert!(previous_pinned_sha256(postgresql_archive::matcher::target()).is_some());
    }

    #[test]
    fn an_archive_that_does_not_match_its_pin_is_refused() {
        for pins in [CURRENT, PREVIOUS] {
            let refused = verify(b"not the release archive", pins).expect_err("refused");
            let text = refused.to_string();
            assert!(text.contains("SHA-256"), "{text}");
            assert!(text.contains("nothing was extracted"), "{text}");
            assert!(text.contains(&pins.archive_name()), "{text}");
            assert!(text.contains("help:"), "{text}");
        }
    }

    #[test]
    fn a_clean_start_keeps_the_current_minor_and_one_previous() {
        let names: Vec<String> = [
            "18.5.0",
            "18.6.1",
            "18.7.0",
            "17.12.0",
            ".18.7.0.partial",
            "18.10.0",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let mut pruned = minors_to_prune(&names, "18.7.0");
        pruned.sort();
        assert_eq!(pruned, vec!["18.5.0".to_string()]);
        assert!(minors_to_prune(&["18.7.0".to_string()], "18.7.0").is_empty());
    }

    #[test]
    fn a_production_directory_is_absolute_and_not_temporary() {
        let relative = check_production_dir(Path::new("tmp/postgres")).expect_err("relative");
        assert!(
            relative.to_string().contains("--db_embedded.dir="),
            "{relative}"
        );
        let temporary = std::env::temp_dir().join("app");
        let refused = check_production_dir(&temporary).expect_err("temporary");
        assert!(refused.to_string().contains("temporary"), "{refused}");
        assert!(check_production_dir(Path::new("/var/lib/my-app")).is_ok());
    }

    #[test]
    fn a_cluster_of_another_major_version_is_refused_with_the_steps() {
        let dir = temp("major");
        assert!(check_major(&dir).is_ok(), "no cluster yet");
        std::fs::write(dir.join("PG_VERSION"), "18\n").expect("written");
        assert!(check_major(&dir).is_ok());
        std::fs::write(dir.join("PG_VERSION"), "17\n").expect("written");
        let text = check_major(&dir).expect_err("17").to_string();
        assert!(text.contains("Postgres 17 cluster"), "{text}");
        assert!(
            text.contains("help:") && text.contains("db-upgrade") && text.contains("on-start"),
            "{text}"
        );
        std::fs::write(dir.join("PG_VERSION"), "19\n").expect("written");
        let text = check_major(&dir).expect_err("19").to_string();
        assert!(
            text.contains("help:") && text.contains("db-restore"),
            "{text}"
        );
        std::fs::remove_dir_all(&dir).expect("removed");
    }

    #[test]
    fn an_emptied_server_copy_is_not_installed() {
        let dir = temp("installed");
        std::fs::create_dir_all(dir.join("bin")).expect("bin");
        assert!(!is_installed(&dir), "an empty tree");
        for name in REQUIRED_BINARIES {
            let file = dir
                .join("bin")
                .join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
            std::fs::write(&file, "").expect("written");
        }
        assert!(!is_installed(&dir), "empty files");
        for name in REQUIRED_BINARIES {
            let file = dir
                .join("bin")
                .join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
            std::fs::write(&file, "binary").expect("written");
        }
        assert!(is_installed(&dir));
        std::fs::remove_dir_all(&dir).expect("removed");
    }

    #[test]
    fn pg_hba_password_rules_become_scram() {
        let hba = "# TYPE DATABASE USER ADDRESS METHOD\n\
                   # \"local\" uses password\n\
                   local all all password\n\
                   host all all 127.0.0.1/32 password\n\
                   host replication all ::1/128 trust\n";
        let out = scram_only(hba);
        assert!(out.contains("local all all scram-sha-256\n"), "{out}");
        assert!(out.contains("127.0.0.1/32 scram-sha-256\n"), "{out}");
        assert!(out.contains("# \"local\" uses password\n"), "comments stay");
        assert!(out.contains("::1/128 trust\n"));
    }

    #[test]
    fn listen_is_tcp_or_socket() {
        assert_eq!("tcp".parse::<Listen>().expect("tcp"), Listen::Tcp);
        assert_eq!("socket".parse::<Listen>().expect("socket"), Listen::Socket);
        let refused = "unix".parse::<Listen>().expect_err("unix").to_string();
        assert!(refused.contains("help:"), "{refused}");
    }

    #[cfg(unix)]
    #[test]
    fn a_socket_path_over_the_limit_is_refused_at_start_with_help() {
        let mut config = EmbeddedConfig::new("/var/lib/app", "app");
        let dir = Path::new("/var/lib/app");
        assert_eq!(socket_dir(&config, dir).expect("tcp"), None);
        config.listen = Listen::Socket;
        assert_eq!(
            socket_dir(&config, dir).expect("short"),
            Some(dir.to_path_buf())
        );
        let long = PathBuf::from(format!("/{}", "d".repeat(SOCKET_PATH_MAX)));
        config.socket_dir = Some(long.clone());
        let text = socket_dir(&config, dir).expect_err("long").to_string();
        assert!(
            text.contains("bytes, and this system takes at most"),
            "{text}"
        );
        assert!(text.contains("help: set `socket_dir`"), "{text}");
        // The limit counts the socket's own name, `.s.PGSQL.<port>`.
        let fits = PathBuf::from(format!("/{}", "d".repeat(SOCKET_PATH_MAX - 16)));
        assert!(check_socket_dir(&fits).is_ok());
        assert!(check_socket_dir(&fits.join("x")).is_err());
        assert!(check_socket_dir(Path::new("/run/my app")).is_err());
    }

    #[test]
    fn a_password_in_a_url_is_percent_encoded() {
        assert_eq!(url_encoded("abc-09._~"), "abc-09._~");
        assert_eq!(url_encoded("p@ss/w:rd%"), "p%40ss%2Fw%3Ard%25");
    }

    #[test]
    fn the_superuser_password_comes_from_the_config_or_the_file() {
        let dir = temp("superuser");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("data")).expect("data");
        let mut config = EmbeddedConfig::new(&dir, "app");

        // Given, on a new directory: no file is written.
        config.superuser_password = Some("from a secret".to_string());
        let given = superuser_password(&dir, &config).expect("given");
        assert!(given.given && given.value == "from a secret");
        assert!(!dir.join("password").exists());

        // Neither, on a cluster made with a given one: refused, not a new
        // random password the cluster does not know.
        std::fs::write(dir.join("data/postgresql.conf"), "").expect("written");
        config.superuser_password = None;
        let text = superuser_password(&dir, &config)
            .err()
            .expect("refused")
            .to_string();
        assert!(text.contains("superuser_password_file"), "{text}");

        // A generated file and another given password: the file holds the
        // old one, and the start changes the cluster's from it.
        std::fs::write(dir.join("password"), "generated\n").expect("written");
        config.superuser_password = Some("other".to_string());
        let other = superuser_password(&dir, &config).expect("a change");
        assert!(other.given && other.value == "other");
        assert_eq!(other.previous, ["generated"]);
        // With a previous password given too, both are tried, the given one
        // first.
        config.superuser_password_previous = Some("older".to_string());
        let both = superuser_password(&dir, &config).expect("a change");
        assert_eq!(both.previous, ["older", "generated"]);
        config.superuser_password_previous = None;
        // The same one is accepted, and the file stays as it is.
        config.superuser_password = Some("generated".to_string());
        let same = superuser_password(&dir, &config).expect("same");
        assert!(same.given && same.previous.is_empty());
        config.superuser_password = Some("two\nlines".to_string());
        assert!(superuser_password(&dir, &config).is_err());
        // Neither, with the file: the file's.
        config.superuser_password = Some(String::new());
        let kept = superuser_password(&dir, &config).expect("the file");
        assert!(!kept.given && kept.value == "generated");
        // A previous password without a new one means nothing: refused.
        config.superuser_password_previous = Some("older".to_string());
        let text = superuser_password(&dir, &config)
            .err()
            .expect("refused")
            .to_string();
        assert!(text.contains("help: set `superuser_password`"), "{text}");
        config.superuser_password = Some("other".to_string());
        config.superuser_password_previous = Some("two\nlines".to_string());
        assert!(superuser_password(&dir, &config).is_err());
        std::fs::remove_dir_all(&dir).expect("removed");
    }

    #[test]
    fn a_password_statement_escapes_quotes_and_keeps_the_value_out_of_the_log() {
        let sql = password_statement("postgres", "it's\\");
        assert!(
            sql.ends_with("ALTER ROLE \"postgres\" PASSWORD 'it''s\\'"),
            "{sql}"
        );
        assert!(sql.contains("log_min_error_statement = panic"), "{sql}");
        assert!(sql.contains("log_statement = none"), "{sql}");
        assert!(sql.contains("standard_conforming_strings = on"), "{sql}");
    }

    #[test]
    fn the_refusal_of_a_lost_password_names_the_single_user_recovery() {
        let text = lost_password(Path::new("/var/lib/app")).to_string();
        assert!(
            text.contains("help:") && text.contains("--single"),
            "{text}"
        );
        assert!(text.contains("-D /var/lib/app/data"), "{text}");
    }

    #[test]
    fn the_config_debug_form_hides_the_superuser_password() {
        let mut config = EmbeddedConfig::new("dir", "app");
        config.superuser_password = Some("not-for-the-log".to_string());
        config.superuser_password_previous = Some("nor-this".to_string());
        config.app_password = Some("nor-that".to_string());
        let printed = format!("{config:?}");
        assert!(!printed.contains("nor-that"), "{printed}");
        assert!(!printed.contains("not-for-the-log"), "{printed}");
        assert!(!printed.contains("nor-this"), "{printed}");
        assert!(printed.contains("<redacted>"), "{printed}");
    }

    #[test]
    fn no_server_setting_keeps_every_postgres_default() {
        let none = ServerSettings::default();
        assert!(none.options().expect("valid").is_empty());
        assert!(!none.collector());
    }

    #[test]
    fn server_settings_become_command_line_options() {
        let server = ServerSettings {
            shared_buffers: Some("256MB".to_string()),
            max_connections: Some(50),
            work_mem: Some(String::new()),
            log_rotation_age: None,
            log_rotation_size: Some("10MB".to_string()),
            other: vec![
                "effective_cache_size=1GB".to_string(),
                "log_line_prefix = '%m [%p] '".to_string(),
            ],
        };
        let options = server.options().expect("valid");
        let get = |name: &str| {
            options
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(get("shared_buffers"), Some("256MB"));
        assert_eq!(get("max_connections"), Some("50"));
        assert_eq!(get("work_mem"), None, "empty: the default");
        assert_eq!(get("logging_collector"), Some("on"));
        assert_eq!(get("log_directory"), Some("log"));
        assert_eq!(get("log_rotation_size"), Some("10MB"));
        assert_eq!(get("log_rotation_age"), None);
        assert_eq!(get("effective_cache_size"), Some("1GB"));
        assert_eq!(get("log_line_prefix"), Some("%m [%p] "), "quotes dropped");
        // Quoted for the shell `pg_ctl` starts the server through.
        assert_eq!(shell_value("256MB"), "256MB");
        assert_eq!(shell_value("%m [%p] "), "'%m [%p] '");
        assert_eq!(shell_value(""), "''");
    }

    #[test]
    fn a_bad_server_setting_is_refused_with_help() {
        for (entry, says) in [
            ("no equals sign", "name = value"),
            ("Bad-Name = 1", "name = value"),
            ("listen_addresses = '*'", "brocanth sets"),
            ("logging_collector = on", "brocanth sets"),
            ("lc_messages = 'de_DE.UTF-8'", "SET lc_messages"),
            (
                "shared_buffers = 1GB",
                "`shared_buffers` under [db_embedded]",
            ),
            ("log_line_prefix = it's", "a quote"),
        ] {
            let server = ServerSettings {
                other: vec![entry.to_string()],
                ..ServerSettings::default()
            };
            let text = server.options().expect_err(entry).to_string();
            assert!(
                text.contains("help:") && text.contains(says),
                "{entry}: {text}"
            );
        }
    }

    #[test]
    fn the_collector_names_its_current_file_in_current_logfiles() {
        let dir = temp("logfiles");
        assert_eq!(collector_file(&dir), None);
        std::fs::write(
            dir.join("current_logfiles"),
            "stderr log/postgresql-2026-12-02_101500.log\n",
        )
        .expect("written");
        assert_eq!(
            collector_file(&dir),
            Some(dir.join("log/postgresql-2026-12-02_101500.log"))
        );
        std::fs::remove_dir_all(&dir).expect("removed");
    }

    #[test]
    fn an_application_password_needs_a_role_and_one_line() {
        let mut config = EmbeddedConfig::new("unused", "app");
        config.app_password = Some("secret".to_string());
        let text = EmbeddedPostgres::start(&config)
            .expect_err("no role")
            .to_string();
        assert!(text.contains("help: set `app_role`"), "{text}");
        config.app_password = Some("two\nlines".to_string());
        assert!(app_password(&config).is_err());
        config.app_password = Some(String::new());
        assert_eq!(app_password(&config).expect("empty"), None);
    }

    #[test]
    fn a_start_log_names_a_taken_port() {
        let log = "LOG:  could not bind IPv6 address \"::1\": Address already in use\n\
                   HINT:  Is another postmaster already running on port 5433?";
        assert!(port_taken(log, 5433));
        assert!(port_taken(
            "FATAL:  lock file \"/tmp/.s.PGSQL.5433.lock\" already exists",
            5433
        ));
        assert!(!port_taken(
            "FATAL:  lock file \"/tmp/.s.PGSQL.5434.lock\" already exists",
            5433
        ));
        assert!(!port_taken(
            "FATAL:  data directory has wrong ownership",
            5433
        ));
    }

    /// Listeners on one free port, on each address.
    fn hold(addresses: &[&str]) -> (u16, Vec<std::net::TcpListener>) {
        let mut port = 0;
        let mut held = Vec::new();
        for address in addresses {
            let listener = std::net::TcpListener::bind((*address, port)).expect("a listener");
            port = listener.local_addr().expect("an address").port();
            held.push(listener);
        }
        (port, held)
    }

    /// A start with `port = 0` picks again past ports another process holds;
    /// a fixed port that another process holds fails. Under `mise run
    /// embedded`: it starts a real server.
    #[test]
    fn a_picked_port_another_process_holds_is_picked_again() {
        if !archive_on_machine() {
            eprintln!("skipped: no Postgres archive on this machine (`mise run embedded`)");
            return;
        }
        let ipv6 = std::net::TcpListener::bind(("::1", 0)).is_ok();
        // Both addresses of localhost: the server binds none and stops.
        let (both, _both) = hold(if ipv6 {
            &["127.0.0.1", "::1"]
        } else {
            &["127.0.0.1"]
        });
        // `::1` alone: the server binds 127.0.0.1 and runs.
        let (one, _one) = hold(if ipv6 { &["::1"] } else { &["127.0.0.1"] });
        let dir = temp("embedded-port");
        let _ = std::fs::remove_dir_all(&dir);
        let mut config = EmbeddedConfig::new(&dir, "brocanth_test");

        config.port = both;
        let error = EmbeddedPostgres::start_with(&config, || panic!("a fixed port is not picked"))
            .expect_err("a fixed port another process holds fails");
        assert!(error.to_string().contains("help: "), "{error}");

        config.port = 0;
        let mut ports = vec![both, one].into_iter();
        let server = EmbeddedPostgres::start_with(&config, move || match ports.next() {
            Some(port) => Ok(port),
            None => free_port(),
        })
        .expect("the start picks a third port");
        assert!(![both, one].contains(&server.port()), "{}", server.port());
        assert!(server.url().contains(&format!(":{}/", server.port())));
        let log = std::fs::read_to_string(dir.join("data/start.log")).expect("the log");
        assert!(log.contains(&format!("port {both}")), "{log}");
        if ipv6 {
            assert!(log.contains(&format!("port {one}")), "{log}");
        }
        server.stop().expect("the server stops");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_role_name_is_checked_before_it_reaches_sql() {
        assert!(check_role_name("my_blog").is_ok());
        for bad in ["", "My", "a-b", "1x", "x'; DROP", &"a".repeat(64)] {
            assert!(check_role_name(bad).is_err(), "{bad}");
        }
        assert_eq!(quote_ident("a\"b"), "\"a\"\"b\"");
    }
}
