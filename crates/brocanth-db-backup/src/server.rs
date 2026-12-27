//! A Postgres server this crate starts on a restored data directory: the
//! replay of §3.5 step 5, and the check of §3.8.
//!
//! It runs `postgres` itself, not `pg_ctl`: the server is a child in a
//! process group of its own, so a stop or a drop ends it and every backend
//! it forked, by the group, and never another process. It listens on a
//! Unix socket only, in a directory of its own (mode `0700`), so no other
//! user and no network reaches it.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use crate::error::BackupError;

/// The socket's port number: the socket directory is private, so no other
/// server can hold it.
const PORT: u16 = 5432;

/// The longest socket path a system binds: 103 bytes on macOS, 107 on
/// Linux.
const SOCKET_PATH_MAX: usize = if cfg!(target_os = "linux") { 107 } else { 103 };

/// A private directory for the socket, removed on drop.
#[derive(Debug)]
pub(crate) struct SocketDir(PathBuf);

impl SocketDir {
    /// A new directory, mode `0700`, in the system's temporary directory or
    /// in `/tmp`, whichever keeps the socket's path under the system's
    /// limit: a restore directory deep in a volume may not.
    pub(crate) fn new() -> Result<Self, BackupError> {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let name = format!(
            "brocanth-pg-{}-{}",
            std::process::id(),
            COUNT.fetch_add(1, Ordering::Relaxed)
        );
        let socket = format!("/.s.PGSQL.{PORT}");
        for parent in [std::env::temp_dir(), PathBuf::from("/tmp")] {
            let dir = parent.join(&name);
            if dir.as_os_str().len() + socket.len() > SOCKET_PATH_MAX {
                continue;
            }
            let mut builder = std::fs::DirBuilder::new();
            #[cfg(unix)]
            std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
            if builder.create(&dir).is_ok() {
                return Ok(Self(dir));
            }
        }
        Err(BackupError::Io {
            message: "no directory for the server's socket: the temporary directory's path is too \
                      long, and /tmp cannot be written"
                .to_string(),
            help: "set TMPDIR to a short directory this process can write".to_string(),
        })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for SocketDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A `postgres` child on a data directory.
pub(crate) struct Server {
    child: Child,
    bin: PathBuf,
    data: PathBuf,
    log: PathBuf,
    socket: SocketDir,
}

impl std::fmt::Debug for Server {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Server")
            .field("pid", &self.child.id())
            .field("data", &self.data)
            .finish_non_exhaustive()
    }
}

impl Server {
    /// Starts `bin/postgres` on `data` with `settings` (`-c name=value`),
    /// on a private socket and no TCP port. stdout and stderr go to `log`.
    pub(crate) fn start(
        bin: &Path,
        data: &Path,
        settings: &[(String, String)],
        log: &Path,
    ) -> Result<Self, BackupError> {
        let socket = SocketDir::new()?;
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log)
            .map_err(|e| BackupError::Io {
                message: format!("{}: {e}", log.display()),
                help: "check that the directory is writable".to_string(),
            })?;
        let err = file.try_clone().map_err(|e| BackupError::Io {
            message: format!("{}: {e}", log.display()),
            help: "check the process's file limit".to_string(),
        })?;
        let mut command =
            Command::new(bin.join(format!("postgres{}", std::env::consts::EXE_SUFFIX)));
        command.arg("-D").arg(data);
        let own = [
            ("listen_addresses".to_string(), String::new()),
            (
                "unix_socket_directories".to_string(),
                socket.path().display().to_string(),
            ),
            ("port".to_string(), PORT.to_string()),
            ("lc_messages".to_string(), "C".to_string()),
            ("logging_collector".to_string(), "off".to_string()),
            ("log_destination".to_string(), "stderr".to_string()),
        ];
        for (name, value) in own.iter().chain(settings) {
            command.arg("-c").arg(format!("{name}={value}"));
        }
        command
            .stdin(Stdio::null())
            .stdout(Stdio::from(file))
            .stderr(Stdio::from(err));
        // A process group of its own: a stop or a drop ends the server and
        // its backends by the group (the pattern of a base backup's source).
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        let child = command.spawn().map_err(|e| BackupError::Io {
            message: format!("could not start {}: {e}", bin.join("postgres").display()),
            help: "check that the binaries are installed; Postgres refuses to run as root"
                .to_string(),
        })?;
        Ok(Self {
            child,
            bin: bin.to_path_buf(),
            data: data.to_path_buf(),
            log: log.to_path_buf(),
            socket,
        })
    }

    /// The exit status, once the server has exited.
    pub(crate) fn exited(&mut self) -> Option<ExitStatus> {
        self.child.try_wait().ok().flatten()
    }

    /// The last lines of the log, for an error.
    pub(crate) fn log_tail(&self) -> String {
        log_tail(&self.log)
    }

    /// Waits until the recovery has ended and the server promoted: Postgres
    /// removes `recovery.signal` at the end of the recovery, then writes
    /// `in production` into `pg_control`. The state alone does not do: a
    /// base backup's `pg_control` reads `in production` before the replay
    /// starts, as the server it was copied from did.
    pub(crate) fn wait_for_promotion(&mut self) -> Result<(), BackupError> {
        let signal = self.data.join("recovery.signal");
        loop {
            if let Some(status) = self.exited() {
                return Err(BackupError::Recovery {
                    message: format!("the server exited ({status}) before it promoted"),
                    log: self.log_tail(),
                    help: "read the server's last lines above".to_string(),
                });
            }
            // A read during a write of pg_control can fail its checksum:
            // the next one reads it whole.
            if !signal.exists()
                && control(&self.bin, &self.data).is_ok_and(|c| c.state == "in production")
            {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    /// Waits until the server takes a connection, for up to `timeout`.
    pub(crate) fn wait_ready(
        &mut self,
        password: &str,
        timeout: Duration,
    ) -> Result<(), BackupError> {
        let deadline = Instant::now() + timeout;
        loop {
            match self.psql(password, "postgres", "SELECT 1") {
                Ok(_) => return Ok(()),
                Err(e) => {
                    if self.exited().is_some() || Instant::now() >= deadline {
                        return Err(e);
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    /// Runs `sql` with `psql` as the superuser on `database`; its output,
    /// unaligned, without headers.
    pub(crate) fn psql(
        &self,
        password: &str,
        database: &str,
        sql: &str,
    ) -> Result<String, BackupError> {
        let program = self
            .bin
            .join(format!("psql{}", std::env::consts::EXE_SUFFIX));
        let out = Command::new(&program)
            .env("PGPASSWORD", password)
            .env("PGCONNECT_TIMEOUT", "10")
            .args(["-X", "-A", "-t", "-q", "-v", "ON_ERROR_STOP=1"])
            .arg("-h")
            .arg(self.socket.path())
            .args([
                "-p",
                &PORT.to_string(),
                "-U",
                "postgres",
                "-d",
                database,
                "-c",
                sql,
            ])
            .stdin(Stdio::null())
            .output()
            .map_err(|e| BackupError::Io {
                message: format!("could not run {}: {e}", program.display()),
                help: "check that the binaries are installed".to_string(),
            })?;
        if out.status.success() {
            return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
        }
        Err(BackupError::Recovery {
            message: format!("psql on {database} failed ({})", out.status),
            log: String::from_utf8_lossy(&out.stderr).trim().to_string(),
            help: "read the server's last lines above".to_string(),
        })
    }

    /// A fast shutdown: SIGINT to the postmaster, which ends its backends
    /// and writes a shutdown checkpoint. Past `timeout`, the group gets a
    /// SIGKILL, and the error says so.
    pub(crate) fn stop(mut self, timeout: Duration) -> Result<ExitStatus, BackupError> {
        if let Some(status) = self.exited() {
            return Ok(status);
        }
        signal_leader(&self.child, Signal::Interrupt);
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if let Some(status) = self.exited() {
                return Ok(status);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        kill_group(&mut self.child);
        Err(BackupError::Recovery {
            message: format!(
                "the server did not stop in {}s, and was killed",
                timeout.as_secs()
            ),
            log: self.log_tail(),
            help: "read the server's last lines above".to_string(),
        })
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if self.exited().is_none() {
            kill_group(&mut self.child);
        }
    }
}

enum Signal {
    Interrupt,
}

#[cfg(unix)]
fn signal_leader(child: &Child, signal: Signal) {
    let Ok(pid) = libc::pid_t::try_from(child.id()) else {
        return;
    };
    let signal = match signal {
        Signal::Interrupt => libc::SIGINT,
    };
    // SAFETY: `kill` reads no memory. The pid is this process's own child,
    // not yet reaped, so no other process holds it.
    unsafe {
        libc::kill(pid, signal);
    }
}

#[cfg(not(unix))]
fn signal_leader(child: &Child, _signal: Signal) {
    let _ = child;
}

/// A SIGKILL to the server's process group, then a wait for the leader.
#[cfg(unix)]
fn kill_group(child: &mut Child) {
    if let Ok(group) = libc::pid_t::try_from(child.id()) {
        // SAFETY: `killpg` reads no memory. The group id is the leader's
        // pid (`process_group(0)`), and the leader is not reaped yet, so the
        // group is the server's and no other.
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

/// The last 40 lines of `log`.
pub(crate) fn log_tail(log: &Path) -> String {
    let text = std::fs::read_to_string(log).unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(40)..].join("\n")
}

/// What `pg_controldata` says of a data directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Control {
    /// `Database cluster state`: `in production`, `shut down`, …
    pub(crate) state: String,
    /// `Latest checkpoint's TimeLineID`.
    pub(crate) timeline: u32,
    /// `Latest checkpoint location`.
    pub(crate) checkpoint: String,
    /// `Latest checkpoint's REDO WAL file`: the oldest WAL file a restart
    /// replays from. A standby needs no file before it (E81).
    pub(crate) redo_wal: Option<String>,
}

/// Runs `bin/pg_controldata` on `data`, with English labels.
pub(crate) fn control(bin: &Path, data: &Path) -> Result<Control, BackupError> {
    let program = bin.join(format!("pg_controldata{}", std::env::consts::EXE_SUFFIX));
    let out = Command::new(&program)
        .env("LC_ALL", "C")
        .env("LANG", "C")
        .arg(data)
        .output()
        .map_err(|e| BackupError::Io {
            message: format!("could not run {}: {e}", program.display()),
            help: "check that the binaries are installed".to_string(),
        })?;
    let text = String::from_utf8_lossy(&out.stdout);
    let parsed = parse_control(&text);
    match parsed {
        Some(control) if out.status.success() => Ok(control),
        _ => Err(BackupError::Recovery {
            message: format!("pg_controldata could not read {}", data.display()),
            log: String::from_utf8_lossy(&out.stderr).trim().to_string(),
            help: "the restored directory is not a cluster: run the recovery again".to_string(),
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
        timeline: field("Latest checkpoint's TimeLineID")?.parse().ok()?,
        checkpoint: field("Latest checkpoint location")?,
        redo_wal: field("Latest checkpoint's REDO WAL file"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pg_controldata_reads_back() {
        let text = "pg_control version number:            1800\n\
                    Database cluster state:               in production\n\
                    Latest checkpoint location:           0/5000080\n\
                    Latest checkpoint's REDO location:    0/5000028\n\
                    Latest checkpoint's TimeLineID:       2\n";
        assert_eq!(
            parse_control(text),
            Some(Control {
                state: "in production".to_string(),
                timeline: 2,
                checkpoint: "0/5000080".to_string(),
                redo_wal: None,
            })
        );
        assert_eq!(parse_control("Database cluster state: shut down\n"), None);
    }

    #[test]
    fn the_socket_directory_is_private_and_goes_on_drop() {
        let socket = SocketDir::new().expect("a directory");
        let path = socket.path().to_path_buf();
        assert!(path.as_os_str().len() + 14 <= SOCKET_PATH_MAX);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
        }
        drop(socket);
        assert!(!path.exists());
    }
}
