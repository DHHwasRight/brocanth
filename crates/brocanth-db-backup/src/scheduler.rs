//! The scheduler (E13): a base backup when the chain has none on the
//! server's timeline, and each `base_backup_every` after, in the serving
//! process. Retention runs after each one.

use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

use brocanth_storage::Bucket;
use tokio::sync::watch;

use crate::base::{take, BackupJson, BaseBackupConfig};
use crate::error::BackupError;
use crate::listing::ChainListing;

/// Whether a base backup is due at `now`: none in `backups` on `timeline`
/// or a later one, or the newest started `every` ago or more.
///
/// A promotion or a point-in-time recovery starts a new timeline, whose
/// WAL no older backup reaches with no history file: it takes one at once
/// (§3.5 step 8).
pub fn due(backups: &[BackupJson], timeline: u32, now: SystemTime, every: Duration) -> bool {
    let newest = backups
        .iter()
        .filter(|b| b.timeline >= timeline)
        .map(|b| b.started())
        .max();
    match newest {
        None => true,
        // A start that does not read: take a good one.
        Some(None) => true,
        // A start in the future (a clock that went back) is not due.
        Some(Some(started)) => now.duration_since(started).is_ok_and(|age| age >= every),
    }
}

/// A snapshot of the scheduler, for logs, metrics and the backoffice.
///
/// `brocanth_db_base_backup_age_seconds` is the age of [`Self::last`]'s
/// stop, `brocanth_db_base_backup_duration_seconds` is
/// [`Self::last_duration`] (§8.5).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BaseBackupStatus {
    /// A base backup runs now.
    pub running: bool,
    /// The newest complete base backup of the chain on the server's
    /// timeline: read at the start, then each one this process takes.
    pub last: Option<BackupJson>,
    /// How long the last one this process took ran, WAL wait included.
    pub last_duration: Option<Duration>,
    /// The last failure, until a base backup succeeds.
    pub last_error: Option<String>,
    /// Base backups this process completed.
    pub completed_total: u64,
    /// Base backups, listings and retention runs that failed.
    pub failures_total: u64,
}

/// The scheduler on a thread of its own, with its own runtime: it reads
/// the chain every [`BaseBackupConfig::check_every`], takes a base backup
/// when one is [`due`], then runs retention. At most one runs at a time.
/// Start it after the archiver, and stop it before the server stops: a
/// stop kills `pg_basebackup` and drops the put.
pub struct BaseBackups {
    status: Arc<Mutex<BaseBackupStatus>>,
    stop: watch::Sender<bool>,
    thread: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for BaseBackups {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BaseBackups")
            .field("status", &self.status())
            .finish_non_exhaustive()
    }
}

impl BaseBackups {
    /// Starts the scheduler of `config.chain` into `bucket`.
    ///
    /// # Errors
    ///
    /// [`BackupError::Io`] when the thread cannot start.
    pub fn start(bucket: Arc<dyn Bucket>, config: BaseBackupConfig) -> Result<Self, BackupError> {
        let status = Arc::new(Mutex::new(BaseBackupStatus::default()));
        let (stop, stopped) = watch::channel(false);
        let shared = status.clone();
        let thread = std::thread::Builder::new()
            .name("base-backups".to_string())
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build();
                match runtime {
                    Ok(runtime) => runtime.block_on(run(bucket, config, shared, stopped)),
                    Err(e) => (config.log)(&format!(
                        "db_embedded_backup: the base backup scheduler could not make its \
                         runtime: {e}"
                    )),
                }
            })
            .map_err(|e| BackupError::Io {
                message: format!("could not start the base backup scheduler's thread: {e}"),
                help: "check the process's thread limit".to_string(),
            })?;
        Ok(Self {
            status,
            stop,
            thread: Some(thread),
        })
    }

    /// A snapshot of the status.
    pub fn status(&self) -> BaseBackupStatus {
        self.status
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Stops the scheduler and waits for its thread. A base backup in
    /// flight ends: its child is killed, its put dropped, and its directory
    /// has no `backup.json`.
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

impl Drop for BaseBackups {
    fn drop(&mut self) {
        self.halt();
    }
}

async fn run(
    bucket: Arc<dyn Bucket>,
    config: BaseBackupConfig,
    status: Arc<Mutex<BaseBackupStatus>>,
    mut stopped: watch::Receiver<bool>,
) {
    let update = |change: &dyn Fn(&mut BaseBackupStatus)| {
        change(&mut status.lock().unwrap_or_else(PoisonError::into_inner));
    };
    let log = |line: &str| (config.log)(line);
    loop {
        if *stopped.borrow() {
            break;
        }
        let mut wait = config.check_every;
        match ChainListing::read(&*bucket, &config.chain).await {
            Err(e) => {
                update(&|s| {
                    s.failures_total += 1;
                    s.last_error = Some(e.to_string());
                });
            }
            Ok(listing) => {
                let newest = listing.newest(config.timeline).cloned();
                update(&|s| {
                    if s.last.is_none() {
                        s.last.clone_from(&newest);
                    }
                });
                if due(
                    &listing.backups,
                    config.timeline,
                    SystemTime::now(),
                    config.every,
                ) {
                    update(&|s| s.running = true);
                    let began = Instant::now();
                    let taken = take(&bucket, &config, stopped.clone()).await;
                    update(&|s| s.running = false);
                    match taken {
                        Ok(json) => {
                            let took = began.elapsed();
                            log(&format!(
                                "db_embedded_backup: base backup {} stored in {}s: {} bytes, \
                                 {} stored, WAL {} to {}",
                                json.id,
                                took.as_secs(),
                                json.plain_bytes,
                                json.stored_bytes,
                                json.start_wal,
                                json.stop_wal
                            ));
                            update(&|s| {
                                s.last = Some(json.clone());
                                s.last_duration = Some(took);
                                s.last_error = None;
                                s.completed_total += 1;
                            });
                            if let Err(e) = retain(&*bucket, &config, log).await {
                                log(&e.to_string());
                                update(&|s| {
                                    s.failures_total += 1;
                                    s.last_error = Some(e.to_string());
                                });
                            }
                        }
                        Err(BackupError::Stopped) => break,
                        Err(e) => {
                            log(&e.to_string());
                            update(&|s| {
                                s.failures_total += 1;
                                s.last_error = Some(e.to_string());
                            });
                            wait = config.retry_after;
                        }
                    }
                }
            }
        }
        tokio::select! {
            () = tokio::time::sleep(wait) => {}
            _ = stopped.wait_for(|s| *s) => break,
        }
    }
}

/// Retention after a base backup, from a fresh listing. No other base
/// backup runs then: each directory without `backup.json` is a cut one.
async fn retain(
    bucket: &dyn Bucket,
    config: &BaseBackupConfig,
    log: impl Fn(&str),
) -> Result<(), BackupError> {
    let listing = ChainListing::read(bucket, &config.chain).await?;
    let plan = config.retention.plan(&listing, SystemTime::now(), None);
    if plan.is_empty() {
        return Ok(());
    }
    plan.apply(bucket).await?;
    log(&format!(
        "db_embedded_backup: retention dropped {} base backup(s), {} incomplete director(ies) \
         and {} WAL file(s)",
        plan.backups.len(),
        plan.incomplete.len(),
        plan.wal.len()
    ));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::base::format_time;

    fn now() -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(1_796_522_400)
    }

    fn started(hours_ago: u64, timeline: u32) -> BackupJson {
        BackupJson {
            format: 1,
            id: String::new(),
            label: String::new(),
            object: String::new(),
            postgres_version: String::new(),
            system_identifier: String::new(),
            timeline,
            start_lsn: String::new(),
            stop_lsn: String::new(),
            start_wal: String::new(),
            stop_wal: String::new(),
            start_time: format_time(now() - Duration::from_secs(hours_ago * 3600)),
            stop_time: String::new(),
            plain_bytes: 0,
            stored_bytes: 0,
            sha256: String::new(),
            encryption: String::new(),
            recipients: Vec::new(),
        }
    }

    const DAY: Duration = Duration::from_secs(86_400);

    #[test]
    fn an_empty_chain_is_due_at_once() {
        assert!(due(&[], 1, now(), DAY));
    }

    #[test]
    fn the_newest_backup_on_the_timeline_sets_the_next() {
        assert!(!due(&[started(30, 1), started(23, 1)], 1, now(), DAY));
        assert!(due(&[started(30, 1), started(24, 1)], 1, now(), DAY));
    }

    #[test]
    fn a_new_timeline_with_no_backup_is_due_at_once() {
        // After a point-in-time recovery or a promotion: timeline 2.
        assert!(due(&[started(1, 1)], 2, now(), DAY));
        assert!(!due(&[started(1, 1), started(1, 2)], 2, now(), DAY));
    }

    #[test]
    fn a_start_in_the_future_is_not_due_and_one_that_does_not_read_is() {
        let mut ahead = started(0, 1);
        ahead.start_time = format_time(now() + Duration::from_secs(3600));
        assert!(!due(&[ahead], 1, now(), DAY));
        let mut odd = started(0, 1);
        odd.start_time = "soon".to_string();
        assert!(due(&[odd], 1, now(), DAY));
    }
}
