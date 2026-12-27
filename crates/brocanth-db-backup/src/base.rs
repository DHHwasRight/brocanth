//! One base backup (`docs/embedded-postgres-operations.md` §3.3, E5, E6).
//!
//! 1. `pg_basebackup --format=tar --pgdata=- --wal-method=none` runs as a
//!    child. Its stdout goes through zstd and `age` into one streamed put
//!    of `base/<id>/base.tar.zst.age`. Nothing lands on the local disk.
//! 2. A tar reader on the same bytes keeps the `backup_manifest` member,
//!    the last one: its `WAL-Ranges` give the start and stop LSN.
//! 3. The backup waits until the store holds every WAL segment of that
//!    range: the archiver sends them (E6).
//! 4. `backup.json` goes last: the commit marker. A directory without it
//!    is not a backup, and retention deletes it.

use std::io::{Read, Write};
use std::pin::Pin;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};
use std::time::{Duration, Instant, SystemTime};

use brocanth_db::embedded::SuperuserClient;
use brocanth_storage::{Body, Bucket, PutOptions, StorageError};
use bytes::Bytes;
use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::{mpsc, watch};

use crate::archiver::Log;
use crate::chain::{segment_name, Chain, Lsn};
use crate::codec::{Encryption, Sealer};
use crate::error::BackupError;
use crate::monitor::ReplicaSource;
use crate::retention::Retention;
use crate::settings::BackupSettings;

/// The name of the manifest member in `pg_basebackup`'s tar stream.
const MANIFEST: &str = "backup_manifest";

/// The largest manifest kept in memory: about 200 bytes per file of the
/// cluster, so a million files.
const MANIFEST_MAX: usize = 256 << 20;

/// The size of one chunk of the put's stream. With the channel's depth,
/// the memory a base backup holds beside the codec's buffers.
const CHUNK: usize = 1 << 20;

/// Chunks the reader may run ahead of the put.
const CHANNEL_DEPTH: usize = 4;

/// How long a source has after a SIGTERM before its process group gets a
/// SIGKILL. `pg_basebackup` ends at once on a SIGTERM.
#[cfg(unix)]
const KILL_GRACE: Duration = Duration::from_secs(2);

/// The `backup.json` format this crate writes.
pub const BACKUP_JSON_FORMAT: u32 = 1;

/// A base backup's commit marker, `base/<id>/backup.json` (§3.2, E6).
///
/// Plain JSON, not encrypted: it holds no row data, and `db-backups` reads
/// it without the identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupJson {
    /// [`BACKUP_JSON_FORMAT`].
    pub format: u32,
    /// The directory's name: the start time, `20261206T020000Z`.
    pub id: String,
    /// The label `pg_basebackup` was given: `brocanth-<id>`.
    pub label: String,
    /// The tar's object name in the directory: `base.tar.zst.age` or
    /// `base.tar.zst`.
    pub object: String,
    /// The server's version: `18.7.0`.
    pub postgres_version: String,
    /// The cluster's system identifier, as text: a JSON number loses digits
    /// past 2^53.
    pub system_identifier: String,
    /// The timeline the backup started on.
    pub timeline: u32,
    /// The first WAL position a restore replays from.
    pub start_lsn: String,
    /// The position a restore must reach before the cluster is consistent.
    pub stop_lsn: String,
    /// The segment that holds `start_lsn`.
    pub start_wal: String,
    /// The last segment the backup needs: the one before `stop_lsn`.
    pub stop_wal: String,
    /// When `pg_basebackup` started, RFC 3339 in UTC.
    pub start_time: String,
    /// When the store held the whole backup and its WAL, RFC 3339 in UTC.
    /// A restore to a time picks a backup that stopped before it.
    pub stop_time: String,
    /// The tar's size before zstd.
    pub plain_bytes: u64,
    /// The stored object's size.
    pub stored_bytes: u64,
    /// The SHA-256 of the stored object, in lower-case hex: a restore
    /// checks it before it decrypts (E10).
    pub sha256: String,
    /// `age` or `none`.
    pub encryption: String,
    /// The fingerprint of each `age` recipient (§3.6): the first 16 hex
    /// digits of the SHA-256 of its `age1…` text. Empty with `none`.
    pub recipients: Vec<String>,
}

impl BackupJson {
    /// [`Self::start_time`] as a time.
    pub fn started(&self) -> Option<SystemTime> {
        parse_time(&self.start_time)
    }

    /// [`Self::stop_time`] as a time.
    pub fn stopped(&self) -> Option<SystemTime> {
        parse_time(&self.stop_time)
    }

    /// The segment number of [`Self::start_lsn`]: WAL before it is not
    /// needed by this backup.
    pub fn start_segment(&self) -> Option<u64> {
        Lsn::parse(&self.start_lsn).map(Lsn::segment)
    }
}

/// `time` as RFC 3339 in UTC, to the second: `2026-12-06T02:00:00Z`.
pub fn format_time(time: SystemTime) -> String {
    DateTime::<Utc>::from(time).to_rfc3339_opts(SecondsFormat::Secs, true)
}

/// An RFC 3339 time.
pub fn parse_time(text: &str) -> Option<SystemTime> {
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(SystemTime::from)
}

/// A base backup's id: its start time in UTC, `20261206T020000Z`. Ids sort
/// in time order.
pub fn backup_id(time: SystemTime) -> String {
    DateTime::<Utc>::from(time)
        .format("%Y%m%dT%H%M%SZ")
        .to_string()
}

/// What a base backup reads: a command that writes a tar to stdout, with a
/// `backup_manifest` member. [`BaseSource::pg_basebackup`] in production; a
/// test gives any command.
#[derive(Clone)]
pub struct BaseSource {
    make: Arc<dyn Fn(&str) -> Command + Send + Sync>,
    /// The embedded server's `dir`, for `pg_basebackup` of that server.
    server: Option<std::path::PathBuf>,
}

impl std::fmt::Debug for BaseSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("BaseSource")
    }
}

impl BaseSource {
    /// `pg_basebackup` of the installed server, as the superuser, with
    /// [`pg_basebackup_args`].
    pub fn pg_basebackup(client: SuperuserClient) -> Self {
        let server = Some(client.dir().to_path_buf());
        Self {
            make: Arc::new(move |label| {
                let mut command = client.command("pg_basebackup");
                command.args(pg_basebackup_args(label));
                command
            }),
            server,
        }
    }

    /// Any command `make` builds for a label. It must write a tar stream to
    /// stdout whose last member is a `pg_basebackup` manifest, and exit 0.
    pub fn command(make: impl Fn(&str) -> Command + Send + Sync + 'static) -> Self {
        Self {
            make: Arc::new(make),
            server: None,
        }
    }

    /// The embedded server's `dir` for [`Self::pg_basebackup`]; `None` for
    /// [`Self::command`].
    pub fn server_dir(&self) -> Option<&std::path::Path> {
        self.server.as_deref()
    }
}

/// The arguments of §3.3 step 2: a tar to stdout, no WAL (the archive holds
/// it), a spread checkpoint, a manifest with SHA-256 checksums.
pub fn pg_basebackup_args(label: &str) -> Vec<String> {
    vec![
        "--format=tar".to_string(),
        "--pgdata=-".to_string(),
        "--wal-method=none".to_string(),
        "--checkpoint=spread".to_string(),
        "--manifest-checksums=SHA256".to_string(),
        format!("--label={label}"),
    ]
}

/// What a base backup needs, with the defaults of §3.3 and §8.1.
#[derive(Clone)]
pub struct BaseBackupConfig {
    /// The cluster's place in the store.
    pub chain: Chain,
    /// The server's timeline at the start: a chain with no base backup on
    /// it takes one at once (§3.5 step 8).
    pub timeline: u32,
    /// zstd and `age`, or zstd alone: the archiver's.
    pub encryption: Encryption,
    /// The tar stream.
    pub source: BaseSource,
    /// The server's version, for `backup.json`.
    pub postgres_version: String,
    /// `base_backup_every` (E13): 24 hours.
    pub every: Duration,
    /// `retain_days` and `retain_min` (E12).
    pub retention: Retention,
    /// The longest the source may send nothing before it is stopped: 30
    /// minutes. A spread checkpoint (up to 4.5 minutes with the defaults)
    /// and the wait for the last segment in the spool are its quiet times
    /// (§1.4, E38).
    pub stall_timeout: Duration,
    /// The longest the WAL range may take to reach the store after the tar
    /// is stored: 15 minutes, the default `max_archive_lag`.
    pub wal_wait: Duration,
    /// How often the scheduler reads the chain: one minute.
    pub check_every: Duration,
    /// How often the WAL wait looks for its segments: one second.
    pub poll: Duration,
    /// How long the scheduler waits after a failed base backup: 15
    /// minutes.
    pub retry_after: Duration,
    /// Where log lines go.
    pub log: Log,
    /// Reads the replication slots of the server the base backups read,
    /// for the `replicas` call of the tab and the replica series (§4.2).
    /// `None`: no server to ask, and no slots to show.
    pub replicas: Option<ReplicaSource>,
}

impl std::fmt::Debug for BaseBackupConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BaseBackupConfig")
            .field("chain", &self.chain)
            .field("timeline", &self.timeline)
            .field("encryption", &self.encryption)
            .field("postgres_version", &self.postgres_version)
            .field("every", &self.every)
            .field("retention", &self.retention)
            .field("stall_timeout", &self.stall_timeout)
            .field("wal_wait", &self.wal_wait)
            .field("check_every", &self.check_every)
            .field("poll", &self.poll)
            .field("retry_after", &self.retry_after)
            .field("replicas", &self.replicas.is_some())
            .finish_non_exhaustive()
    }
}

impl BaseBackupConfig {
    /// The defaults, for `chain` at `timeline`, `encryption` and `source`.
    pub fn new(chain: Chain, timeline: u32, encryption: Encryption, source: BaseSource) -> Self {
        Self {
            chain,
            timeline,
            encryption,
            source,
            postgres_version: brocanth_db::embedded::POSTGRES_VERSION.to_string(),
            every: Duration::from_secs(24 * 3600),
            retention: Retention::default(),
            stall_timeout: Duration::from_secs(30 * 60),
            wal_wait: Duration::from_secs(15 * 60),
            check_every: Duration::from_secs(60),
            poll: Duration::from_secs(1),
            retry_after: Duration::from_secs(15 * 60),
            log: Arc::new(|line: &str| eprintln!("{line}")),
            replicas: None,
        }
    }

    /// The config from `settings`, for `chain` at `timeline`.
    pub fn from_settings(
        settings: &BackupSettings,
        chain: Chain,
        timeline: u32,
        source: BaseSource,
    ) -> Self {
        let mut config = Self::new(chain, timeline, settings.encryption.clone(), source);
        config.every = settings.base_backup_every;
        config.retention = Retention {
            days: settings.retain_days,
            min: settings.retain_min,
        };
        config.wal_wait = settings.max_archive_lag;
        config
    }
}

/// One base backup of one chain, on demand. The scheduler
/// ([`crate::BaseBackups`]) drives one; `db-upgrade` (phase 6) runs one
/// before it changes anything.
pub struct BaseBackup {
    bucket: Arc<dyn Bucket>,
    config: BaseBackupConfig,
}

impl std::fmt::Debug for BaseBackup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BaseBackup")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl BaseBackup {
    /// A base backup of `config.chain` into `bucket`.
    pub fn new(bucket: Arc<dyn Bucket>, config: BaseBackupConfig) -> Self {
        Self { bucket, config }
    }

    /// The config.
    pub fn config(&self) -> &BaseBackupConfig {
        &self.config
    }

    /// Takes one base backup and waits for its WAL, on a runtime of its
    /// own: the tar, then `backup.json`. Retention does not run: see
    /// [`Self::retain`].
    ///
    /// # Errors
    ///
    /// [`BackupError`], with a `help:` line, when the source fails or
    /// stalls, the store refuses the tar, the manifest is missing or names
    /// another cluster, or the WAL range does not reach the store in
    /// [`BaseBackupConfig::wal_wait`]. No `backup.json` is written then.
    pub fn run(&self) -> Result<BackupJson, BackupError> {
        let (bucket, config) = (self.bucket.clone(), self.config.clone());
        on_own_runtime(move |runtime| {
            let (_keep, stop) = watch::channel(false);
            runtime.block_on(take(&bucket, &config, stop))
        })
    }

    /// Reads the chain and deletes what [`BaseBackupConfig::retention`]
    /// drops (E12), on a runtime of its own.
    ///
    /// # Errors
    ///
    /// [`BackupError::Io`] when the store cannot be listed or an object
    /// cannot be deleted.
    pub fn retain(&self) -> Result<crate::RetentionPlan, BackupError> {
        let (bucket, config) = (self.bucket.clone(), self.config.clone());
        on_own_runtime(move |runtime| {
            runtime.block_on(async {
                let listing = crate::ChainListing::read(&*bucket, &config.chain).await?;
                let plan = config.retention.plan(&listing, SystemTime::now(), None);
                plan.apply(&*bucket).await?;
                Ok(plan)
            })
        })
    }
}

/// Runs `work` on a new thread with a current-thread runtime: a caller may
/// be inside another runtime, where `block_on` panics.
pub(crate) fn on_own_runtime<F, T>(work: F) -> Result<T, BackupError>
where
    F: FnOnce(&tokio::runtime::Runtime) -> Result<T, BackupError> + Send + 'static,
    T: Send + 'static,
{
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| BackupError::Io {
                message: format!("could not make a runtime: {e}"),
                help: "check the process's thread limit".to_string(),
            })?;
        work(&runtime)
    })
    .join()
    .unwrap_or_else(|_| {
        Err(BackupError::Io {
            message: "the thread of the base backup panicked".to_string(),
            help: "read the panic message above; it names the cause".to_string(),
        })
    })
}

/// One base backup; a `true` on `stop` ends it, kills the child and drops
/// the put (a cloud multipart upload aborts).
pub(crate) async fn take(
    bucket: &Arc<dyn Bucket>,
    config: &BaseBackupConfig,
    mut stop: watch::Receiver<bool>,
) -> Result<BackupJson, BackupError> {
    let started = SystemTime::now();
    let id = backup_id(started);
    let label = format!("brocanth-{id}");
    let object = config.chain.base_object(&id, &config.encryption);

    let mut command = (config.source.make)(&label);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // A process group of its own, so a stop or a stall ends the source and
    // every process it starts. `sh -c` on Linux (dash) can fork its command
    // and not exec it; a kill of the shell alone leaves the child with the
    // stdout pipe, and the read waits until that child exits.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let program = command.get_program().to_string_lossy().into_owned();
    let mut child = command.spawn().map_err(|e| BackupError::Io {
        message: format!("could not start {program}: {e}"),
        help: "start the application once on this `dir`, so the binaries are installed".to_string(),
    })?;
    let stdout = child.stdout.take().expect("piped");
    let stderr = child.stderr.take().expect("piped");
    let child = Arc::new(Mutex::new(child));
    let errors = Arc::new(Mutex::new(String::new()));
    let reader = {
        let errors = errors.clone();
        std::thread::spawn(move || keep_tail(stderr, &errors))
    };
    let activity = Arc::new(Mutex::new(Instant::now()));
    let (tx, rx) = mpsc::channel(CHANNEL_DEPTH);
    let producer = {
        let (encryption, child, activity, errors) = (
            config.encryption.clone(),
            child.clone(),
            activity.clone(),
            errors.clone(),
        );
        let program = program.clone();
        std::thread::spawn(move || {
            let produced = produce(
                stdout,
                &encryption,
                &tx,
                &child,
                &activity,
                &errors,
                &program,
            );
            if let Err(e) = &produced {
                kill(&child);
                // The put fails, and stores nothing.
                let _ = tx.blocking_send(Err(StorageError::backend(e.to_string())));
            }
            produced
        })
    };

    let options = PutOptions::new()
        .with_content_type("application/octet-stream")
        .create_only();
    // Boxed by `async_trait`: a drop below ends the put, and with it the
    // channel the reader thread may wait on.
    let mut put = bucket.put(&object, Body::Stream(Box::pin(Chunks(rx))), options);
    let mut stalled = false;
    let put = loop {
        tokio::select! {
            put = &mut put => break put,
            _ = stop.wait_for(|s| *s) => {
                kill(&child);
                drop(put);
                let _ = producer.join();
                let _ = reader.join();
                return Err(BackupError::Stopped);
            }
            () = tokio::time::sleep(Duration::from_secs(1).min(config.stall_timeout)) => {
                let idle = activity.lock().unwrap_or_else(PoisonError::into_inner).elapsed();
                if !stalled && idle >= config.stall_timeout {
                    stalled = true;
                    kill(&child);
                }
            }
        }
    };
    if put.is_err() {
        kill(&child);
    }
    let produced = producer.join().unwrap_or_else(|_| {
        Err(BackupError::Io {
            message: "the thread that reads the base backup panicked".to_string(),
            help: "read the panic message above; it names the cause".to_string(),
        })
    });
    let _ = reader.join();
    if stalled {
        return Err(BackupError::Io {
            message: format!(
                "{program} sent nothing for {}s, and was stopped",
                config.stall_timeout.as_secs()
            ),
            help: "a base backup waits for its last WAL segment in the spool: check that \
                   <dir>/wal-spool is writable and the volume has room; the next base backup \
                   starts after the retry delay"
                .to_string(),
        });
    }
    let produced = produced?;
    put.map_err(|e| BackupError::Io {
        message: format!("the store refused the base backup {object}: {e}"),
        help: "check the store and its credentials; nothing is a backup without its \
               backup.json, and the next run deletes this directory"
            .to_string(),
    })?;

    let manifest = Manifest::parse(&produced.manifest)?;
    if config.chain.system_identifier() != Some(manifest.system_identifier) {
        return Err(BackupError::Io {
            message: format!(
                "the base backup is of the cluster {}, and the chain is {}",
                manifest.system_identifier,
                config.chain.root()
            ),
            help: "the source is another cluster's: build the chain from this server's \
                   identity (`EmbeddedPostgres::cluster`)"
                .to_string(),
        });
    }
    let (first, last) = (manifest.start.segment(), manifest.stop.prev_segment());
    wait_for_wal(bucket, config, manifest.timeline, first, last, &mut stop).await?;

    let json = BackupJson {
        format: BACKUP_JSON_FORMAT,
        id: id.clone(),
        label,
        object: object
            .as_str()
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .to_string(),
        postgres_version: config.postgres_version.clone(),
        system_identifier: manifest.system_identifier.to_string(),
        timeline: manifest.timeline,
        start_lsn: manifest.start.to_string(),
        stop_lsn: manifest.stop.to_string(),
        start_wal: segment_name(manifest.timeline, first),
        stop_wal: segment_name(manifest.timeline, last),
        start_time: format_time(started),
        stop_time: format_time(SystemTime::now()),
        plain_bytes: produced.plain_bytes,
        stored_bytes: produced.stored_bytes,
        sha256: produced.sha256,
        encryption: config.encryption.name().to_string(),
        recipients: config.encryption.fingerprints(),
    };
    let body = serde_json::to_vec_pretty(&json).expect("plain data serialises");
    bucket
        .put(
            &config.chain.backup_json(&id),
            body.into(),
            PutOptions::new()
                .with_content_type("application/json")
                .create_only(),
        )
        .await
        .map_err(|e| BackupError::Io {
            message: format!("could not write {}: {e}", config.chain.backup_json(&id)),
            help: "check the store and its credentials; the next run deletes this directory"
                .to_string(),
        })?;
    Ok(json)
}

/// Waits until the store holds every segment from `first` to `last` on
/// `timeline` (E6).
async fn wait_for_wal(
    bucket: &Arc<dyn Bucket>,
    config: &BaseBackupConfig,
    timeline: u32,
    first: u64,
    last: u64,
    stop: &mut watch::Receiver<bool>,
) -> Result<(), BackupError> {
    let deadline = Instant::now() + config.wal_wait;
    let mut next = first;
    while next <= last {
        let name = segment_name(timeline, next);
        let object = config.chain.wal_object(
            &crate::WalName::parse(&name).expect("a segment name parses"),
            &config.encryption,
        );
        if bucket.head(&object).await.is_ok() {
            next += 1;
            continue;
        }
        if Instant::now() >= deadline {
            return Err(BackupError::Io {
                message: format!(
                    "the WAL segment {name}, which the base backup needs, did not reach the \
                     store in {}s",
                    config.wal_wait.as_secs()
                ),
                help: "check that the archiver runs and the store takes WAL (its status and \
                       log); no backup.json is written, and the next run deletes this directory"
                    .to_string(),
            });
        }
        tokio::select! {
            () = tokio::time::sleep(config.poll) => {}
            _ = stop.wait_for(|s| *s) => return Err(BackupError::Stopped),
        }
    }
    Ok(())
}

/// What the reader thread made of the stream.
struct Produced {
    plain_bytes: u64,
    stored_bytes: u64,
    sha256: String,
    manifest: Vec<u8>,
}

/// Reads the source to its end: each chunk to the tar reader and through
/// the sealer into the channel. Then checks the exit status and the
/// manifest before it ends the stream: a failed source stores nothing.
fn produce(
    mut stdout: impl Read,
    encryption: &Encryption,
    tx: &mpsc::Sender<Result<Bytes, StorageError>>,
    child: &Mutex<Child>,
    activity: &Mutex<Instant>,
    errors: &Mutex<String>,
    program: &str,
) -> Result<Produced, BackupError> {
    let sink = ChunkSink::new(tx.clone());
    let mut sealer = Sealer::new(encryption, sink)?;
    let mut tar = TarReader::default();
    let mut plain_bytes = 0u64;
    let mut buffer = vec![0u8; 256 << 10];
    let sent = |e: std::io::Error| BackupError::Io {
        message: format!("could not send the base backup to the store: {e}"),
        help: "check the store and its credentials".to_string(),
    };
    loop {
        let read = match stdout.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => {
                return Err(BackupError::Io {
                    message: format!("could not read {program}'s output: {e}"),
                    help: "the base backup stopped; the next run tries again".to_string(),
                })
            }
        };
        *activity.lock().unwrap_or_else(PoisonError::into_inner) = Instant::now();
        plain_bytes += read as u64;
        tar.feed(&buffer[..read])?;
        sealer.write_all(&buffer[..read]).map_err(sent)?;
    }
    let status = loop {
        let waited = child
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .try_wait();
        match waited {
            Ok(Some(status)) => break status,
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => {
                return Err(BackupError::Io {
                    message: format!("could not wait for {program}: {e}"),
                    help: "the base backup stopped; the next run tries again".to_string(),
                })
            }
        }
    };
    if !status.success() {
        // The thread that reads stderr ends with the child.
        std::thread::sleep(Duration::from_millis(50));
        let said = errors
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        return Err(BackupError::Io {
            message: format!("{program} failed ({status}): {}", said.trim()),
            help: format!(
                "{program} failed with the message above; no backup.json is written, and the \
                 next run deletes the directory"
            ),
        });
    }
    let Some(manifest) = tar.manifest else {
        return Err(BackupError::Io {
            message: format!("{program}'s tar stream has no `{MANIFEST}` member"),
            help: "the source must be pg_basebackup with --format=tar --pgdata=- and a manifest \
                   (no --no-manifest)"
                .to_string(),
        });
    };
    let sink = sealer.finish().map_err(sent)?;
    let (stored_bytes, sha256) = sink.finish().map_err(sent)?;
    Ok(Produced {
        plain_bytes,
        stored_bytes,
        sha256,
        manifest,
    })
}

/// Ends the source's process group: a SIGTERM, then a SIGKILL to what is
/// left after [`KILL_GRACE`]. With the group gone, no process holds the
/// write end of stdout or stderr, and the reads get their end of file.
#[cfg(unix)]
fn kill(child: &Mutex<Child>) {
    let mut child = child.lock().unwrap_or_else(PoisonError::into_inner);
    // The group id is the leader's pid (`process_group(0)`). No new process
    // takes that id while one member of the group lives, so a signal goes
    // to the source's group and no other.
    let Ok(group) = libc::pid_t::try_from(child.id()) else {
        let _ = child.kill();
        return;
    };
    // SAFETY: `killpg` reads no memory; a bad or empty group gives ESRCH.
    let signal = |signal| unsafe { libc::killpg(group, signal) } == 0;
    if !signal(libc::SIGTERM) {
        return;
    }
    let deadline = Instant::now() + KILL_GRACE;
    while Instant::now() < deadline {
        // Reap the leader: a zombie leader keeps its group alive for
        // `killpg`. `Child` keeps the status for the producer's `try_wait`.
        let _ = child.try_wait();
        if !signal(0) {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    signal(libc::SIGKILL);
}

#[cfg(not(unix))]
fn kill(child: &Mutex<Child>) {
    let mut child = child.lock().unwrap_or_else(PoisonError::into_inner);
    let _ = child.kill();
}

/// Keeps the last 8 KiB the child writes to stderr, for the error.
fn keep_tail(mut stderr: impl Read, into: &Mutex<String>) {
    let mut buffer = [0u8; 4096];
    while let Ok(read) = stderr.read(&mut buffer) {
        if read == 0 {
            break;
        }
        let mut text = into.lock().unwrap_or_else(PoisonError::into_inner);
        text.push_str(&String::from_utf8_lossy(&buffer[..read]));
        if text.len() > 8192 {
            let cut = text.len() - 8192;
            let cut = (cut..text.len())
                .find(|i| text.is_char_boundary(*i))
                .unwrap_or(cut);
            text.drain(..cut);
        }
    }
}

/// The sealer's sink: [`CHUNK`]-sized pieces into the channel, counted and
/// hashed on the way.
struct ChunkSink {
    tx: mpsc::Sender<Result<Bytes, StorageError>>,
    buffer: Vec<u8>,
    hash: Sha256,
    bytes: u64,
}

impl ChunkSink {
    fn new(tx: mpsc::Sender<Result<Bytes, StorageError>>) -> Self {
        Self {
            tx,
            buffer: Vec::with_capacity(CHUNK),
            hash: Sha256::new(),
            bytes: 0,
        }
    }

    fn send(&mut self) -> std::io::Result<()> {
        if self.buffer.is_empty() {
            return Ok(());
        }
        let chunk = std::mem::replace(&mut self.buffer, Vec::with_capacity(CHUNK));
        self.hash.update(&chunk);
        self.bytes += chunk.len() as u64;
        self.tx
            .blocking_send(Ok(Bytes::from(chunk)))
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::BrokenPipe, "the put ended"))
    }

    /// Sends the rest. The size and the SHA-256 of what was sent.
    fn finish(mut self) -> std::io::Result<(u64, String)> {
        self.send()?;
        let hash = self
            .hash
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        Ok((self.bytes, hash))
    }
}

impl Write for ChunkSink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.buffer.extend_from_slice(buf);
        if self.buffer.len() >= CHUNK {
            self.send()?;
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The receiving end of the channel, as the put's body.
struct Chunks(mpsc::Receiver<Result<Bytes, StorageError>>);

impl futures_core::Stream for Chunks {
    type Item = Result<Bytes, StorageError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.0.poll_recv(cx)
    }
}

/// A tar reader that sees the stream once and keeps one member, the
/// manifest. Each header's checksum is checked: a stream that is not a tar
/// fails at its first block.
#[derive(Default)]
struct TarReader {
    header: Vec<u8>,
    /// Bytes of the current member's data and padding still to skip.
    skip: u64,
    /// The manifest being read, and how many of its bytes are still due.
    capture: Option<(Vec<u8>, u64)>,
    manifest: Option<Vec<u8>>,
}

impl TarReader {
    fn feed(&mut self, mut bytes: &[u8]) -> Result<(), BackupError> {
        while !bytes.is_empty() {
            if let Some((data, due)) = &mut self.capture {
                let take = (*due).min(bytes.len() as u64) as usize;
                data.extend_from_slice(&bytes[..take]);
                *due -= take as u64;
                bytes = &bytes[take..];
                if *due == 0 {
                    let (data, _) = self.capture.take().expect("set");
                    self.manifest = Some(data);
                }
                continue;
            }
            if self.skip > 0 {
                let take = self.skip.min(bytes.len() as u64);
                self.skip -= take;
                bytes = &bytes[take as usize..];
                continue;
            }
            let take = (512 - self.header.len()).min(bytes.len());
            self.header.extend_from_slice(&bytes[..take]);
            bytes = &bytes[take..];
            if self.header.len() == 512 {
                let header = std::mem::take(&mut self.header);
                self.header_done(&header)?;
            }
        }
        Ok(())
    }

    fn header_done(&mut self, header: &[u8]) -> Result<(), BackupError> {
        // The end of the archive: two zero blocks.
        if header.iter().all(|b| *b == 0) {
            return Ok(());
        }
        let not_tar = |what: &str| BackupError::Io {
            message: format!("the base backup stream is not a tar: {what}"),
            help: "the source must be pg_basebackup with --format=tar --pgdata=-".to_string(),
        };
        let stored = octal(&header[148..156]).ok_or_else(|| not_tar("no header checksum"))?;
        let sum: u64 = header
            .iter()
            .enumerate()
            .map(|(i, b)| {
                if (148..156).contains(&i) {
                    32
                } else {
                    u64::from(*b)
                }
            })
            .sum();
        if sum != stored {
            return Err(not_tar("a header checksum does not match"));
        }
        let size = if header[124] & 0x80 != 0 {
            // GNU base-256 for a member past 8 GiB.
            header[125..136]
                .iter()
                .fold(0u64, |n, b| (n << 8) | u64::from(*b))
        } else {
            octal(&header[124..136]).ok_or_else(|| not_tar("a size is not a number"))?
        };
        let name = text(&header[..100]);
        let regular = matches!(header[156], b'0' | 0);
        if regular && name == MANIFEST {
            if size > MANIFEST_MAX as u64 {
                return Err(BackupError::Io {
                    message: format!("the backup manifest is {size} bytes"),
                    help: format!("a manifest over {MANIFEST_MAX} bytes is refused"),
                });
            }
            self.capture = Some((Vec::with_capacity(size as usize), size));
            if size == 0 {
                self.capture = None;
                self.manifest = Some(Vec::new());
            }
            self.skip = padding(size);
        } else {
            self.skip = size + padding(size);
        }
        Ok(())
    }
}

/// The zeros after a member's data, to the next 512-byte block.
fn padding(size: u64) -> u64 {
    (512 - size % 512) % 512
}

/// A tar number field: octal digits, maybe spaces and NULs around them.
fn octal(field: &[u8]) -> Option<u64> {
    let text = text(field);
    let text = text.trim();
    if text.is_empty() {
        return Some(0);
    }
    u64::from_str_radix(text, 8).ok()
}

/// A NUL-ended field as text.
fn text(field: &[u8]) -> String {
    let end = field.iter().position(|b| *b == 0).unwrap_or(field.len());
    String::from_utf8_lossy(&field[..end]).into_owned()
}

/// The parts of a `backup_manifest` (version 2) a chain needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Manifest {
    /// `System-Identifier`.
    pub system_identifier: u64,
    /// The `Timeline` of the first `WAL-Ranges` entry: the one the backup
    /// started on.
    pub timeline: u32,
    /// Its `Start-LSN`.
    pub start: Lsn,
    /// The `End-LSN` of the last entry.
    pub stop: Lsn,
}

impl Manifest {
    /// Reads a manifest's JSON.
    ///
    /// # Errors
    ///
    /// [`BackupError::Io`] when it is not JSON or lacks a field.
    pub fn parse(bytes: &[u8]) -> Result<Self, BackupError> {
        #[derive(Deserialize)]
        struct Raw {
            #[serde(rename = "System-Identifier")]
            system_identifier: u64,
            #[serde(rename = "WAL-Ranges")]
            wal_ranges: Vec<Range>,
        }
        #[derive(Deserialize)]
        struct Range {
            #[serde(rename = "Timeline")]
            timeline: u32,
            #[serde(rename = "Start-LSN")]
            start: String,
            #[serde(rename = "End-LSN")]
            end: String,
        }
        let bad = |what: String| BackupError::Io {
            message: format!("the backup manifest cannot be read: {what}"),
            help: "the source must be pg_basebackup of Postgres 13 or later, with a manifest"
                .to_string(),
        };
        let raw: Raw = serde_json::from_slice(bytes).map_err(|e| bad(e.to_string()))?;
        // pg_basebackup lists the ranges newest timeline first.
        let (Some(first), Some(last)) = (raw.wal_ranges.last(), raw.wal_ranges.first()) else {
            return Err(bad("no WAL-Ranges".to_string()));
        };
        let lsn = |text: &str| Lsn::parse(text).ok_or_else(|| bad(format!("the LSN {text}")));
        Ok(Self {
            system_identifier: raw.system_identifier,
            timeline: first.timeline,
            start: lsn(&first.start)?,
            stop: lsn(&last.end)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_id_and_a_time_read_back() {
        let time = SystemTime::UNIX_EPOCH + Duration::from_secs(1_796_522_400);
        assert_eq!(backup_id(time), "20261206T020000Z");
        assert_eq!(format_time(time), "2026-12-06T02:00:00Z");
        assert_eq!(parse_time("2026-12-06T02:00:00Z"), Some(time));
        assert_eq!(parse_time("yesterday"), None);
    }

    #[test]
    fn the_manifest_gives_the_cluster_and_the_wal_range() {
        let json = br#"{ "PostgreSQL-Backup-Manifest-Version": 2,
            "System-Identifier": 7441892203011542817,
            "Files": [],
            "WAL-Ranges": [
                { "Timeline": 2, "Start-LSN": "0/5000000", "End-LSN": "0/6000100" },
                { "Timeline": 1, "Start-LSN": "0/4A000060", "End-LSN": "0/5000000" }
            ],
            "Manifest-Checksum": "00" }"#;
        let manifest = Manifest::parse(json).expect("a manifest");
        assert_eq!(manifest.system_identifier, 7_441_892_203_011_542_817);
        assert_eq!(manifest.timeline, 1);
        assert_eq!(manifest.start, Lsn::parse("0/4A000060").unwrap());
        assert_eq!(manifest.stop, Lsn::parse("0/6000100").unwrap());
        for bad in [
            &b"{}"[..],
            b"not json",
            br#"{"System-Identifier": 1, "WAL-Ranges": []}"#,
        ] {
            let error = Manifest::parse(bad).expect_err("refused").to_string();
            assert!(error.contains("help: "), "{error}");
        }
    }

    #[test]
    fn the_arguments_stream_a_tar_without_wal() {
        let args = pg_basebackup_args("brocanth-20261206T020000Z");
        for expected in [
            "--format=tar",
            "--pgdata=-",
            "--wal-method=none",
            "--checkpoint=spread",
            "--manifest-checksums=SHA256",
            "--label=brocanth-20261206T020000Z",
        ] {
            assert!(args.iter().any(|a| a == expected), "{expected}: {args:?}");
        }
    }
}
