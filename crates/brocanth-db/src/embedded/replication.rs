//! Streaming replication (`docs/embedded-postgres-operations.md` §4.2,
//! E20, E21).
//!
//! The primary's side: with [`EmbeddedConfig::streaming`] the start adds
//! one address to `listen_addresses` on the same port, turns TLS on with
//! the operator's certificate and key, writes its `hostssl replication`
//! lines into `pg_hba.conf` and refuses any other non-local line, caps
//! every replication slot, and gives [`REPLICATION_ROLE`] (`LOGIN
//! REPLICATION` and nothing else) the password the operator keeps.
//!
//! The standby's side: [`StreamingStandby`] names the primary, the CA that
//! signed its certificate and the slot. [`StreamingStandby::conninfo`] is
//! `primary_conninfo`; the password goes in a passfile under the standby's
//! directory ([`write_passfile`]), never on a command line.
//! [`clone_from_primary`] takes a base backup over TLS and creates the
//! slot; [`ensure_slot`] creates a missing slot, and drops and creates
//! again a slot the primary invalidated.
//!
//! [`replication_slots`] reads the primary's slots for the backoffice and
//! the metrics.

use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use super::standby::STANDBY_SIGNAL;

use super::{
    binary, password_statement, quote_ident, write_private, EmbeddedConfig, EmbeddedError, Mode,
    SuperuserClient,
};

/// The role a standby connects as: `LOGIN REPLICATION`, and nothing else.
pub const REPLICATION_ROLE: &str = "brocanth_replicator";

/// The passfile a standby writes under its directory at each start, mode
/// `0600`, and removes at its stop. libpq reads it: a password on a command
/// line shows in `ps`.
pub const PASSFILE: &str = "replication.pgpass";

/// The prefix of every slot brocanth makes: `brocanth_<standby name>`.
pub const SLOT_PREFIX: &str = "brocanth_";

/// The first line of the block the start writes into `pg_hba.conf`.
const HBA_BEGIN: &str =
    "# brocanth: streaming replication, written at each start; an edit between these lines is lost";
/// The last line of that block.
const HBA_END: &str = "# brocanth: end of streaming replication";

/// Settings streaming sets: a `server_settings` entry may not name them
/// while it is on.
const STREAMING_SETTINGS: &[&str] = &[
    "ssl",
    "ssl_cert_file",
    "ssl_key_file",
    "ssl_ca_file",
    "max_slot_wal_keep_size",
    "idle_replication_slot_timeout",
];

/// The primary's side of streaming replication. The start opens
/// [`Self::listen`] for the `replication` database only, over TLS, for
/// [`REPLICATION_ROLE`] only, from [`Self::allow`] only.
#[derive(Clone, PartialEq, Eq)]
pub struct StreamingPrimary {
    /// One IP address, added to `listen_addresses` on the server's port.
    /// `0.0.0.0` or `::` in a container whose address is not known before
    /// it starts: the `pg_hba.conf` lines are the limit then.
    pub listen: String,
    /// The networks a standby connects from, each `address/prefix` or one
    /// address: one `hostssl replication` line each.
    pub allow: Vec<String>,
    /// The server's certificate (PEM), with the names a standby checks
    /// with `sslmode=verify-full`.
    pub tls_cert_file: PathBuf,
    /// Its private key (PEM), mode `0600` (or `0640` owned by root):
    /// Postgres refuses a key others can read.
    pub tls_key_file: PathBuf,
    /// [`REPLICATION_ROLE`]'s password, from a secret. Each start sets it.
    pub password: String,
    /// `max_slot_wal_keep_size`: the most WAL a slot keeps for a standby
    /// that does not read it. Past it, Postgres invalidates the slot and the
    /// standby reads from the store (E21). `2GB` by default.
    pub max_slot_wal_keep_size: String,
    /// `idle_replication_slot_timeout`: a slot unused this long is
    /// invalidated. `1d` by default.
    pub idle_replication_slot_timeout: String,
}

impl StreamingPrimary {
    /// Streaming on `listen` for the networks of `allow`, with TLS from
    /// the two files, and the default caps (E21).
    pub fn new(
        listen: impl Into<String>,
        allow: Vec<String>,
        tls_cert_file: impl Into<PathBuf>,
        tls_key_file: impl Into<PathBuf>,
        password: impl Into<String>,
    ) -> Self {
        Self {
            listen: listen.into(),
            allow,
            tls_cert_file: tls_cert_file.into(),
            tls_key_file: tls_key_file.into(),
            password: password.into(),
            max_slot_wal_keep_size: "2GB".to_string(),
            idle_replication_slot_timeout: "1d".to_string(),
        }
    }
}

impl std::fmt::Debug for StreamingPrimary {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StreamingPrimary")
            .field("listen", &self.listen)
            .field("allow", &self.allow)
            .field("tls_cert_file", &self.tls_cert_file)
            .field("tls_key_file", &self.tls_key_file)
            .field("password", &"<redacted>")
            .field("max_slot_wal_keep_size", &self.max_slot_wal_keep_size)
            .field(
                "idle_replication_slot_timeout",
                &self.idle_replication_slot_timeout,
            )
            .finish()
    }
}

fn config_error(message: impl Into<String>, help: impl Into<String>) -> EmbeddedError {
    EmbeddedError::Config {
        message: message.into(),
        help: help.into(),
    }
}

/// Refuses a [`StreamingPrimary`] that cannot work, before anything
/// starts.
pub(crate) fn check(config: &EmbeddedConfig) -> Result<(), EmbeddedError> {
    if let Some(standby) = &config.streaming_standby {
        if config.mode != Mode::Production {
            return Err(config_error(
                "the standby streams, and the server runs in development mode",
                "streaming runs in production mode only (`db-embedded-prod`); set `source = \
                 \"store\"` under [db_embedded_replica] in development",
            ));
        }
        standby.check()?;
    }
    let Some(streaming) = &config.streaming else {
        return Ok(());
    };
    if config.mode != Mode::Production {
        return Err(config_error(
            "streaming replication is on, and the server runs in development mode",
            "streaming runs in production mode only (`db-embedded-prod`); unset `listen` under \
             [db_embedded_replica] in development",
        ));
    }
    if config.port == 0 {
        return Err(config_error(
            "streaming replication is on, and `port` is 0",
            "set a fixed `port` under [db_embedded]: a standby names it in `primary`, and a \
             picked port changes at each start",
        ));
    }
    listen_address(&streaming.listen)?;
    if streaming.allow.is_empty() {
        return Err(config_error(
            "streaming replication is on, and `allow` is empty",
            "set `allow` under [db_embedded_replica] to the networks of the standbys, such as \
             [\"10.0.0.0/24\"]",
        ));
    }
    for entry in &streaming.allow {
        cidr(entry)?;
    }
    for (key, file) in [
        ("tls_cert_file", &streaming.tls_cert_file),
        ("tls_key_file", &streaming.tls_key_file),
    ] {
        tls_file(key, file)?;
    }
    key_mode(&streaming.tls_key_file)?;
    if streaming.password.is_empty() || streaming.password.contains(['\n', '\r', '\0']) {
        return Err(config_error(
            "`replication_password` is empty, or has a line break or a NUL",
            "give `replication_password_file` or `replication_password_env` under \
             [db_embedded_replica]: one line, the same on the primary and every standby",
        ));
    }
    size_setting("max_slot_wal_keep_size", &streaming.max_slot_wal_keep_size)?;
    time_setting(
        "idle_replication_slot_timeout",
        &streaming.idle_replication_slot_timeout,
    )?;
    for entry in &config.server.other {
        let name = entry
            .split_once('=')
            .map_or(entry.as_str(), |(n, _)| n)
            .trim();
        if STREAMING_SETTINGS.contains(&name) {
            return Err(config_error(
                format!(
                    "the server setting `{name}` is one streaming replication sets, and it is on"
                ),
                "remove it from `server_settings`: set the TLS files and the slot caps under \
                 [db_embedded_replica]",
            ));
        }
    }
    Ok(())
}

/// `listen` as one IP address. A name is refused: it can resolve to more
/// than one, and the hba lines name networks.
fn listen_address(listen: &str) -> Result<IpAddr, EmbeddedError> {
    listen.trim().parse().map_err(|_| {
        config_error(
            format!("`listen` is `{listen}`, which is not one IP address"),
            "set `listen` under [db_embedded_replica] to the address of this host on the \
             network of the standbys, such as \"10.0.0.5\" (\"0.0.0.0\" in a container)",
        )
    })
}

/// `entry` as `address/prefix`; one address is a network of one.
fn cidr(entry: &str) -> Result<String, EmbeddedError> {
    let refused = || {
        config_error(
            format!("`allow` holds `{entry}`, which is not an address or a network"),
            "write each entry of `allow` under [db_embedded_replica] as an address \
             (\"10.0.0.6\") or a network (\"10.0.0.0/24\", \"fd00::/64\")",
        )
    };
    let entry = entry.trim();
    let (address, prefix) = match entry.split_once('/') {
        Some((address, prefix)) => (address, Some(prefix)),
        None => (entry, None),
    };
    let address: IpAddr = address.parse().map_err(|_| refused())?;
    let most = if address.is_ipv4() { 32 } else { 128 };
    let prefix = match prefix {
        Some(prefix) => prefix.parse::<u8>().map_err(|_| refused())?,
        None => most,
    };
    if prefix > most {
        return Err(refused());
    }
    Ok(format!("{address}/{prefix}"))
}

/// A TLS file: an absolute path the shell `pg_ctl` runs takes as one word,
/// to a file that exists.
fn tls_file(key: &str, file: &Path) -> Result<(), EmbeddedError> {
    let text = file.to_string_lossy();
    if file.as_os_str().is_empty() {
        return Err(config_error(
            format!("streaming replication is on, and `{key}` is empty"),
            format!(
                "set `{key}` under [db_embedded_replica]: streaming runs over TLS only \
                 (`deploy/replica-plain`)"
            ),
        ));
    }
    if !file.is_absolute() || text.contains(|c: char| c.is_whitespace() || "'\"\\$`".contains(c)) {
        return Err(config_error(
            format!("`{key}` is {text}: not an absolute path, or it has a space or a quote"),
            format!("set `{key}` under [db_embedded_replica] to an absolute path without them"),
        ));
    }
    if !file.is_file() {
        return Err(config_error(
            format!("`{key}` names {text}, and no file is there"),
            format!("put the PEM file there, or set `{key}` under [db_embedded_replica] to it"),
        ));
    }
    Ok(())
}

/// Postgres refuses a key that the group can write or others can read,
/// and one the group can read unless root owns it. Refused here, with a
/// `help:` line, and not in the server's log.
fn key_mode(file: &Path) -> Result<(), EmbeddedError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = std::fs::metadata(file).map_err(|source| EmbeddedError::Io {
            path: file.display().to_string(),
            source,
            help: "make the key readable by the user the application runs as",
        })?;
        let mode = meta.mode() & 0o777;
        let fine = mode & 0o037 == 0 && (mode & 0o040 == 0 || meta.uid() == 0);
        if !fine {
            return Err(config_error(
                format!(
                    "the TLS key {} has mode {mode:o}, and Postgres refuses a key others can read",
                    file.display()
                ),
                format!(
                    "`chmod 600 {}` as its owner (or 640 with root as the owner)",
                    file.display()
                ),
            ));
        }
    }
    #[cfg(not(unix))]
    let _ = file;
    Ok(())
}

/// A size such as `2GB`, or `-1` (no cap).
fn size_setting(name: &str, value: &str) -> Result<(), EmbeddedError> {
    let digits = value.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let unit = &value[digits.len()..];
    let fine = value == "-1"
        || (!digits.is_empty()
            && digits.chars().all(|c| c.is_ascii_digit())
            && ["", "kB", "MB", "GB", "TB"].contains(&unit));
    if fine {
        return Ok(());
    }
    Err(config_error(
        format!("`{name}` is `{value}`"),
        format!(
            "set `{name}` under [db_embedded_replica] to a size such as \"2GB\" (units kB, MB, \
             GB, TB), or \"-1\" for no cap"
        ),
    ))
}

/// A duration such as `1d`, or `0` (no timeout).
fn time_setting(name: &str, value: &str) -> Result<(), EmbeddedError> {
    let digits = value.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let unit = &value[digits.len()..];
    let fine = !digits.is_empty()
        && digits.chars().all(|c| c.is_ascii_digit())
        && ["", "s", "min", "h", "d"].contains(&unit);
    if fine {
        return Ok(());
    }
    Err(config_error(
        format!("`{name}` is `{value}`"),
        format!(
            "set `{name}` under [db_embedded_replica] to a duration such as \"1d\" (units s, \
             min, h, d), or \"0\" for no timeout"
        ),
    ))
}

/// `listen_addresses`: `localhost`, or nothing with a socket only, and the
/// streaming address.
pub(crate) fn listen_addresses(config: &EmbeddedConfig, socket: bool) -> String {
    let local = if socket { None } else { Some("localhost") };
    let extra = config.streaming.as_ref().map(|s| s.listen.trim());
    local.into_iter().chain(extra).collect::<Vec<_>>().join(",")
}

/// The settings a streaming standby starts with, beside the store's
/// `restore_command`: `primary_conninfo` (TLS, the CA, the passfile under
/// `dir`) and `primary_slot_name`. Postgres streams from the primary, and
/// reads the store when the primary does not answer or the slot is gone
/// (§4.2).
///
/// # Errors
///
/// See [`StreamingStandby::conninfo`].
pub(crate) fn standby_options(
    dir: &Path,
    standby: &StreamingStandby,
) -> Result<Vec<(String, String)>, EmbeddedError> {
    Ok(vec![
        ("primary_conninfo".to_string(), standby.conninfo(dir)?),
        ("primary_slot_name".to_string(), slot_name(&standby.name)?),
    ])
}

/// The settings streaming sets on the command line: TLS and the two caps.
/// `listen_addresses` is [`listen_addresses`].
pub(crate) fn options(streaming: &StreamingPrimary) -> Vec<(String, String)> {
    let path = |p: &Path| p.to_string_lossy().into_owned();
    vec![
        ("ssl".to_string(), "on".to_string()),
        ("ssl_cert_file".to_string(), path(&streaming.tls_cert_file)),
        ("ssl_key_file".to_string(), path(&streaming.tls_key_file)),
        (
            "max_slot_wal_keep_size".to_string(),
            streaming.max_slot_wal_keep_size.clone(),
        ),
        (
            "idle_replication_slot_timeout".to_string(),
            streaming.idle_replication_slot_timeout.clone(),
        ),
    ]
}

/// Writes the streaming block of `<data>/pg_hba.conf` for `streaming`, or
/// removes it without streaming. Before the server starts: Postgres reads
/// the file at its start.
pub(crate) fn sync_hba(
    data: &Path,
    streaming: Option<&StreamingPrimary>,
) -> Result<(), EmbeddedError> {
    let file = data.join("pg_hba.conf");
    let io = |source| EmbeddedError::Io {
        path: file.display().to_string(),
        source,
        help: "set `dir` under [db_embedded] to a directory this process can write",
    };
    let current = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        // No cluster yet: `initdb` writes it before the start.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(io(e)),
    };
    let next = hba_text(&current, streaming, &file)?;
    if next != current {
        std::fs::write(&file, next).map_err(io)?;
    }
    Ok(())
}

/// `hba` without the streaming block, then with the block for `streaming`.
/// With streaming, a rule that is not local is refused: no line but the
/// block opens the cluster to the network.
fn hba_text(
    hba: &str,
    streaming: Option<&StreamingPrimary>,
    file: &Path,
) -> Result<String, EmbeddedError> {
    let mut out = String::with_capacity(hba.len() + 256);
    let mut inside = false;
    for (number, line) in hba.lines().enumerate() {
        if line.trim() == HBA_BEGIN {
            inside = true;
            continue;
        }
        if inside {
            inside = line.trim() != HBA_END;
            continue;
        }
        if streaming.is_some() && !local_rule(line) {
            return Err(config_error(
                format!(
                    "{} line {} opens the cluster to the network: `{}`",
                    file.display(),
                    number + 1,
                    line.trim()
                ),
                "delete the line: with streaming on, the start writes the only network lines, \
                 `hostssl replication` from `allow` under [db_embedded_replica]",
            ));
        }
        out.push_str(line);
        out.push('\n');
    }
    if let Some(streaming) = streaming {
        out.push_str(HBA_BEGIN);
        out.push('\n');
        for entry in &streaming.allow {
            let network = cidr(entry)?;
            out.push_str(&format!(
                "hostssl replication     {REPLICATION_ROLE}     {network:<23} scram-sha-256\n"
            ));
        }
        out.push_str(HBA_END);
        out.push('\n');
    }
    Ok(out)
}

/// A comment, a blank line, a `local` rule, or a `host*` rule for the
/// loopback addresses only.
fn local_rule(line: &str) -> bool {
    let line = line.split('#').next().unwrap_or("").trim();
    let mut words = line.split_whitespace();
    let Some(kind) = words.next() else {
        return true;
    };
    if kind == "local" {
        return true;
    }
    if !kind.starts_with("host") {
        // `include`, `include_dir`, `include_if_exists`: a file the start
        // does not read.
        return false;
    }
    let (_database, _user) = (words.next(), words.next());
    let Some(address) = words.next() else {
        return false;
    };
    if address == "localhost" {
        return true;
    }
    let host = address.split_once('/').map_or(address, |(host, _)| host);
    let loopback = host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback());
    // `127.0.0.1/32`, `::1/128`, or an address and a mask in two words.
    let narrow = match address.split_once('/') {
        Some((_, prefix)) => prefix
            .parse::<u8>()
            .is_ok_and(|p| p >= if host.contains(':') { 128 } else { 8 }),
        None => words
            .next()
            .is_some_and(|mask| mask.starts_with("255.") || mask.starts_with("ffff:")),
    };
    loopback && narrow
}

/// The statements that make [`REPLICATION_ROLE`] for `streaming`, or take
/// its `LOGIN` away without streaming. Run on a primary only: a standby
/// takes the role and its password from the primary's WAL.
pub(crate) fn role_statements(streaming: Option<&StreamingPrimary>) -> Vec<String> {
    let role = REPLICATION_ROLE;
    let quoted = quote_ident(role);
    match streaming {
        Some(streaming) => vec![
            format!(
                "DO $$ BEGIN IF NOT EXISTS (SELECT FROM pg_roles WHERE rolname = '{role}') \
                 THEN CREATE ROLE {quoted} LOGIN REPLICATION; END IF; END $$"
            ),
            format!(
                "ALTER ROLE {quoted} WITH LOGIN REPLICATION NOSUPERUSER NOCREATEDB NOCREATEROLE \
                 NOBYPASSRLS NOINHERIT"
            ),
            password_statement(role, &streaming.password),
        ],
        None => vec![format!(
            "DO $$ BEGIN IF EXISTS (SELECT FROM pg_roles WHERE rolname = '{role}' AND \
             rolcanlogin) THEN ALTER ROLE {quoted} NOLOGIN; END IF; END $$"
        )],
    }
}

/// `brocanth_<name>`: the slot of the standby `name`, which holds lower-case
/// letters, digits and `_`.
///
/// # Errors
///
/// [`EmbeddedError::Config`] for a name Postgres does not take as a slot's.
pub fn slot_name(name: &str) -> Result<String, EmbeddedError> {
    let fine = !name.is_empty()
        && name.len() + SLOT_PREFIX.len() <= 63
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    if fine {
        return Ok(format!("{SLOT_PREFIX}{name}"));
    }
    Err(config_error(
        format!("the standby name `{name}` cannot name a replication slot"),
        "set `name` under [db_embedded_replica] to lower-case letters, digits and `_`, at most \
         54 characters, one per standby",
    ))
}

/// The standby's side of streaming: where the primary is, how to trust its
/// certificate, and the slot.
#[derive(Clone, PartialEq, Eq)]
pub struct StreamingStandby {
    /// The primary's replication address: `host:port`, `[v6]:port`. The
    /// host is the name `sslmode=verify-full` checks the certificate
    /// against.
    pub primary: String,
    /// The standby's name; its slot is `brocanth_<name>` ([`slot_name`]).
    pub name: String,
    /// The CA (PEM) that signed the primary's certificate.
    pub tls_ca_file: PathBuf,
    /// [`REPLICATION_ROLE`]'s password, the primary's
    /// `replication_password`.
    pub password: String,
}

impl std::fmt::Debug for StreamingStandby {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StreamingStandby")
            .field("primary", &self.primary)
            .field("name", &self.name)
            .field("tls_ca_file", &self.tls_ca_file)
            .field("password", &"<redacted>")
            .finish()
    }
}

impl StreamingStandby {
    /// The primary's host and port, from [`Self::primary`].
    ///
    /// # Errors
    ///
    /// [`EmbeddedError::Config`] when `primary` is not `host:port`.
    pub fn host_port(&self) -> Result<(String, u16), EmbeddedError> {
        let refused = || {
            config_error(
                format!("`primary` is `{}`, which is not host:port", self.primary),
                "set `primary` under [db_embedded_replica] to the primary's replication \
                 address and its `port`, such as \"db1.internal:5432\" or \"[fd00::5]:5432\"",
            )
        };
        let text = self.primary.trim();
        let (host, port) = text.rsplit_once(':').ok_or_else(refused)?;
        let host = host
            .strip_prefix('[')
            .and_then(|h| h.strip_suffix(']'))
            .unwrap_or(host);
        let port: u16 = port.parse().map_err(|_| refused())?;
        let fine = !host.is_empty()
            && port != 0
            && host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || ".-_:".contains(c));
        if !fine {
            return Err(refused());
        }
        Ok((host.to_string(), port))
    }

    /// Refuses a standby setting that cannot work, before anything starts.
    ///
    /// # Errors
    ///
    /// [`EmbeddedError::Config`], with a `help:` line.
    pub fn check(&self) -> Result<(), EmbeddedError> {
        self.host_port()?;
        slot_name(&self.name)?;
        tls_file("tls_ca_file", &self.tls_ca_file)?;
        if self.password.is_empty() || self.password.contains(['\n', '\r', '\0']) {
            return Err(config_error(
                "`replication_password` is empty, or has a line break or a NUL",
                "give `replication_password_file` or `replication_password_env` under \
                 [db_embedded_replica]: the primary's, on one line",
            ));
        }
        Ok(())
    }

    /// `primary_conninfo`, and the connection string of every client
    /// binary that reaches the primary: TLS with the certificate checked
    /// against [`Self::tls_ca_file`] and the host name, the password from
    /// the passfile under `dir`. No value holds a space or a quote, so the
    /// string needs no quoting ([`tls_file`] refuses a path with one).
    ///
    /// # Errors
    ///
    /// See [`Self::check`].
    pub fn conninfo(&self, dir: &Path) -> Result<String, EmbeddedError> {
        self.check()?;
        let (host, port) = self.host_port()?;
        let passfile = dir.join(PASSFILE);
        let passfile = passfile.to_string_lossy();
        if passfile.contains(|c: char| c.is_whitespace() || "'\"\\$`".contains(c)) {
            return Err(config_error(
                format!("the passfile path {passfile} has a space or a quote"),
                "set `dir` under [db_embedded] to a path without them",
            ));
        }
        Ok(format!(
            "host={host} port={port} user={REPLICATION_ROLE} passfile={passfile} \
             sslmode=verify-full sslrootcert={} application_name={}",
            self.tls_ca_file.display(),
            slot_name(&self.name)?
        ))
    }
}

/// Writes `<dir>/replication.pgpass` (mode `0600`) with the one line libpq
/// reads for a replication connection as [`REPLICATION_ROLE`], and returns
/// its path. Each start writes it; [`remove_passfile`] removes it at the
/// stop.
///
/// # Errors
///
/// [`EmbeddedError::Io`] when the file cannot be written.
pub fn write_passfile(dir: &Path, password: &str) -> Result<PathBuf, EmbeddedError> {
    let file = dir.join(PASSFILE);
    write_private(&file, &passfile_line(password)).map_err(|source| EmbeddedError::Io {
        path: file.display().to_string(),
        source,
        help: "set `dir` under [db_embedded] to a directory this process can write",
    })?;
    Ok(file)
}

/// Removes the passfile. A missing one is no error.
pub fn remove_passfile(dir: &Path) {
    let _ = std::fs::remove_file(dir.join(PASSFILE));
}

/// `*:*:replication:<role>:<password>`, with `\` and `:` escaped. Any host
/// and port: the file holds this one line, for this one role.
fn passfile_line(password: &str) -> String {
    let escaped = password.replace('\\', "\\\\").replace(':', "\\:");
    format!("*:*:replication:{REPLICATION_ROLE}:{escaped}\n")
}

/// A client binary of the standby's installed server (`pg_basebackup`,
/// `psql`), with the primary's connection string on `-d`, and no password
/// anywhere but the passfile.
fn to_primary(dir: &Path, name: &str, conninfo: &str) -> Command {
    let mut command = Command::new(binary(dir, name));
    command
        .env_remove("PGPASSWORD")
        .env_remove("PGPASSFILE")
        .args(["--no-password", "-d", conninfo]);
    command
}

/// Takes a base backup of the primary over TLS into `target` (a new
/// directory), with WAL streamed beside it, and creates the standby's slot
/// on the primary. The passfile must be written ([`write_passfile`]).
///
/// # Errors
///
/// [`EmbeddedError::Server`] with `pg_basebackup`'s message: the primary
/// does not answer, refuses the role or the certificate, or the slot
/// exists (a second standby with the same `name`).
pub fn clone_from_primary(
    dir: &Path,
    target: &Path,
    standby: &StreamingStandby,
) -> Result<(), EmbeddedError> {
    let conninfo = standby.conninfo(dir)?;
    let slot = slot_name(&standby.name)?;
    let mut command = to_primary(dir, "pg_basebackup", &conninfo);
    command
        .arg("--pgdata")
        .arg(target)
        .args(["--wal-method=stream", "--checkpoint=fast", "--create-slot"])
        .args(["--slot", &slot]);
    let out = command.output().map_err(|e| EmbeddedError::Server {
        action: "clone from the primary",
        message: format!("pg_basebackup: {e}"),
        help: "start the application once on this `dir`, so the binaries are installed".to_string(),
    })?;
    if out.status.success() {
        return Ok(());
    }
    let message = String::from_utf8_lossy(&out.stderr).trim().to_string();
    let help = if message.contains("already exists") {
        format!(
            "another standby uses the slot {slot}: give each standby its own `name` under \
             [db_embedded_replica], or drop the slot on the primary with \
             `SELECT pg_drop_replication_slot('{slot}')`"
        )
    } else {
        format!(
            "check `primary` and `tls_ca_file` under [db_embedded_replica], that the primary \
             lists this host in `allow`, and that both have the same `replication_password`; \
             the standby clones from the store when the primary does not answer ({})",
            standby.primary
        )
    };
    Err(EmbeddedError::Server {
        action: "clone from the primary",
        message,
        help,
    })
}

/// What [`ensure_slot`] found and did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotRepair {
    /// The slot exists and keeps WAL: nothing done.
    Kept,
    /// The slot was missing (a standby cloned from the store): created.
    Created,
    /// The primary had invalidated the slot (a cap of E21): dropped and
    /// created again. The standby reads the gap from the store.
    Recreated,
}

/// Makes sure the standby's slot exists on the primary and keeps WAL:
/// creates a missing one, and drops and creates again one the primary
/// invalidated (its restart LSN is gone). Over the replication protocol,
/// as [`REPLICATION_ROLE`]: `READ_REPLICATION_SLOT`, then
/// `DROP_REPLICATION_SLOT` and `CREATE_REPLICATION_SLOT … RESERVE_WAL`.
///
/// A slot made again keeps WAL from now: the standby replays what lies
/// before from the store (`restore_command`), then streams again (§4.2).
///
/// # Errors
///
/// [`EmbeddedError::Server`] when the primary does not answer or refuses.
pub fn ensure_slot(dir: &Path, standby: &StreamingStandby) -> Result<SlotRepair, EmbeddedError> {
    // `dbname=replication`: the database the passfile line names; libpq
    // would take the user's name.
    let conninfo = format!(
        "{} dbname=replication replication=true",
        standby.conninfo(dir)?
    );
    let slot = slot_name(&standby.name)?;
    let read = replication_command(dir, &conninfo, &format!("READ_REPLICATION_SLOT {slot}"))?;
    let repair = match slot_state(&read) {
        SlotState::Reserved => return Ok(SlotRepair::Kept),
        SlotState::Missing => SlotRepair::Created,
        SlotState::Invalid => {
            replication_command(dir, &conninfo, &format!("DROP_REPLICATION_SLOT {slot}"))?;
            SlotRepair::Recreated
        }
    };
    replication_command(
        dir,
        &conninfo,
        &format!("CREATE_REPLICATION_SLOT {slot} PHYSICAL (RESERVE_WAL)"),
    )?;
    Ok(repair)
}

/// A slot as `READ_REPLICATION_SLOT` answers: `slot_type|restart_lsn|tli`.
#[derive(Debug, PartialEq, Eq)]
enum SlotState {
    Missing,
    Invalid,
    Reserved,
}

fn slot_state(answer: &str) -> SlotState {
    let line = answer.lines().next().unwrap_or("");
    let mut fields = line.split('|');
    match (fields.next(), fields.next()) {
        (Some("physical"), Some(lsn)) if !lsn.is_empty() => SlotState::Reserved,
        (Some("physical"), _) => SlotState::Invalid,
        _ => SlotState::Missing,
    }
}

/// One replication command through `psql` on a replication connection;
/// its rows, unaligned.
fn replication_command(dir: &Path, conninfo: &str, sql: &str) -> Result<String, EmbeddedError> {
    let mut command = to_primary(dir, "psql", conninfo);
    command.args(["-X", "-A", "-t", "-v", "ON_ERROR_STOP=1", "-c", sql]);
    let out = command.output().map_err(|e| EmbeddedError::Server {
        action: "check the replication slot",
        message: format!("psql: {e}"),
        help: "start the application once on this `dir`, so the binaries are installed".to_string(),
    })?;
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
    }
    Err(EmbeddedError::Server {
        action: "check the replication slot",
        message: String::from_utf8_lossy(&out.stderr).trim().to_string(),
        help: "the standby reads from the store meanwhile; check that the primary answers on \
               `primary` under [db_embedded_replica]"
            .to_string(),
    })
}

/// Whether the primary answers on its replication address: a TCP
/// connection to `primary` opens within `timeout`. `db-promote` refuses a
/// promotion while it does (§4.3), unless `--force` is typed.
pub fn primary_answers(standby: &StreamingStandby, timeout: Duration) -> bool {
    use std::net::{TcpStream, ToSocketAddrs};
    let Ok((host, port)) = standby.host_port() else {
        return false;
    };
    let Ok(addresses) = (host.as_str(), port).to_socket_addrs() else {
        return false;
    };
    addresses
        .into_iter()
        .any(|address| TcpStream::connect_timeout(&address, timeout).is_ok())
}

/// Where the lines of a [`SlotKeeper`] go.
pub type KeeperLog = Arc<dyn Fn(&str) + Send + Sync>;

/// A thread of a streaming standby's serving process that keeps its slot
/// on the primary: every `every`, [`ensure_slot`] creates a missing slot (a
/// standby cloned from the store) and makes an invalidated one again (E95).
/// It stops at [`SlotKeeper::stop`], or once the standby is promoted
/// (`standby.signal` is gone).
pub struct SlotKeeper {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for SlotKeeper {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SlotKeeper").finish_non_exhaustive()
    }
}

impl SlotKeeper {
    /// Keeps the slot of `standby` for the cluster under `dir`. A slot made
    /// is an info line; a failure is an error line with its `help:` line,
    /// once until the next success: the standby reads the store meanwhile.
    pub fn start(dir: &Path, standby: StreamingStandby, every: Duration, log: KeeperLog) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let (flag, dir) = (Arc::clone(&stop), dir.to_path_buf());
        let thread = std::thread::spawn(move || {
            let mut failing = false;
            while !flag.load(Ordering::Acquire) {
                if !dir.join("data").join(STANDBY_SIGNAL).exists() {
                    // Promoted: the slot of a primary is no one's.
                    return;
                }
                match ensure_slot(&dir, &standby) {
                    Ok(SlotRepair::Kept) => failing = false,
                    Ok(SlotRepair::Created) => {
                        failing = false;
                        log(&format!(
                            "db_embedded_replica: created the slot {} on the primary: the \
                             standby streams once it reaches the primary's WAL",
                            slot_name(&standby.name).unwrap_or_default()
                        ));
                    }
                    Ok(SlotRepair::Recreated) => {
                        failing = false;
                        log(&format!(
                            "db_embedded_replica: the primary had invalidated the slot {} (a \
                             cap of max_slot_wal_keep_size or idle_replication_slot_timeout): \
                             made again; the standby reads the gap from the store, then streams",
                            slot_name(&standby.name).unwrap_or_default()
                        ));
                    }
                    Err(e) if !failing => {
                        failing = true;
                        log(&format!("db_embedded_replica: {e}"));
                    }
                    Err(_) => {}
                }
                // In short steps, so a stop is prompt.
                let mut waited = Duration::ZERO;
                while waited < every && !flag.load(Ordering::Acquire) {
                    std::thread::sleep(Duration::from_millis(100));
                    waited += Duration::from_millis(100);
                }
            }
        });
        Self {
            stop,
            thread: Some(thread),
        }
    }

    /// Stops the thread and waits for it: at most one `psql` call.
    pub fn stop(mut self) {
        self.halt();
    }

    fn halt(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for SlotKeeper {
    fn drop(&mut self) {
        self.halt();
    }
}

/// One replication slot of the primary, as the backoffice and the metrics
/// show it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplicaSlot {
    /// `brocanth_<standby name>`.
    pub name: String,
    /// A standby streams from it now.
    pub active: bool,
    /// `pg_replication_slots.wal_status`: `reserved`, `extended`,
    /// `unreserved` (past `max_slot_wal_keep_size`, invalidated at the next
    /// checkpoint) or `lost`. Empty when Postgres gives none.
    pub wal_status: String,
    /// Why Postgres invalidated it (`wal_removed`, `idle_timeout`), or
    /// empty.
    pub invalidation_reason: String,
    /// The WAL the slot keeps on the primary's disk, in bytes: from its
    /// restart LSN to the current one. `None` once invalidated.
    pub retained_bytes: Option<u64>,
    /// The standby's address, while it streams.
    pub client: Option<String>,
    /// The standby's replay position behind the primary's, in bytes, while
    /// it streams.
    pub replay_lag_bytes: Option<u64>,
    /// The time the standby's replay is behind, in milliseconds, while it
    /// streams and Postgres has measured it.
    pub replay_lag_ms: Option<u64>,
}

impl ReplicaSlot {
    /// The lag `brocanth_db_replica_lag_bytes` shows: the replay lag while
    /// the standby streams, else the WAL the slot keeps (what the standby
    /// has not received). `None` for an invalidated slot: the standby reads
    /// from the store, and the slot measures nothing.
    pub fn lag_bytes(&self) -> Option<u64> {
        self.replay_lag_bytes.or(self.retained_bytes)
    }
}

/// The query of [`replication_slots`]: one line per `brocanth_` physical
/// slot, fields split by `|`; nothing on a server in recovery (a standby
/// has no current LSN).
const SLOTS_QUERY: &str = "SELECT s.slot_name, s.active, coalesce(s.wal_status, ''), \
     coalesce(s.invalidation_reason, ''), \
     coalesce(pg_wal_lsn_diff(pg_current_wal_lsn(), s.restart_lsn)::bigint::text, ''), \
     coalesce(host(r.client_addr), ''), \
     coalesce(pg_wal_lsn_diff(pg_current_wal_lsn(), r.replay_lsn)::bigint::text, ''), \
     coalesce((extract(epoch FROM r.replay_lag) * 1000)::bigint::text, '') \
     FROM pg_replication_slots s LEFT JOIN pg_stat_replication r ON r.pid = s.active_pid \
     WHERE NOT pg_is_in_recovery() AND s.slot_type = 'physical' \
     AND starts_with(s.slot_name, 'brocanth_') ORDER BY s.slot_name";

/// The primary's replication slots that brocanth made (`brocanth_*`), with
/// each standby's lag. Empty on a standby.
///
/// # Errors
///
/// [`EmbeddedError::Server`] when `psql` fails.
pub fn replication_slots(client: &SuperuserClient) -> Result<Vec<ReplicaSlot>, EmbeddedError> {
    let mut command = client.command("psql");
    command.args([
        "-X",
        "-A",
        "-t",
        "-v",
        "ON_ERROR_STOP=1",
        "-d",
        postgresql_embedded::BOOTSTRAP_DATABASE,
        "-c",
        SLOTS_QUERY,
    ]);
    let out = command.output().map_err(|e| EmbeddedError::Server {
        action: "read the replication slots",
        message: format!("psql: {e}"),
        help: "start the application once on this `dir`, so the binaries are installed".to_string(),
    })?;
    if !out.status.success() {
        return Err(EmbeddedError::Server {
            action: "read the replication slots",
            message: String::from_utf8_lossy(&out.stderr).trim().to_string(),
            help: "read the server's message above; the query ran as the superuser".to_string(),
        });
    }
    Ok(parse_slots(&String::from_utf8_lossy(&out.stdout)))
}

fn parse_slots(text: &str) -> Vec<ReplicaSlot> {
    let number = |v: &str| v.parse::<i64>().ok().map(|n| u64::try_from(n).unwrap_or(0));
    text.lines()
        .filter_map(|line| {
            let f: Vec<&str> = line.split('|').collect();
            let [name, active, wal_status, reason, retained, client, lag, lag_ms] = f[..] else {
                return None;
            };
            Some(ReplicaSlot {
                name: name.to_string(),
                active: active == "t",
                wal_status: wal_status.to_string(),
                invalidation_reason: reason.to_string(),
                retained_bytes: number(retained),
                client: (!client.is_empty()).then(|| client.to_string()),
                replay_lag_bytes: number(lag),
                replay_lag_ms: number(lag_ms),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn primary() -> StreamingPrimary {
        StreamingPrimary::new(
            "10.0.0.5",
            vec!["10.0.0.0/24".to_string(), "fd00::6".to_string()],
            "/etc/app/tls.crt",
            "/etc/app/tls.key",
            "s3cret",
        )
    }

    const INITDB_HBA: &str =
        "# TYPE  DATABASE        USER            ADDRESS                 METHOD\n\
        \n\
        # \"local\" is for Unix domain socket connections only\n\
        local   all             all                                     scram-sha-256\n\
        host    all             all             127.0.0.1/32            scram-sha-256\n\
        host    all             all             ::1/128                 scram-sha-256\n\
        local   replication     all                                     scram-sha-256\n\
        host    replication     all             127.0.0.1/32            scram-sha-256\n\
        host    replication     all             ::1/128                 scram-sha-256\n";

    #[test]
    fn the_hba_block_is_written_replaced_and_removed() {
        let file = Path::new("/data/pg_hba.conf");
        let on = hba_text(INITDB_HBA, Some(&primary()), file).expect("written");
        assert!(on.starts_with(INITDB_HBA), "the local lines stay first");
        assert!(on.contains(
            "hostssl replication     brocanth_replicator     10.0.0.0/24             scram-sha-256"
        ));
        assert!(
            on.contains("fd00::6/128"),
            "one address is a network of one"
        );
        assert_eq!(on.matches(HBA_BEGIN).count(), 1);
        // The next start replaces the block, and does not add a second.
        let mut narrower = primary();
        narrower.allow = vec!["10.0.0.7".to_string()];
        let again = hba_text(&on, Some(&narrower), file).expect("replaced");
        assert_eq!(again.matches(HBA_BEGIN).count(), 1);
        assert!(again.contains("10.0.0.7/32") && !again.contains("10.0.0.0/24"));
        // Without streaming the block goes, and the file is initdb's again.
        assert_eq!(hba_text(&again, None, file).expect("removed"), INITDB_HBA);
    }

    #[test]
    fn a_network_line_of_someone_else_is_refused_with_streaming_only() {
        let file = Path::new("/data/pg_hba.conf");
        for line in [
            "host all all 0.0.0.0/0 scram-sha-256",
            "hostssl all all 10.0.0.0/8 scram-sha-256",
            "host replication all samehost trust",
            "host all all 127.0.0.0/0 trust",
            "include_dir conf.d",
        ] {
            let hba = format!("{INITDB_HBA}{line}\n");
            let text = hba_text(&hba, Some(&primary()), file)
                .expect_err(line)
                .to_string();
            assert!(
                text.contains("line 10") && text.contains("help: delete the line"),
                "{text}"
            );
            // Without streaming the server listens on localhost only: kept.
            assert_eq!(hba_text(&hba, None, file).expect(line), hba);
        }
        for line in [
            "host all all 127.0.0.1 255.255.255.255 trust",
            "hostnossl all all localhost scram-sha-256",
            "host all all ::1/128 md5 # a comment",
        ] {
            assert!(local_rule(line), "{line}");
        }
    }

    #[test]
    fn a_bad_streaming_setting_is_refused_with_help() {
        assert!(listen_address("10.0.0.5").is_ok());
        assert!(listen_address("::").is_ok());
        assert!(listen_address("db.internal").is_err());
        assert!(listen_address("*").is_err());
        assert_eq!(cidr("10.0.0.6").expect("one"), "10.0.0.6/32");
        assert_eq!(cidr(" fd00::/64 ").expect("v6"), "fd00::/64");
        for bad in ["10.0.0.0/33", "10.0.0.0/x", "all", "::/129"] {
            let text = cidr(bad).expect_err(bad).to_string();
            assert!(text.contains("help:"), "{text}");
        }
        assert!(size_setting("max_slot_wal_keep_size", "2GB").is_ok());
        assert!(size_setting("max_slot_wal_keep_size", "-1").is_ok());
        assert!(size_setting("max_slot_wal_keep_size", "512").is_ok());
        assert!(size_setting("max_slot_wal_keep_size", "2 GB").is_err());
        assert!(size_setting("max_slot_wal_keep_size", "2gb").is_err());
        assert!(time_setting("idle_replication_slot_timeout", "1d").is_ok());
        assert!(time_setting("idle_replication_slot_timeout", "0").is_ok());
        assert!(time_setting("idle_replication_slot_timeout", "90min").is_ok());
        assert!(time_setting("idle_replication_slot_timeout", "1w").is_err());
        let text = tls_file("tls_cert_file", Path::new(""))
            .expect_err("empty")
            .to_string();
        assert!(text.contains("deploy/replica-plain"), "{text}");
        let text = tls_file("tls_key_file", Path::new("relative.key"))
            .expect_err("relative")
            .to_string();
        assert!(text.contains("absolute path"), "{text}");
    }

    #[test]
    fn streaming_needs_production_a_fixed_port_and_its_own_settings() {
        let mut config = EmbeddedConfig::new("/var/lib/app", "app");
        config.streaming = Some(primary());
        let text = check(&config).expect_err("development").to_string();
        assert!(text.contains("production mode only"), "{text}");
        config.mode = Mode::Production;
        let text = check(&config).expect_err("port 0").to_string();
        assert!(text.contains("set a fixed `port`"), "{text}");
        config.port = 5432;
        config.streaming.as_mut().expect("set").allow.clear();
        let text = check(&config).expect_err("no allow").to_string();
        assert!(text.contains("`allow` is empty"), "{text}");
    }

    #[test]
    fn a_tls_key_others_can_read_is_refused() {
        let dir = std::env::temp_dir().join(format!("brocanth-key-mode-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let key = dir.join("tls.key");
        std::fs::write(&key, "key").expect("written");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o644)).expect("mode");
            let text = key_mode(&key).expect_err("0644").to_string();
            assert!(text.contains("chmod 600"), "{text}");
            std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600)).expect("mode");
        }
        assert!(key_mode(&key).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_listen_addresses_add_the_streaming_address() {
        let mut config = EmbeddedConfig::new("/var/lib/app", "app");
        assert_eq!(listen_addresses(&config, false), "localhost");
        assert_eq!(listen_addresses(&config, true), "");
        config.streaming = Some(primary());
        assert_eq!(listen_addresses(&config, false), "localhost,10.0.0.5");
        assert_eq!(listen_addresses(&config, true), "10.0.0.5");
        let options = options(&primary());
        assert!(options.contains(&("ssl".to_string(), "on".to_string())));
        assert!(options.contains(&("max_slot_wal_keep_size".to_string(), "2GB".to_string())));
    }

    #[test]
    fn the_role_gets_replication_only_and_loses_login_without_streaming() {
        let on = role_statements(Some(&primary())).join(";\n");
        assert!(on.contains("LOGIN REPLICATION NOSUPERUSER NOCREATEDB NOCREATEROLE NOBYPASSRLS"));
        assert!(on.contains("SET log_statement = none") && on.contains("PASSWORD 's3cret'"));
        let off = role_statements(None).join(";\n");
        assert!(off.contains("NOLOGIN") && !off.contains("PASSWORD"));
        let text = format!("{:?}", primary());
        assert!(!text.contains("s3cret"), "{text}");
    }

    #[test]
    fn the_passfile_escapes_and_the_conninfo_checks_the_certificate() {
        assert_eq!(
            passfile_line(r"a:b\c"),
            "*:*:replication:brocanth_replicator:a\\:b\\\\c\n"
        );
        let dir = std::env::temp_dir().join(format!("brocanth-passfile-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let ca = dir.join("ca.crt");
        std::fs::write(&ca, "ca").expect("written");
        let standby = StreamingStandby {
            primary: "db1.internal:5433".to_string(),
            name: "eu_2".to_string(),
            tls_ca_file: ca.clone(),
            password: "s3cret".to_string(),
        };
        let conninfo = standby.conninfo(&dir).expect("conninfo");
        assert_eq!(
            conninfo,
            format!(
                "host=db1.internal port=5433 user=brocanth_replicator passfile={} \
                 sslmode=verify-full sslrootcert={} application_name=brocanth_eu_2",
                dir.join(PASSFILE).display(),
                ca.display()
            )
        );
        let file = write_passfile(&dir, "s3cret").expect("written");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&file).expect("meta").permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        remove_passfile(&dir);
        assert!(!file.exists());
        let v6 = StreamingStandby {
            primary: "[fd00::5]:5432".to_string(),
            ..standby.clone()
        };
        assert_eq!(v6.host_port().expect("v6"), ("fd00::5".to_string(), 5432));
        for bad in ["db1.internal", "db1:0", "db 1:5432", ":5432"] {
            let wrong = StreamingStandby {
                primary: bad.to_string(),
                ..standby.clone()
            };
            assert!(wrong.host_port().is_err(), "{bad}");
        }
        assert!(slot_name("Eu-2").is_err());
        assert!(slot_name(&"x".repeat(55)).is_err());
        assert!(!format!("{standby:?}").contains("s3cret"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_streaming_standby_names_its_primary_and_its_slot() {
        let dir =
            std::env::temp_dir().join(format!("brocanth-standby-opts-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let ca = dir.join("ca.crt");
        std::fs::write(&ca, "ca").expect("written");
        let standby = StreamingStandby {
            primary: "10.0.0.5:5432".to_string(),
            name: "eu_2".to_string(),
            tls_ca_file: ca,
            password: "s3cret".to_string(),
        };
        let options = standby_options(&dir, &standby).expect("options");
        assert_eq!(
            options[1],
            ("primary_slot_name".to_string(), "brocanth_eu_2".to_string())
        );
        assert!(options[0].1.contains("sslmode=verify-full"), "{options:?}");
        assert!(
            !options[0].1.contains("s3cret"),
            "the password stays in the passfile"
        );
        let mut config = EmbeddedConfig::new(&dir, "app");
        config.streaming_standby = Some(standby);
        let text = check(&config).expect_err("development").to_string();
        assert!(text.contains("production mode only"), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_slot_reads_as_missing_invalid_or_reserved() {
        assert_eq!(slot_state("||\n"), SlotState::Missing);
        assert_eq!(slot_state(""), SlotState::Missing);
        assert_eq!(slot_state("physical||\n"), SlotState::Invalid);
        assert_eq!(slot_state("physical|0/3000000|1\n"), SlotState::Reserved);
    }

    #[test]
    fn the_slots_parse_with_and_without_a_standby() {
        let text = "brocanth_eu_2|t|reserved||16816|10.0.0.6|0|3\n\
                    brocanth_old|f|lost|wal_removed||||\n";
        let slots = parse_slots(text);
        assert_eq!(slots.len(), 2);
        assert!(slots[0].active);
        assert_eq!(slots[0].client.as_deref(), Some("10.0.0.6"));
        assert_eq!(slots[0].lag_bytes(), Some(0));
        assert_eq!(slots[0].replay_lag_ms, Some(3));
        assert_eq!(slots[1].invalidation_reason, "wal_removed");
        assert_eq!(slots[1].retained_bytes, None);
        assert_eq!(slots[1].lag_bytes(), None);
    }
}
