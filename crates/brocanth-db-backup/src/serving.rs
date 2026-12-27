//! The two tasks of a serving process, as the generated plugin starts and
//! stops them (`docs/embedded-postgres-operations.md` §8.2).
//!
//! [`Backups::start`] reads the cluster's identity, starts the [`Archiver`]
//! and then the [`BaseBackups`] scheduler, and wires the fence (E23): a
//! higher timeline in the chain stops the scheduler, sets the flag the
//! plugin's readiness check reads, and stops the database (E85).
//!
//! On a standby (`data/standby.signal`) both wait for the promotion: a
//! standby archives nothing and takes no base backup. Once Postgres
//! removes the signal, they start on the new timeline (E82).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use brocanth_db::embedded::{
    cluster_identity, cluster_role, installed_pg_ctl, stop_cluster, ClusterRole, SuperuserClient,
    WAL_SPOOL,
};
use brocanth_storage::Bucket;

use crate::archiver::{Archiver, ArchiverConfig, ArchiverStatus, Log};
use crate::base::{BaseBackupConfig, BaseSource};
use crate::error::BackupError;
use crate::monitor::{BackupFacts, BackupsMonitor, ReplicaSource};
use crate::retention::Retention;
use crate::scheduler::{BaseBackupStatus, BaseBackups};
use crate::settings::BackupSettings;

/// How long the fence waits for the database to stop.
const FENCE_STOP: Duration = Duration::from_secs(60);

/// How often a standby's tasks look for the promotion.
const PROMOTION_POLL: Duration = Duration::from_secs(1);

/// The archiver and the base backup scheduler of one serving process.
///
/// Each runs on a thread of its own. [`Backups::stop`], or a drop, stops
/// both and waits for them.
pub struct Backups {
    /// `None` until a standby is promoted, and once a stop took it.
    archiver: Arc<Mutex<Option<Archiver>>>,
    /// `None` until a standby is promoted, and once the fence or a stop
    /// took it.
    scheduler: Arc<Mutex<Option<BaseBackups>>>,
    fenced: Arc<AtomicBool>,
    /// What the backoffice and the metrics read; on a standby it says why
    /// the backups are off until the promotion.
    monitor: BackupsMonitor,
    /// A standby's wait for its promotion: a send or a drop of the sender
    /// ends it.
    waiter: Option<(mpsc::Sender<()>, JoinHandle<()>)>,
}

impl std::fmt::Debug for Backups {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Backups")
            .field("fenced", &self.is_fenced())
            .field("waiting", &self.is_waiting())
            .finish_non_exhaustive()
    }
}

impl Backups {
    /// The archiver's and the scheduler's configs for the server `client`
    /// connects to, from `settings`, with `log` for both.
    ///
    /// # Errors
    ///
    /// [`BackupError::Embedded`] when `pg_controldata` cannot read the
    /// cluster, [`BackupError::Config`] when the prefix makes no store path.
    pub fn configs(
        settings: &BackupSettings,
        client: SuperuserClient,
        log: Log,
    ) -> Result<(ArchiverConfig, BaseBackupConfig), BackupError> {
        let identity = cluster_identity(client.dir())?;
        let spool = client.dir().join(WAL_SPOOL);
        let mut archiver = ArchiverConfig::from_settings(settings, spool, &identity)?;
        archiver.log = log.clone();
        let mut base = BaseBackupConfig::new(
            archiver.chain.clone(),
            identity.timeline,
            settings.encryption.clone(),
            BaseSource::pg_basebackup(client.clone()),
        );
        base.replicas = Some(ReplicaSource::of(client));
        base.every = settings.base_backup_every;
        base.retention = Retention {
            days: settings.retain_days,
            min: settings.retain_min,
        };
        // A WAL range later than the archive's own lag limit is late.
        base.wal_wait = settings.max_archive_lag;
        base.log = log;
        Ok((archiver, base))
    }

    /// Starts the archiver, then the scheduler: the first base backup waits
    /// for its WAL in the store, so the archiver runs first.
    ///
    /// On a standby (the server of `base`'s source has
    /// `data/standby.signal`), both wait: a thread looks each second, and
    /// starts them on the cluster's new timeline once the standby is
    /// promoted.
    ///
    /// The fence stops the scheduler, sets [`Self::fenced`], and stops the
    /// database of `base`'s source; the archiver stops itself.
    ///
    /// # Errors
    ///
    /// [`BackupError::Io`] when the spool cannot be made or a thread cannot
    /// start.
    pub fn start(
        bucket: Arc<dyn Bucket>,
        archiver: ArchiverConfig,
        base: BaseBackupConfig,
    ) -> Result<Self, BackupError> {
        let standby = base
            .source
            .server_dir()
            .filter(|dir| cluster_role(dir) == ClusterRole::Standby)
            .map(Path::to_path_buf);
        let scheduler = Arc::new(Mutex::new(None));
        let fenced = Arc::new(AtomicBool::new(false));
        let status = Arc::new(Mutex::new(ArchiverStatus::new(archiver.timeline)));
        let waiting = Arc::new(AtomicBool::new(standby.is_some()));
        let monitor = BackupsMonitor {
            bucket: Arc::clone(&bucket),
            chain: archiver.chain.clone(),
            archiver: Arc::clone(&status),
            scheduler: Arc::clone(&scheduler),
            fenced: Arc::clone(&fenced),
            facts: BackupFacts {
                base_backup_every: base.every,
                retain_days: base.retention.days,
                retain_min: base.retention.min,
                max_archive_lag: archiver.max_archive_lag,
                encryption: archiver.encryption.name().to_string(),
                recipients: archiver.encryption.fingerprints(),
            },
            started: std::time::SystemTime::now(),
            standby: Arc::clone(&waiting),
            replicas: base.replicas.clone(),
        };
        let mut backups = Self {
            archiver: Arc::new(Mutex::new(None)),
            scheduler,
            fenced,
            monitor,
            waiter: None,
        };
        let tasks = Tasks {
            archiver: backups.archiver.clone(),
            scheduler: backups.scheduler.clone(),
            fenced: backups.fenced.clone(),
            status,
            waiting,
        };
        let Some(dir) = standby else {
            tasks.launch(bucket, archiver, base)?;
            return Ok(backups);
        };
        (archiver.log)(
            "db_embedded_backup: this server is a standby: archiving and base backups start when \
             it is promoted",
        );
        let (stop, stopped) = mpsc::channel::<()>();
        let thread = std::thread::Builder::new()
            .name("backups-standby".to_string())
            .spawn(move || loop {
                match stopped.recv_timeout(PROMOTION_POLL) {
                    Err(RecvTimeoutError::Timeout) => {}
                    Ok(()) | Err(RecvTimeoutError::Disconnected) => return,
                }
                if cluster_role(&dir) != ClusterRole::Primary {
                    continue;
                }
                let log = archiver.log.clone();
                if let Err(e) = tasks.promoted(&dir, bucket, archiver, base) {
                    log(&format!(
                        "db_embedded_backup: the promoted server could not start archiving: \
                         {e}"
                    ));
                }
                return;
            })
            .map_err(|e| BackupError::Io {
                message: format!("could not start the standby's backup thread: {e}"),
                help: "check the process's thread limit".to_string(),
            })?;
        backups.waiter = Some((stop, thread));
        Ok(backups)
    }

    /// The flag the fence sets, for a readiness check that outlives this
    /// value's borrow.
    pub fn fenced(&self) -> Arc<AtomicBool> {
        self.fenced.clone()
    }

    /// Whether the fence tripped.
    pub fn is_fenced(&self) -> bool {
        self.fenced.load(Ordering::Acquire)
    }

    /// What the backoffice tab and the metrics read: the status, the fence,
    /// the chain, and a base backup on demand. It outlives this value: after
    /// a stop it reads the last status. On a standby it says why the
    /// backups are off until the promotion.
    pub fn monitor(&self) -> BackupsMonitor {
        self.monitor.clone()
    }

    /// Whether the tasks wait for a standby's promotion.
    pub fn is_waiting(&self) -> bool {
        self.waiter
            .as_ref()
            .is_some_and(|(_, thread)| !thread.is_finished())
    }

    /// A snapshot of the archiver; `None` while a standby waits.
    pub fn archiver_status(&self) -> Option<ArchiverStatus> {
        self.archiver
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(Archiver::status)
    }

    /// A snapshot of the scheduler; `None` while a standby waits, and once
    /// the fence stopped it.
    pub fn base_status(&self) -> Option<BaseBackupStatus> {
        self.scheduler
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(BaseBackups::status)
    }

    /// Stops the scheduler, then the archiver, and waits for both. A base
    /// backup in flight ends with no `backup.json`; a put in flight is
    /// dropped, and its spool file waits for the next start.
    pub fn stop(mut self) {
        self.halt();
    }

    fn halt(&mut self) {
        if let Some((stop, thread)) = self.waiter.take() {
            let _ = stop.send(());
            let _ = thread.join();
        }
        let taken = self
            .scheduler
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(scheduler) = taken {
            scheduler.stop();
        }
        let taken = self
            .archiver
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(archiver) = taken {
            archiver.stop();
        }
    }
}

impl Drop for Backups {
    fn drop(&mut self) {
        self.halt();
    }
}

/// The slots the tasks run in, shared with the standby's waiting thread.
struct Tasks {
    archiver: Arc<Mutex<Option<Archiver>>>,
    scheduler: Arc<Mutex<Option<BaseBackups>>>,
    fenced: Arc<AtomicBool>,
    /// The archiver's status, which the monitor reads from the start.
    status: Arc<Mutex<ArchiverStatus>>,
    /// The monitor's standby flag, cleared once the tasks run.
    waiting: Arc<AtomicBool>,
}

impl Tasks {
    /// A standby was promoted: its timeline is new, and the tasks start on
    /// it.
    fn promoted(
        self,
        dir: &Path,
        bucket: Arc<dyn Bucket>,
        mut archiver: ArchiverConfig,
        mut base: BaseBackupConfig,
    ) -> Result<(), BackupError> {
        let timeline = cluster_identity(dir)?.timeline;
        archiver.timeline = timeline;
        base.timeline = timeline;
        (archiver.log)(&format!(
            "db_embedded_backup: the standby was promoted to timeline {timeline}: archiving and \
             base backups start"
        ));
        self.launch(bucket, archiver, base)
    }

    /// Starts the archiver, then the scheduler, with the fence wired.
    fn launch(
        self,
        bucket: Arc<dyn Bucket>,
        mut archiver: ArchiverConfig,
        base: BaseBackupConfig,
    ) -> Result<(), BackupError> {
        let Self {
            archiver: archiver_slot,
            scheduler,
            fenced,
            status,
            waiting,
        } = self;
        let log = archiver.log.clone();
        let theirs = archiver.on_fence.take();
        let server: Option<PathBuf> = base.source.server_dir().map(Path::to_path_buf);
        archiver.on_fence = Some(Arc::new({
            let (fenced, scheduler) = (fenced.clone(), scheduler.clone());
            move |timeline| {
                let taken = {
                    let mut held = scheduler.lock().unwrap_or_else(PoisonError::into_inner);
                    fenced.store(true, Ordering::Release);
                    held.take()
                };
                log(&format!(
                    "db_embedded_backup: the store holds timeline {timeline}, past this server's: \
                     another server took this chain over; archiving and base backups stop, the \
                     database stops, and /readyz fails with `fenced`\nhelp: stop this instance, \
                     and rebuild it from the store (a standby, or `db-recover --latest`, on a new \
                     volume)"
                ));
                // The caller's part first (the plugin's `/readyz` flag): a
                // stop of the scheduler waits for its thread.
                if let Some(theirs) = &theirs {
                    theirs(timeline);
                }
                if let Some(scheduler) = taken {
                    scheduler.stop();
                }
                if let Some(dir) = &server {
                    fence_stop(dir, &log);
                }
            }
        }));
        let started = Archiver::start_sharing(Arc::clone(&bucket), archiver, status)?;
        *archiver_slot.lock().unwrap_or_else(PoisonError::into_inner) = Some(started);
        let mut held = scheduler.lock().unwrap_or_else(PoisonError::into_inner);
        // A fence that tripped already wants no scheduler.
        if !fenced.load(Ordering::Acquire) {
            *held = Some(BaseBackups::start(bucket, base)?);
        }
        // The tab and the metrics read the running tasks from now on.
        waiting.store(false, Ordering::Release);
        Ok(())
    }
}

/// The fence's last step (E85): the database of `dir` stops, by its path,
/// with `pg_ctl stop -m fast`. The pool's connections close; the plugin's
/// stop at shutdown finds it stopped.
fn fence_stop(dir: &Path, log: &Log) {
    let Some(pg_ctl) = installed_pg_ctl(dir) else {
        return;
    };
    let data = dir.join("data");
    match stop_cluster(&pg_ctl, &data, FENCE_STOP) {
        Ok(true) => log(&format!(
            "db_embedded_backup: the fence stopped the database of {}",
            data.display()
        )),
        Ok(false) => {}
        Err(e) => log(&format!(
            "db_embedded_backup: the fence could not stop the database: {e}"
        )),
    }
}
