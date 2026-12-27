//! The uploader: each file of the spool to the store, once, oldest first
//! (`docs/embedded-postgres-operations.md` §3.4, E3, E11, E18, E23).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

use brocanth_db::embedded::ClusterIdentity;
use brocanth_storage::{Bucket, PutOptions, StorageError};
use tokio::sync::watch;

use crate::chain::{Chain, WalKind, WalName};
use crate::codec::{sha256_hex, Encryption};
use crate::error::BackupError;
use crate::settings::BackupSettings;
use crate::{PLAIN_SHA256, SHA256};

/// Where the archiver writes a log line. The default prints to stderr,
/// where a container platform collects it.
pub type Log = Arc<dyn Fn(&str) + Send + Sync>;

/// Called once when the fence trips, with the higher timeline found: the
/// plugin stops the database and fails `/readyz` with `fenced` (E23).
pub type OnFence = Arc<dyn Fn(u32) + Send + Sync>;

/// The prefix of the temporary files `basic_archive` writes before its
/// rename. One a crash left behind is deleted after an hour.
const BASIC_ARCHIVE_TEMP: &str = "archtemp";

/// What the archiver needs, with the defaults of §3.4 and §7.
#[derive(Clone)]
pub struct ArchiverConfig {
    /// `<dir>/wal-spool`: `EmbeddedPostgres::wal_spool`.
    pub spool: PathBuf,
    /// The cluster's place in the store.
    pub chain: Chain,
    /// The server's timeline at the start. A history file in the spool
    /// raises it.
    pub timeline: u32,
    /// zstd and `age`, or zstd alone.
    pub encryption: Encryption,
    /// Past this lag, an error each [`Self::report_every`]. 15 minutes.
    pub max_archive_lag: Duration,
    /// Past this spool size in bytes, an error each
    /// [`Self::report_every`]. 2 GB.
    pub spool_warn: u64,
    /// How often the spool is read. One second.
    pub poll: Duration,
    /// How often the fence is checked. 30 seconds.
    pub fence_every: Duration,
    /// The longest wait between two tries after a failed put; the first is
    /// one second, then each doubles. 60 seconds.
    pub backoff_max: Duration,
    /// How often a lag or spool error repeats. One minute.
    pub report_every: Duration,
    /// Where log lines go.
    pub log: Log,
    /// What the fence does, beyond stopping the uploader.
    pub on_fence: Option<OnFence>,
}

impl std::fmt::Debug for ArchiverConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ArchiverConfig")
            .field("spool", &self.spool)
            .field("chain", &self.chain)
            .field("timeline", &self.timeline)
            .field("encryption", &self.encryption)
            .field("max_archive_lag", &self.max_archive_lag)
            .field("spool_warn", &self.spool_warn)
            .field("poll", &self.poll)
            .field("fence_every", &self.fence_every)
            .field("backoff_max", &self.backoff_max)
            .field("report_every", &self.report_every)
            .finish_non_exhaustive()
    }
}

impl ArchiverConfig {
    /// The defaults, for `spool`, `chain` at `timeline`, and `encryption`.
    pub fn new(spool: PathBuf, chain: Chain, timeline: u32, encryption: Encryption) -> Self {
        Self {
            spool,
            chain,
            timeline,
            encryption,
            max_archive_lag: Duration::from_secs(15 * 60),
            spool_warn: 2_000_000_000,
            poll: Duration::from_secs(1),
            fence_every: Duration::from_secs(30),
            backoff_max: Duration::from_secs(60),
            report_every: Duration::from_secs(60),
            log: Arc::new(|line: &str| eprintln!("{line}")),
            on_fence: None,
        }
    }

    /// The config for the cluster `identity`, its spool and `settings`.
    ///
    /// # Errors
    ///
    /// [`BackupError::Config`] when the prefix makes no store path.
    pub fn from_settings(
        settings: &BackupSettings,
        spool: PathBuf,
        identity: &ClusterIdentity,
    ) -> Result<Self, BackupError> {
        let chain = Chain::new(&settings.prefix, identity)?;
        let mut config = Self::new(spool, chain, identity.timeline, settings.encryption.clone());
        config.max_archive_lag = settings.max_archive_lag;
        config.spool_warn = settings.spool_warn;
        Ok(config)
    }
}

/// Whether the uploader sends files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArchiverState {
    /// It sends each file the spool holds.
    Running,
    /// A put found its name taken by other bytes: two servers write one
    /// chain (E11). It sends nothing more until a restart; the spool keeps
    /// every file.
    Halted {
        /// The message, with the segment.
        reason: String,
    },
    /// The store holds a higher timeline than the server's: another server
    /// took over this chain (E23). It sends nothing more.
    Fenced {
        /// The higher timeline.
        timeline: u32,
    },
    /// Stopped by [`Archiver::stop`].
    Stopped,
}

/// A snapshot of the archiver, for logs, metrics and the backoffice. It
/// never decides `/readyz` (E18): a store outage shows here, and the
/// application keeps serving.
///
/// The metrics of §8.5 read it: `brocanth_db_archive_lag_seconds` is
/// [`Self::lag`], `brocanth_db_archive_spool_bytes` is
/// [`Self::spool_bytes`], `brocanth_db_archive_failures_total` is
/// [`Self::failures_total`], `brocanth_db_fenced` is [`Self::fenced`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiverStatus {
    /// Running, halted, fenced or stopped.
    pub state: ArchiverState,
    /// The server's timeline as the archiver knows it.
    pub timeline: u32,
    /// Files the store took since the start, an `Exists` with the same
    /// content included.
    pub archived_total: u64,
    /// Puts, deletions and listings that failed since the start.
    pub failures_total: u64,
    /// The last file the store took.
    pub last_archived: Option<String>,
    /// When the store took it.
    pub last_archived_at: Option<SystemTime>,
    /// The last failure, until a put succeeds.
    pub last_error: Option<String>,
    /// How long the oldest file has waited in the spool: zero when it is
    /// empty. What a lost volume would lose beyond `archive_timeout`.
    pub lag: Duration,
    /// The WAL files in the spool.
    pub spool_files: usize,
    /// Their size.
    pub spool_bytes: u64,
}

impl ArchiverStatus {
    pub(crate) fn new(timeline: u32) -> Self {
        Self {
            state: ArchiverState::Running,
            timeline,
            archived_total: 0,
            failures_total: 0,
            last_archived: None,
            last_archived_at: None,
            last_error: None,
            lag: Duration::ZERO,
            spool_files: 0,
            spool_bytes: 0,
        }
    }

    /// Whether the fence tripped.
    pub fn fenced(&self) -> bool {
        matches!(self.state, ArchiverState::Fenced { .. })
    }
}

/// What one [`Uploader::pass`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pass {
    /// Files the store took.
    pub uploaded: usize,
    /// A put or a deletion failed: the next pass waits a backoff.
    pub failed: bool,
}

/// One pass over the spool at a time, and the fence check. [`Archiver`]
/// drives one on a thread of its own; a test drives it by hand.
pub struct Uploader {
    bucket: Arc<dyn Bucket>,
    config: ArchiverConfig,
    status: Arc<Mutex<ArchiverStatus>>,
    /// Since when puts fail, for the line that says they work again.
    failing_since: Option<Instant>,
    lag_reported: Option<Instant>,
    spool_reported: Option<Instant>,
    /// Spool files that are not WAL, each named once in the log.
    strangers: HashSet<String>,
}

impl std::fmt::Debug for Uploader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Uploader")
            .field("config", &self.config)
            .field("status", &self.status())
            .finish_non_exhaustive()
    }
}

impl Uploader {
    /// An uploader from `config.spool` to `bucket`.
    pub fn new(bucket: Arc<dyn Bucket>, config: ArchiverConfig) -> Self {
        let status = Arc::new(Mutex::new(ArchiverStatus::new(config.timeline)));
        Self {
            bucket,
            config,
            status,
            failing_since: None,
            lag_reported: None,
            spool_reported: None,
            strangers: HashSet::new(),
        }
    }

    /// A snapshot of the status.
    pub fn status(&self) -> ArchiverStatus {
        self.status
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn update(&self, change: impl FnOnce(&mut ArchiverStatus)) {
        change(&mut self.status.lock().unwrap_or_else(PoisonError::into_inner));
    }

    fn log(&self, line: &str) {
        (self.config.log)(line);
    }

    /// Sends each WAL file of the spool, oldest first, and deletes it after
    /// the put returns. Stops at the first failure: the file stays, and the
    /// next pass tries it again. Halted or fenced, it sends nothing and
    /// only measures the spool.
    pub async fn pass(&mut self) -> Pass {
        let files = self.scan();
        let mut pass = Pass {
            uploaded: 0,
            failed: false,
        };
        if self.status().state == ArchiverState::Running {
            for (name, path) in files {
                match self.send(&name, &path).await {
                    Ok(true) => pass.uploaded += 1,
                    // Gone before it was read: Postgres archives it again.
                    Ok(false) => {}
                    Err(()) => {
                        pass.failed = true;
                        break;
                    }
                }
            }
            if pass.uploaded > 0 {
                self.scan();
            }
        }
        self.report();
        pass
    }

    /// Measures the spool and logs what is past its limit, and sends
    /// nothing: for the seconds of a backoff.
    pub fn refresh(&mut self) {
        self.scan();
        self.report();
    }

    /// One file. `Ok(false)` when the spool no longer holds it.
    async fn send(&mut self, name: &WalName, path: &Path) -> Result<bool, ()> {
        let plain = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(e) => {
                self.failed(name, &format!("could not read {}: {e}", path.display()));
                return Err(());
            }
        };
        // `Bytes`: the rare second put shares the buffer, with no copy.
        let stored = match self.config.encryption.encode(&plain) {
            Ok(stored) => bytes::Bytes::from(stored),
            Err(e) => {
                self.failed(name, &e.to_string());
                return Err(());
            }
        };
        let plain_sha = sha256_hex(&plain);
        let object = self.config.chain.wal_object(name, &self.config.encryption);
        let options = PutOptions::new()
            .with_content_type("application/octet-stream")
            .with_metadata(PLAIN_SHA256, plain_sha.clone())
            .with_metadata(SHA256, sha256_hex(&stored));
        let put = self
            .bucket
            .put(
                &object,
                stored.clone().into(),
                options.clone().create_only(),
            )
            .await;
        match put {
            Ok(_) => {}
            Err(StorageError::Exists) => {
                let found = match self.bucket.head(&object).await {
                    Ok(head) => head.metadata.get(PLAIN_SHA256).cloned(),
                    Err(e) => {
                        self.failed(name, &format!("could not read the stored {object}: {e}"));
                        return Err(());
                    }
                };
                match found {
                    // A retry after a crash between the put and the
                    // deletion: the store has this file.
                    Some(hash) if hash == plain_sha => {}
                    Some(_) => {
                        self.halt(name, &object.to_string());
                        return Err(());
                    }
                    // A put a crash cut short between the object and its
                    // metadata (a disk store writes them apart): this
                    // layout is the archiver's alone, so write it again.
                    None => {
                        self.log(&format!(
                            "db_embedded_backup: {object} has no `{PLAIN_SHA256}`: a put a crash \
                             cut short; it is written again"
                        ));
                        if let Err(e) = self.bucket.put(&object, stored.into(), options).await {
                            self.failed(name, &e.to_string());
                            return Err(());
                        }
                    }
                }
            }
            Err(e) => {
                self.failed(name, &e.to_string());
                return Err(());
            }
        }
        if let Err(e) = std::fs::remove_file(path) {
            if e.kind() != std::io::ErrorKind::NotFound {
                self.failed(
                    name,
                    &format!("stored, and could not delete {}: {e}", path.display()),
                );
                return Err(());
            }
        }
        if let Some(since) = self.failing_since.take() {
            self.log(&format!(
                "db_embedded_backup: the store takes WAL again, after {}",
                human(since.elapsed())
            ));
        }
        let at = SystemTime::now();
        self.update(|s| {
            s.archived_total += 1;
            s.last_archived = Some(name.as_str().to_string());
            s.last_archived_at = Some(at);
            s.last_error = None;
        });
        Ok(true)
    }

    fn failed(&mut self, name: &WalName, error: &str) {
        let message = format!("could not send {} to the store: {error}", name.as_str());
        if self.failing_since.is_none() {
            self.failing_since = Some(Instant::now());
            self.log(&format!(
                "db_embedded_backup: {message}\nhelp: it tries again with a backoff of up to {}; \
                 the spool keeps the file, and the application keeps serving",
                human(self.config.backoff_max)
            ));
        }
        self.update(|s| {
            s.failures_total += 1;
            s.last_error = Some(message);
        });
    }

    fn halt(&mut self, name: &WalName, object: &str) {
        let reason = format!(
            "{object} holds other bytes than the spool's {}: two servers write the chain {}",
            name.as_str(),
            self.config.chain.root()
        );
        self.log(&format!(
            "db_embedded_backup: {reason}\nhelp: stop one of the two servers; the uploader sends \
             nothing more until a restart, and the spool keeps every file"
        ));
        self.update(|s| {
            s.failures_total += 1;
            s.last_error = Some(reason.clone());
            s.state = ArchiverState::Halted { reason };
        });
    }

    /// Lists the chain for a timeline above the server's (E23). One found
    /// trips the fence: the uploader stops, and [`ArchiverConfig::on_fence`]
    /// runs once. A listing that fails fences nothing: a primary that cannot
    /// reach the store is not fenced (§7).
    ///
    /// A promotion takes the highest timeline in the archive plus one, and
    /// the chain keeps every history file (E12). So a higher timeline means
    /// the next one exists, and one listing of its name answers.
    pub async fn check_fence(&mut self) -> bool {
        let status = self.status();
        if status.fenced() {
            return true;
        }
        let Some(next) = status.timeline.checked_add(1) else {
            return false;
        };
        let prefix = format!("{}{next:08X}", self.config.chain.wal_prefix());
        let listed = match self.bucket.list(&prefix).await {
            Ok(listed) => listed,
            Err(e) => {
                self.update(|s| {
                    s.failures_total += 1;
                    s.last_error = Some(format!("could not list {prefix}: {e}"));
                });
                return false;
            }
        };
        let higher = listed
            .iter()
            .filter_map(|item| {
                let file = item.path.as_str().rsplit('/').next()?;
                WalName::from_object(file)
            })
            .filter(|name| name.kind() == WalKind::History && name.timeline() > status.timeline)
            .map(|name| name.timeline())
            .max();
        let Some(timeline) = higher else {
            return false;
        };
        self.log(&format!(
            "db_embedded_backup: the store holds timeline {timeline} of {}, and this server is on \
             timeline {}: another server took over this chain\nhelp: this server stops archiving \
             and serving; rebuild it as a standby from the store, or restore it with db-recover",
            self.config.chain.root(),
            status.timeline
        ));
        self.update(|s| s.state = ArchiverState::Fenced { timeline });
        if let Some(on_fence) = &self.config.on_fence {
            on_fence(timeline);
        }
        true
    }

    /// The WAL files of the spool in archive order, and the spool's
    /// numbers in the status. A history file raises the timeline.
    fn scan(&mut self) -> Vec<(WalName, PathBuf)> {
        let mut files = Vec::new();
        let (mut bytes, mut oldest) = (0u64, None::<SystemTime>);
        let entries = match std::fs::read_dir(&self.config.spool) {
            Ok(entries) => entries,
            Err(e) => {
                let spool = self.config.spool.display().to_string();
                self.update(|s| s.last_error = Some(format!("could not read {spool}: {e}")));
                return files;
            }
        };
        for entry in entries.flatten() {
            let file = entry.file_name().to_string_lossy().into_owned();
            let Ok(meta) = entry.metadata() else { continue };
            if !meta.is_file() {
                continue;
            }
            if file.starts_with(BASIC_ARCHIVE_TEMP) {
                let stale = meta
                    .modified()
                    .ok()
                    .and_then(|m| m.elapsed().ok())
                    .is_some_and(|age| age > Duration::from_secs(3600));
                if stale {
                    let _ = std::fs::remove_file(entry.path());
                }
                continue;
            }
            let Some(name) = WalName::parse(&file) else {
                if self.strangers.insert(file.clone()) {
                    self.log(&format!(
                        "db_embedded_backup: {} is not a WAL file; the uploader leaves it\nhelp: \
                         remove it from the spool, where only Postgres writes",
                        entry.path().display()
                    ));
                }
                continue;
            };
            bytes += meta.len();
            if let Ok(modified) = meta.modified() {
                oldest = Some(oldest.map_or(modified, |o: SystemTime| o.min(modified)));
            }
            files.push((name, entry.path()));
        }
        files.sort_by(|a, b| a.0.as_str().cmp(b.0.as_str()));
        let lag = oldest
            .and_then(|o| SystemTime::now().duration_since(o).ok())
            .unwrap_or_default();
        let top = files.iter().map(|(n, _)| n.timeline()).max();
        let count = files.len();
        self.update(|s| {
            s.spool_files = count;
            s.spool_bytes = bytes;
            s.lag = lag;
            if let Some(top) = top {
                s.timeline = s.timeline.max(top);
            }
        });
        files
    }

    /// An error each [`ArchiverConfig::report_every`] while the lag or the
    /// spool is past its limit, and one line when it is back under.
    fn report(&mut self) {
        let status = self.status();
        let every = self.config.report_every;
        let due = |last: Option<Instant>| last.is_none_or(|t| t.elapsed() >= every);
        if status.lag > self.config.max_archive_lag {
            if due(self.lag_reported) {
                self.lag_reported = Some(Instant::now());
                let error = status
                    .last_error
                    .as_deref()
                    .map_or(String::new(), |e| format!("; last error: {e}"));
                self.log(&format!(
                    "db_embedded_backup: the WAL archive is {} behind, past `max_archive_lag` \
                     ({}): {} files, {} bytes wait in the spool{error}\nhelp: check the store \
                     and its credentials; a lost volume now loses this much; the application \
                     keeps serving",
                    human(status.lag),
                    human(self.config.max_archive_lag),
                    status.spool_files,
                    status.spool_bytes
                ));
            }
        } else if self.lag_reported.take().is_some() {
            self.log("db_embedded_backup: the WAL archive is back under `max_archive_lag`");
        }
        if status.spool_bytes > self.config.spool_warn {
            if due(self.spool_reported) {
                self.spool_reported = Some(Instant::now());
                self.log(&format!(
                    "db_embedded_backup: the WAL spool holds {} bytes, past `spool_warn` ({})\n\
                     help: the spool and pg_wal share the volume, and a full volume stops \
                     Postgres; bring the store back, or grow the volume",
                    status.spool_bytes, self.config.spool_warn
                ));
            }
        } else {
            self.spool_reported = None;
        }
    }
}

/// An [`Uploader`] on a thread of its own, with its own runtime: it reads
/// the spool every [`ArchiverConfig::poll`], checks the fence every
/// [`ArchiverConfig::fence_every`], and waits a backoff after a failure.
/// Start it after the server, and stop it before the server stops.
pub struct Archiver {
    status: Arc<Mutex<ArchiverStatus>>,
    stop: watch::Sender<bool>,
    thread: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for Archiver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Archiver")
            .field("status", &self.status())
            .finish_non_exhaustive()
    }
}

impl Archiver {
    /// Starts the uploader from `config.spool` to `bucket`.
    ///
    /// # Errors
    ///
    /// [`BackupError::Io`] when the spool cannot be made or the thread
    /// cannot start.
    pub fn start(bucket: Arc<dyn Bucket>, config: ArchiverConfig) -> Result<Self, BackupError> {
        let status = Arc::new(Mutex::new(ArchiverStatus::new(config.timeline)));
        Self::start_sharing(bucket, config, status)
    }

    /// [`Self::start`], writing its status into `status`: a monitor made
    /// before the start (a standby's, which waits for its promotion) reads
    /// the archiver from its first pass.
    pub(crate) fn start_sharing(
        bucket: Arc<dyn Bucket>,
        config: ArchiverConfig,
        status: Arc<Mutex<ArchiverStatus>>,
    ) -> Result<Self, BackupError> {
        std::fs::create_dir_all(&config.spool).map_err(|e| BackupError::Io {
            message: format!("could not make {}: {e}", config.spool.display()),
            help: "set `dir` under [db_embedded] to a directory this process can write".to_string(),
        })?;
        let mut uploader = Uploader::new(bucket, config);
        *status.lock().unwrap_or_else(PoisonError::into_inner) = uploader.status();
        uploader.status = Arc::clone(&status);
        let (stop, stopped) = watch::channel(false);
        let thread = std::thread::Builder::new()
            .name("wal-archiver".to_string())
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build();
                match runtime {
                    Ok(runtime) => runtime.block_on(run(uploader, stopped)),
                    Err(e) => uploader.log(&format!(
                        "db_embedded_backup: the archiver could not make its runtime: {e}"
                    )),
                }
            })
            .map_err(|e| BackupError::Io {
                message: format!("could not start the archiver's thread: {e}"),
                help: "check the process's thread limit".to_string(),
            })?;
        Ok(Self {
            status,
            stop,
            thread: Some(thread),
        })
    }

    /// A snapshot of the status.
    pub fn status(&self) -> ArchiverStatus {
        self.status
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Stops the uploader and waits for its thread. A put in flight is
    /// dropped: its spool file stays, and the next start sends it.
    pub fn stop(mut self) {
        self.halt();
    }

    fn halt(&mut self) {
        let _ = self.stop.send(true);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Archiver {
    fn drop(&mut self) {
        self.halt();
    }
}

async fn run(mut uploader: Uploader, mut stopped: watch::Receiver<bool>) {
    let (poll, fence_every, backoff_max) = (
        uploader.config.poll,
        uploader.config.fence_every,
        uploader.config.backoff_max,
    );
    let mut next_fence = Instant::now();
    let mut next_try = Instant::now();
    let mut backoff = Duration::ZERO;
    loop {
        if *stopped.borrow() {
            break;
        }
        let now = Instant::now();
        if now >= next_fence {
            next_fence = now + fence_every;
            tokio::select! {
                _ = uploader.check_fence() => {}
                _ = stopped.wait_for(|s| *s) => break,
            }
        }
        if Instant::now() >= next_try {
            let pass = tokio::select! {
                pass = uploader.pass() => pass,
                _ = stopped.wait_for(|s| *s) => break,
            };
            if pass.failed {
                backoff = (backoff * 2).clamp(Duration::from_secs(1), backoff_max);
                next_try = Instant::now() + backoff;
            } else {
                backoff = Duration::ZERO;
            }
        } else {
            uploader.refresh();
        }
        tokio::select! {
            () = tokio::time::sleep(poll) => {}
            _ = stopped.wait_for(|s| *s) => break,
        }
    }
    uploader.update(|s| {
        if s.state == ArchiverState::Running {
            s.state = ArchiverState::Stopped;
        }
    });
}

/// `75s` as `1m15s`, for a log line.
fn human(duration: Duration) -> String {
    let secs = duration.as_secs();
    match secs {
        0..60 => format!("{secs}s"),
        60..3600 => format!("{}m{}s", secs / 60, secs % 60),
        _ => format!("{}h{}m", secs / 3600, secs % 3600 / 60),
    }
}

#[cfg(test)]
mod tests {
    use super::human;
    use std::time::Duration;

    #[test]
    fn durations_read_in_a_log_line() {
        assert_eq!(human(Duration::from_secs(42)), "42s");
        assert_eq!(human(Duration::from_secs(75)), "1m15s");
        assert_eq!(human(Duration::from_secs(3 * 3600 + 120)), "3h2m");
    }
}
