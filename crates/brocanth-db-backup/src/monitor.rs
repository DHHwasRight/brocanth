//! What the backups of a serving process look like from outside: the
//! backoffice tab (§8.4) and the metrics (§8.5) read it.
//!
//! [`BackupsMonitor`] reads the archiver's and the scheduler's status, the
//! fence and the chain in the store, and asks for a base backup. It holds
//! no key and no store credential beyond the bucket the process has.
//! [`BackupsHandle`] is the cell the generated plugin puts on the request
//! context: empty until the backups start, `Off` in `development` and
//! `test` (E51), and `Stopped` after the shutdown.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use brocanth_db::embedded::replication::{replication_slots, ReplicaSlot};
use brocanth_db::embedded::SuperuserClient;
use brocanth_storage::Bucket;

use crate::archiver::ArchiverStatus;
use crate::chain::Chain;
use crate::error::BackupError;
use crate::listing::ChainListing;
use crate::scheduler::{BaseBackupStatus, BaseBackups};

/// The settings a person reads beside the status: how often, how long,
/// and to whom.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupFacts {
    /// `base_backup_every`.
    pub base_backup_every: Duration,
    /// `retain_days`.
    pub retain_days: u32,
    /// `retain_min`.
    pub retain_min: usize,
    /// `max_archive_lag`.
    pub max_archive_lag: Duration,
    /// `age` or `none`.
    pub encryption: String,
    /// The fingerprint of each recipient (§3.6), never the key.
    pub recipients: Vec<String>,
}

/// The status of one serving process's backups, shared with the tasks
/// that run them. Cloning shares it.
#[derive(Clone)]
pub struct BackupsMonitor {
    pub(crate) bucket: Arc<dyn Bucket>,
    pub(crate) chain: Chain,
    pub(crate) archiver: Arc<Mutex<ArchiverStatus>>,
    pub(crate) scheduler: Arc<Mutex<Option<BaseBackups>>>,
    pub(crate) fenced: Arc<AtomicBool>,
    pub(crate) facts: BackupFacts,
    /// When the backups started in this process.
    pub(crate) started: SystemTime,
    /// Set while the server is a standby: the tasks wait for its promotion
    /// (E82).
    pub(crate) standby: Arc<AtomicBool>,
    /// The server's replication slots.
    pub(crate) replicas: Option<ReplicaSource>,
}

/// Reads the replication slots of a primary: `brocanth_*` slots, their
/// standbys and their lag (§4.2). Cloning shares it.
#[derive(Clone)]
pub struct ReplicaSource(Arc<dyn Fn() -> Result<Vec<ReplicaSlot>, String> + Send + Sync>);

impl std::fmt::Debug for ReplicaSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ReplicaSource")
    }
}

impl ReplicaSource {
    /// The slots of the server `client` connects to, through `psql`.
    pub fn of(client: SuperuserClient) -> Self {
        Self::new(move || replication_slots(&client).map_err(|e| e.to_string()))
    }

    /// Any reader of slots: a test passes its own.
    pub fn new(
        read: impl Fn() -> Result<Vec<ReplicaSlot>, String> + Send + Sync + 'static,
    ) -> Self {
        Self(Arc::new(read))
    }

    /// Reads the slots once. It blocks: call it off the async runtime.
    ///
    /// # Errors
    ///
    /// The failure as text, with a `help:` line.
    pub fn read(&self) -> Result<Vec<ReplicaSlot>, String> {
        (self.0)()
    }
}

/// Why a standby's backups are off, for the tab and a refused base backup.
pub(crate) const STANDBY_OFF: &str = "this server is a standby: it replays the primary's WAL \
     from the store, and archives nothing and takes no base backup until it is promoted\nhelp: \
     the primary's backups are the chain's; `db-promote` makes this server the primary, and its \
     backups start on the new timeline";

impl std::fmt::Debug for BackupsMonitor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BackupsMonitor")
            .field("chain", &self.chain.root())
            .field("fenced", &self.is_fenced())
            .finish_non_exhaustive()
    }
}

impl BackupsMonitor {
    /// The chain this process archives to.
    pub fn chain(&self) -> &Chain {
        &self.chain
    }

    /// The settings a person reads beside the status.
    pub fn facts(&self) -> &BackupFacts {
        &self.facts
    }

    /// When the backups started in this process.
    pub fn started(&self) -> SystemTime {
        self.started
    }

    /// A snapshot of the archiver.
    pub fn archiver(&self) -> ArchiverStatus {
        self.archiver
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// A snapshot of the scheduler; `None` once the fence or a stop took
    /// it.
    pub fn base(&self) -> Option<BaseBackupStatus> {
        self.scheduler
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(BaseBackups::status)
    }

    /// Whether the server is a standby, and the tasks wait for its
    /// promotion (E82).
    pub fn is_standby(&self) -> bool {
        self.standby.load(Ordering::Acquire)
    }

    /// Whether the fence tripped (E23).
    pub fn is_fenced(&self) -> bool {
        self.fenced.load(Ordering::Acquire)
    }

    /// Asks for one base backup now ([`BaseBackups::request`]).
    ///
    /// # Errors
    ///
    /// The refusal, with a `help:` line: the fence tripped, the scheduler
    /// stopped, a base backup runs now, or one was asked for already.
    pub fn request_base_backup(&self) -> Result<(), String> {
        if self.is_standby() {
            return Err(STANDBY_OFF.to_string());
        }
        if self.is_fenced() {
            return Err(
                "this server is fenced: another server took this backup chain over, \
                        and base backups stopped\nhelp: stop this instance, and rebuild it from \
                        the store with `db-recover --latest` on a new volume"
                    .to_string(),
            );
        }
        let held = self
            .scheduler
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        match held.as_ref() {
            Some(scheduler) => scheduler.request(),
            None => Err(
                "the base backup scheduler is stopped\nhelp: the application is \
                         shutting down; ask again after its restart"
                    .to_string(),
            ),
        }
    }

    /// The server's replication slots now, each with its standby's lag.
    /// Empty when there is no server to ask, or no standby.
    ///
    /// # Errors
    ///
    /// The failure of `psql`, as text with a `help:` line.
    pub async fn replicas(&self) -> Result<Vec<ReplicaSlot>, String> {
        let Some(source) = self.replicas.clone() else {
            return Ok(Vec::new());
        };
        tokio::task::spawn_blocking(move || source.read())
            .await
            .map_err(|e| format!("the slot reader stopped: {e}\nhelp: read the panic above"))?
    }

    /// The chain as the store holds it now: one listing, and each
    /// `backup.json`.
    ///
    /// # Errors
    ///
    /// [`BackupError::Io`] when the store cannot be listed or read.
    pub async fn listing(&self) -> Result<ChainListing, BackupError> {
        ChainListing::read(&*self.bucket, &self.chain).await
    }
}

/// Where the backups of this process stand, as [`BackupsHandle::state`]
/// reads it.
#[derive(Debug, Clone)]
pub enum BackupsState {
    /// The plugin has not started them yet.
    Waiting,
    /// They do not run in this process, and why: `development` and `test`
    /// (E51).
    Off(String),
    /// They run.
    Running(BackupsMonitor),
    /// They stopped: the application shuts down.
    Stopped,
}

/// The cell the generated plugin puts on the request context, so the
/// backoffice tab finds the backups of this process. Cloning shares it.
#[derive(Clone, Debug)]
pub struct BackupsHandle(Arc<Mutex<BackupsState>>);

/// The generated plugin puts it on each request context.
impl brocanth::plugin_context::ContextItem for BackupsHandle {}

impl Default for BackupsHandle {
    fn default() -> Self {
        Self::new()
    }
}

impl BackupsHandle {
    /// A handle whose backups have not started.
    pub fn new() -> Self {
        Self(Arc::new(Mutex::new(BackupsState::Waiting)))
    }

    /// Where the backups stand now.
    pub fn state(&self) -> BackupsState {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The backups do not run in this process, because of `why`.
    pub fn set_off(&self, why: impl Into<String>) {
        self.set(BackupsState::Off(why.into()));
    }

    /// The backups run, and `monitor` reads them.
    pub fn set_running(&self, monitor: BackupsMonitor) {
        self.set(BackupsState::Running(monitor));
    }

    /// The backups stopped.
    pub fn set_stopped(&self) {
        self.set(BackupsState::Stopped);
    }

    fn set(&self, state: BackupsState) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = state;
    }

    /// The monitor of running backups.
    ///
    /// # Errors
    ///
    /// Why there is none, with a `help:` line.
    pub fn monitor(&self) -> Result<BackupsMonitor, String> {
        match self.state() {
            // A standby's tasks wait: the tab says why until the promotion.
            BackupsState::Running(monitor) if monitor.is_standby() => Err(STANDBY_OFF.to_string()),
            BackupsState::Running(monitor) => Ok(monitor),
            BackupsState::Waiting => Err("the backups have not started in this process\nhelp: \
                                         they start with the application; wait for /readyz"
                .to_string()),
            BackupsState::Off(why) => Err(why),
            BackupsState::Stopped => Err("the backups stopped: the application shuts down\n\
                                          help: wait for its restart"
                .to_string()),
        }
    }
}
