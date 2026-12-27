//! The two tasks of a serving process, as the generated plugin starts and
//! stops them (`docs/embedded-postgres-operations.md` §8.2).
//!
//! [`Backups::start`] reads the cluster's identity, starts the [`Archiver`]
//! and then the [`BaseBackups`] scheduler, and wires the fence (E23): a
//! higher timeline in the chain stops the scheduler and sets the flag the
//! plugin's readiness check reads.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use brocanth_db::embedded::{cluster_identity, SuperuserClient, WAL_SPOOL};
use brocanth_storage::Bucket;

use crate::archiver::{Archiver, ArchiverConfig, ArchiverStatus, Log};
use crate::base::{BaseBackupConfig, BaseSource};
use crate::error::BackupError;
use crate::monitor::{BackupFacts, BackupsMonitor};
use crate::retention::Retention;
use crate::scheduler::{BaseBackupStatus, BaseBackups};
use crate::settings::BackupSettings;

/// The archiver and the base backup scheduler of one serving process.
///
/// Each runs on a thread of its own. [`Backups::stop`], or a drop, stops
/// both and waits for them.
pub struct Backups {
    archiver: Option<Archiver>,
    /// What the backoffice and the metrics read.
    monitor: BackupsMonitor,
    /// `None` once the fence or a stop took it.
    scheduler: Arc<Mutex<Option<BaseBackups>>>,
    fenced: Arc<AtomicBool>,
}

impl std::fmt::Debug for Backups {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Backups")
            .field("fenced", &self.is_fenced())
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
            BaseSource::pg_basebackup(client),
        );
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
    /// The fence stops the scheduler and sets [`Self::fenced`]; the
    /// archiver stops itself.
    ///
    /// # Errors
    ///
    /// [`BackupError::Io`] when the spool cannot be made or a thread cannot
    /// start.
    pub fn start(
        bucket: Arc<dyn Bucket>,
        mut archiver: ArchiverConfig,
        base: BaseBackupConfig,
    ) -> Result<Self, BackupError> {
        let fenced = Arc::new(AtomicBool::new(false));
        let scheduler: Arc<Mutex<Option<BaseBackups>>> = Arc::new(Mutex::new(None));
        let log = archiver.log.clone();
        let chain = archiver.chain.clone();
        let facts = BackupFacts {
            base_backup_every: base.every,
            retain_days: base.retention.days,
            retain_min: base.retention.min,
            max_archive_lag: archiver.max_archive_lag,
            encryption: archiver.encryption.name().to_string(),
            recipients: archiver.encryption.fingerprints(),
        };
        let theirs = archiver.on_fence.take();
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
                     another server took this chain over; archiving and base backups stop, \
                     and /readyz fails with `fenced`\nhelp: stop this instance, and rebuild it \
                     from the store (`db-recover --latest` on a new volume)"
                ));
                // The caller's part first (the plugin's `/readyz` flag): a
                // stop of the scheduler waits for its thread.
                if let Some(theirs) = &theirs {
                    theirs(timeline);
                }
                if let Some(scheduler) = taken {
                    scheduler.stop();
                }
            }
        }));
        let archiver = Archiver::start(Arc::clone(&bucket), archiver)?;
        let monitor = BackupsMonitor {
            bucket: Arc::clone(&bucket),
            chain,
            archiver: archiver.shared_status(),
            scheduler: Arc::clone(&scheduler),
            fenced: Arc::clone(&fenced),
            facts,
            started: std::time::SystemTime::now(),
        };
        let mut held = scheduler.lock().unwrap_or_else(PoisonError::into_inner);
        // A fence that tripped already wants no scheduler.
        if !fenced.load(Ordering::Acquire) {
            *held = Some(BaseBackups::start(bucket, base)?);
        }
        drop(held);
        Ok(Self {
            archiver: Some(archiver),
            monitor,
            scheduler,
            fenced,
        })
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
    /// a stop it reads the last status.
    pub fn monitor(&self) -> BackupsMonitor {
        self.monitor.clone()
    }

    /// A snapshot of the archiver.
    pub fn archiver_status(&self) -> Option<ArchiverStatus> {
        self.archiver.as_ref().map(Archiver::status)
    }

    /// A snapshot of the scheduler; `None` once the fence stopped it.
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
        let taken = self
            .scheduler
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(scheduler) = taken {
            scheduler.stop();
        }
        if let Some(archiver) = self.archiver.take() {
            archiver.stop();
        }
    }
}

impl Drop for Backups {
    fn drop(&mut self) {
        self.halt();
    }
}
