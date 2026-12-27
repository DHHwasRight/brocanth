//! An archive-fed standby (`docs/embedded-postgres-operations.md` §4.1,
//! phase 7): another instance that replays the primary's WAL from the
//! store, serves nothing, and is promoted by hand (`db-promote`).
//!
//! 1. [`clone_standby`], at the first start on an empty `dir`: the newest
//!    base backup unpacked into `data/`, every WAL file to the end of the
//!    stored run in `restore-wal/`, and `data/standby.signal` (E80). The
//!    server then starts as a standby (`brocanth_db::embedded`, E78).
//! 2. [`Standby`], a task of the serving process: each
//!    [`StandbyConfig::poll`] it lists the chain's `wal/` folder and
//!    downloads each new file into `restore-wal/`, where `restore_command`
//!    copies it from; it deletes the files the server no longer needs
//!    (E81). When the server is promoted (Postgres removes
//!    `standby.signal`), it stops and calls [`StandbyConfig::on_promote`].
//!
//! The standby needs the `age` identity, to decrypt: it holds a full copy
//! of the data, so it is as trusted as the primary (§4.1).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

use brocanth_db::embedded::replication::{
    clone_from_primary, remove_passfile, slot_name, write_passfile,
};
use brocanth_db::embedded::{
    check_standby_passwords, cluster_identity, cluster_role, install_binaries, lock_stopped,
    ClusterRole, EmbeddedConfig, StreamingStandby, DATA_RESTORE, POSTGRES_VERSION, RECOVER_SWAP,
    RESTORE_WAL, STANDBY_SIGNAL,
};
use brocanth_storage::Bucket;
use tokio::sync::watch;

use crate::archiver::Log;
use crate::base::{on_own_runtime, BackupJson};
use crate::chain::{Chain, WalKind, WalName};
use crate::error::BackupError;
use crate::listing::{list_wal, read_chains, StoredWal};
use crate::recover::{absolute, fetch_wal_file, io, major, make_private_dir, Restore, BASE_PART};
use crate::server::control;
use crate::target::{choose_chain, plan_restore, RecoveryTarget};

/// How far past the oldest file the server still needs the prefetch reads
/// ahead: 256 segments, 4 GiB. A standby far behind then fills its volume
/// no faster than it replays.
pub const PREFETCH_AHEAD: u64 = 256;

/// What [`clone_standby`] needs.
#[derive(Clone)]
pub struct CloneConfig {
    /// The embedded server's config: `dir`, the archive to install from, and
    /// the passwords, which must be the primary's (E79).
    pub embedded: EmbeddedConfig,
    /// `prefix` under [db_embedded_backup].
    pub prefix: String,
    /// The `age` identities; empty for a chain stored with `none`.
    pub identities: Vec<age::x25519::Identity>,
    /// The cluster to follow, when the store holds several chains.
    pub system_identifier: Option<u64>,
    /// Where progress lines go.
    pub log: Log,
}

impl std::fmt::Debug for CloneConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CloneConfig")
            .field("embedded", &self.embedded)
            .field("prefix", &self.prefix)
            .field("identities", &self.identities.len())
            .field("system_identifier", &self.system_identifier)
            .finish_non_exhaustive()
    }
}

impl CloneConfig {
    /// The defaults, for `embedded`, `prefix` and `identities`.
    pub fn new(
        embedded: EmbeddedConfig,
        prefix: impl Into<String>,
        identities: Vec<age::x25519::Identity>,
    ) -> Self {
        Self {
            embedded,
            prefix: prefix.into(),
            identities,
            system_identifier: None,
            log: Arc::new(|line: &str| eprintln!("{line}")),
        }
    }
}

/// What [`clone_standby`] did.
#[derive(Debug, Clone)]
pub struct Cloned {
    /// `<dir>/data`, the standby's cluster.
    pub data: PathBuf,
    /// The chain it follows.
    pub chain: String,
    /// The base backup it came from.
    pub base: BackupJson,
    /// The WAL files downloaded with it.
    pub wal_files: usize,
    /// The last of them.
    pub last_segment: String,
    /// The time the clone took.
    pub took: Duration,
}

impl Cloned {
    /// The text the start logs.
    pub fn render(&self) -> String {
        format!(
            "db_embedded_replica: cloned {} from the base backup {} (timeline {}) and {} WAL \
             file(s) to {}, in {:.1} s: {} starts as a standby",
            self.chain,
            self.base.id,
            self.base.timeline,
            self.wal_files,
            self.last_segment,
            self.took.as_secs_f64(),
            self.data.display()
        )
    }
}

/// The first start of a standby: when `config.embedded.dir` holds no
/// cluster, the newest base backup of the chain and every WAL file to the
/// end of the stored run, with `data/standby.signal`, on a runtime of its
/// own. `Ok(None)` when `dir` holds a cluster already: a later start
/// follows from where it stopped.
///
/// The server must not run: it holds `setup.lock` and `users.lock` from
/// its start to its last rename. A failure deletes what it made; the next
/// start clones again.
///
/// # Errors
///
/// [`BackupError`], with a `help:` line, when the passwords are not the
/// primary's ([`check_standby_passwords`]), the store holds no chain or
/// several, the chain has no complete base backup or a gap, no identity
/// opens it, or an object does not match its hash.
pub fn clone_standby(
    bucket: Arc<dyn Bucket>,
    config: &CloneConfig,
) -> Result<Option<Cloned>, BackupError> {
    let config = config.clone();
    on_own_runtime(move |runtime| run_clone(runtime, &*bucket, &config))
}

fn run_clone(
    runtime: &tokio::runtime::Runtime,
    bucket: &dyn Bucket,
    config: &CloneConfig,
) -> Result<Option<Cloned>, BackupError> {
    let began = Instant::now();
    let dir = absolute(&config.embedded.dir)?;
    if cluster_role(&dir) != ClusterRole::Empty {
        return Ok(None);
    }
    check_standby_passwords(&config.embedded)?;
    let _lock = lock_stopped(&dir)?;
    if dir.join(RECOVER_SWAP).exists() {
        return Err(BackupError::config(
            format!(
                "{} exists: a db-recover stopped during its swap",
                dir.join(RECOVER_SWAP).display()
            ),
            "run `db-recover --resume` first, or delete the directory for a new standby",
        ));
    }
    let made = Made(dir.clone());
    made.clean()?;
    let bin = install_binaries(&config.embedded)?;
    let chains = runtime.block_on(read_chains(bucket, &config.prefix))?;
    let listing = choose_chain(chains, major(), config.system_identifier, None)?;
    let plan = plan_restore(&listing, &RecoveryTarget::Latest, None, SystemTime::now())?;
    (config.log)(&format!(
        "db_embedded_replica: cloning {} from the base backup {} and {} WAL file(s)",
        listing.chain.root(),
        plan.base.id,
        plan.wal.len()
    ));
    let restore = Restore {
        bucket,
        root: &dir,
        bin: &bin,
        identities: &config.identities,
        log: &config.log,
    };
    restore.fetch(runtime, &listing.chain, &plan)?;
    let restored = dir.join(DATA_RESTORE);
    let signal = restored.join(STANDBY_SIGNAL);
    std::fs::write(&signal, "").map_err(|e| io(&signal, &e))?;
    let data = dir.join("data");
    std::fs::rename(&restored, &data).map_err(|e| io(&data, &e))?;
    sync_dir(&dir)?;
    // `restore-wal/` stays: the server replays from it.
    std::mem::forget(made);
    let _ = std::fs::remove_file(dir.join(BASE_PART));
    Ok(Some(Cloned {
        data,
        chain: listing.chain.root().to_string(),
        base: plan.base,
        wal_files: plan.wal.len(),
        last_segment: plan.last_segment,
        took: began.elapsed(),
    }))
}

/// What [`clone_from_primary_standby`] did.
#[derive(Debug, Clone)]
pub struct StreamCloned {
    /// `<dir>/data`, the standby's cluster.
    pub data: PathBuf,
    /// The primary's replication address.
    pub primary: String,
    /// The slot made on the primary.
    pub slot: String,
    /// The time the clone took.
    pub took: Duration,
}

impl StreamCloned {
    /// The text the start logs.
    pub fn render(&self) -> String {
        format!(
            "db_embedded_replica: cloned the primary {} over TLS with the slot {}, in {:.1} s: \
             {} starts as a standby that streams, and reads the store when the primary does \
             not answer",
            self.primary,
            self.slot,
            self.took.as_secs_f64(),
            self.data.display()
        )
    }
}

/// The first start of a streaming standby (§4.2): when `config.embedded.dir`
/// holds no cluster, a base backup of the primary over TLS
/// (`pg_basebackup --create-slot`, the WAL streamed beside it), with
/// `data/standby.signal`. `Ok(None)` when `dir` holds a cluster already.
///
/// The same rules as [`clone_standby`]: the primary's passwords, the server
/// stopped, a failure deletes what it made. The caller falls back to
/// [`clone_standby`] when the primary does not answer: the store is the
/// standby's second source.
///
/// # Errors
///
/// [`BackupError`], with a `help:` line, when the passwords are not the
/// primary's, or `pg_basebackup` fails: the primary does not answer,
/// refuses the role or the certificate, or another standby holds the slot.
pub fn clone_from_primary_standby(
    config: &CloneConfig,
    stream: &StreamingStandby,
) -> Result<Option<StreamCloned>, BackupError> {
    let began = Instant::now();
    let dir = absolute(&config.embedded.dir)?;
    if cluster_role(&dir) != ClusterRole::Empty {
        return Ok(None);
    }
    check_standby_passwords(&config.embedded)?;
    stream.check()?;
    let _lock = lock_stopped(&dir)?;
    if dir.join(RECOVER_SWAP).exists() {
        return Err(BackupError::config(
            format!(
                "{} exists: a db-recover stopped during its swap",
                dir.join(RECOVER_SWAP).display()
            ),
            "run `db-recover --resume` first, or delete the directory for a new standby",
        ));
    }
    let made = Made(dir.clone());
    made.clean()?;
    install_binaries(&config.embedded)?;
    write_passfile(&dir, &stream.password)?;
    (config.log)(&format!(
        "db_embedded_replica: cloning the primary {} over TLS",
        stream.primary
    ));
    let restored = dir.join(DATA_RESTORE);
    let cloned = clone_from_primary(&dir, &restored, stream);
    // The start writes it again; no copy of the secret between the two.
    remove_passfile(&dir);
    cloned?;
    let signal = restored.join(STANDBY_SIGNAL);
    std::fs::write(&signal, "").map_err(|e| io(&signal, &e))?;
    let data = dir.join("data");
    std::fs::rename(&restored, &data).map_err(|e| io(&data, &e))?;
    sync_dir(&dir)?;
    // `restore-wal/` is the prefetch's: it fills it from the store.
    drop(made);
    Ok(Some(StreamCloned {
        data,
        primary: stream.primary.clone(),
        slot: slot_name(&stream.name)?,
        took: began.elapsed(),
    }))
}

/// What a clone makes before its rename, deleted on a failure.
struct Made(PathBuf);

impl Made {
    fn clean(&self) -> Result<(), BackupError> {
        for name in [RESTORE_WAL, BASE_PART, DATA_RESTORE] {
            let path = self.0.join(name);
            let removed = if path.is_dir() {
                std::fs::remove_dir_all(&path)
            } else {
                std::fs::remove_file(&path)
            };
            match removed {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(io(&path, &e)),
            }
        }
        Ok(())
    }
}

impl Drop for Made {
    fn drop(&mut self) {
        let _ = self.clean();
    }
}

fn sync_dir(dir: &Path) -> Result<(), BackupError> {
    std::fs::File::open(dir)
        .and_then(|d| d.sync_all())
        .map_err(|e| io(dir, &e))
}

/// The files a prefetch pass downloads, in archive order: every history
/// file not in `present`, and every segment from `floor` (the oldest the
/// server still needs) up to [`PREFETCH_AHEAD`] segments past it, not in
/// `present`. A `.partial` file and a backup label are never asked for.
/// With no floor (the server's oldest file is not known yet), every
/// segment.
pub fn prefetch_plan<'a>(
    stored: &'a [StoredWal],
    floor: Option<u64>,
    present: &BTreeSet<String>,
) -> Vec<&'a StoredWal> {
    stored
        .iter()
        .filter(|file| !present.contains(file.name.as_str()))
        .filter(|file| match file.name.kind() {
            WalKind::History => true,
            WalKind::Segment => match (floor, file.name.segment()) {
                (Some(floor), Some(segment)) => {
                    segment >= floor && segment < floor + PREFETCH_AHEAD
                }
                (None, _) => true,
                (Some(_), None) => false,
            },
            WalKind::Partial | WalKind::Backup => false,
        })
        .collect()
}

/// The segments of `local` (file names in `restore-wal/`) before `floor`:
/// a restart of the server replays from `floor` on, so it never asks for
/// them again. History files stay.
pub fn below_floor(local: &BTreeSet<String>, floor: u64) -> Vec<String> {
    local
        .iter()
        .filter(|name| {
            WalName::parse(name).is_some_and(|wal| {
                wal.kind() == WalKind::Segment && wal.segment().is_some_and(|s| s < floor)
            })
        })
        .cloned()
        .collect()
}

/// The WAL file names in `dir` (no temporary file).
fn local_files(dir: &Path) -> BTreeSet<String> {
    std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .filter_map(|e| e.file_name().to_str().map(str::to_string))
                .filter(|name| WalName::parse(name).is_some())
                .collect()
        })
        .unwrap_or_default()
}

/// Called once when the standby finds itself promoted.
pub type OnPromote = Arc<dyn Fn() + Send + Sync>;

/// What a [`Standby`] needs.
#[derive(Clone)]
pub struct StandbyConfig {
    /// The chain it follows: the cluster's system identifier.
    pub chain: Chain,
    /// The embedded server's `dir`: `data/`, `restore-wal/` and the
    /// binaries under it.
    pub dir: PathBuf,
    /// The `age` identities; empty for a chain stored with `none`.
    pub identities: Vec<age::x25519::Identity>,
    /// How often it lists the store: 5 s, the pace at which Postgres asks
    /// again for a missing file.
    pub poll: Duration,
    /// Where its lines go.
    pub log: Log,
    /// Called once, from its thread, when the server is promoted.
    pub on_promote: Option<OnPromote>,
}

impl std::fmt::Debug for StandbyConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StandbyConfig")
            .field("chain", &self.chain)
            .field("dir", &self.dir)
            .field("identities", &self.identities.len())
            .field("poll", &self.poll)
            .finish_non_exhaustive()
    }
}

impl StandbyConfig {
    /// The defaults for the cluster under `dir`, in the chain under
    /// `prefix`.
    ///
    /// # Errors
    ///
    /// [`BackupError::Embedded`] when `pg_controldata` cannot read the
    /// cluster, [`BackupError::Config`] when the prefix makes no store path.
    pub fn new(
        dir: &Path,
        prefix: &str,
        identities: Vec<age::x25519::Identity>,
    ) -> Result<Self, BackupError> {
        let dir = absolute(dir)?;
        let chain = Chain::new(prefix, &cluster_identity(&dir)?)?;
        Ok(Self {
            chain,
            dir,
            identities,
            poll: Duration::from_secs(5),
            log: Arc::new(|line: &str| eprintln!("{line}")),
            on_promote: None,
        })
    }

    fn bin(&self) -> PathBuf {
        self.dir.join("server").join(POSTGRES_VERSION).join("bin")
    }
}

/// Where a [`Standby`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StandbyState {
    /// It follows the chain.
    Following,
    /// The server was promoted: it takes writes, and the task ended.
    Promoted,
    /// Stopped.
    Stopped,
}

/// A snapshot of a [`Standby`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StandbyStatus {
    /// Where it is.
    pub state: StandbyState,
    /// The files downloaded since the start.
    pub fetched: u64,
    /// The last file downloaded.
    pub last_fetched: Option<String>,
    /// The newest segment the store holds, at the last listing.
    pub newest_stored: Option<String>,
    /// The oldest segment the server still needs.
    pub floor: Option<String>,
    /// The passes that failed since the start.
    pub failures: u64,
    /// The last failure, until a pass works.
    pub last_error: Option<String>,
}

impl Default for StandbyStatus {
    fn default() -> Self {
        Self {
            state: StandbyState::Following,
            fetched: 0,
            last_fetched: None,
            newest_stored: None,
            floor: None,
            failures: 0,
            last_error: None,
        }
    }
}

/// One prefetch pass, as a [`Standby`] and `db-promote` run it.
pub(crate) struct Prefetch<'a> {
    pub(crate) bucket: &'a dyn Bucket,
    pub(crate) config: &'a StandbyConfig,
}

/// What one pass found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct PassReport {
    /// The files it downloaded.
    pub(crate) fetched: Vec<String>,
    /// The newest segment the store holds.
    pub(crate) newest_stored: Option<WalName>,
    /// The oldest segment the server still needs.
    pub(crate) floor: Option<String>,
}

impl Prefetch<'_> {
    /// Lists the chain, downloads what the server needs next, and deletes
    /// what it no longer needs.
    pub(crate) async fn pass(&self) -> Result<PassReport, BackupError> {
        let restore = self.config.dir.join(RESTORE_WAL);
        make_private_dir(&restore)?;
        let floor_name = control(&self.config.bin(), &self.config.dir.join("data"))?.redo_wal;
        let floor = floor_name
            .as_deref()
            .and_then(WalName::parse)
            .and_then(|name| name.segment());
        let stored = list_wal(self.bucket, &self.config.chain).await?;
        let mut present = local_files(&restore);
        let mut fetched = Vec::new();
        for file in prefetch_plan(&stored, floor, &present) {
            fetch_wal_file(self.bucket, file, &self.config.identities, &restore).await?;
            fetched.push(file.name.as_str().to_string());
        }
        present.extend(fetched.iter().cloned());
        if let Some(floor) = floor {
            for name in below_floor(&present, floor) {
                let _ = std::fs::remove_file(restore.join(name));
            }
        }
        Ok(PassReport {
            fetched,
            newest_stored: stored
                .iter()
                .rev()
                .find(|f| f.name.kind() == WalKind::Segment)
                .map(|f| f.name.clone()),
            floor: floor_name,
        })
    }
}

/// The prefetch task of a standby, on a thread of its own with its own
/// runtime. Start it after the server; stop it before the server stops.
pub struct Standby {
    status: Arc<Mutex<StandbyStatus>>,
    stop: watch::Sender<bool>,
    thread: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for Standby {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Standby")
            .field("status", &self.status())
            .finish_non_exhaustive()
    }
}

impl Standby {
    /// Starts following the chain into `<dir>/restore-wal/`.
    ///
    /// # Errors
    ///
    /// [`BackupError::Io`] when the thread cannot start.
    pub fn start(bucket: Arc<dyn Bucket>, config: StandbyConfig) -> Result<Self, BackupError> {
        let status = Arc::new(Mutex::new(StandbyStatus::default()));
        let (stop, stopped) = watch::channel(false);
        let shared = status.clone();
        let thread = std::thread::Builder::new()
            .name("wal-standby".to_string())
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build();
                match runtime {
                    Ok(runtime) => runtime.block_on(follow(&*bucket, &config, &shared, stopped)),
                    Err(e) => (config.log)(&format!(
                        "db_embedded_replica: the standby could not make its runtime: {e}"
                    )),
                }
            })
            .map_err(|e| BackupError::Io {
                message: format!("could not start the standby's thread: {e}"),
                help: "check the process's thread limit".to_string(),
            })?;
        Ok(Self {
            status,
            stop,
            thread: Some(thread),
        })
    }

    /// A snapshot of the status.
    pub fn status(&self) -> StandbyStatus {
        self.status
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Whether the server was promoted.
    pub fn is_promoted(&self) -> bool {
        self.status().state == StandbyState::Promoted
    }

    /// Stops the task and waits for its thread. A download in flight is
    /// dropped: its temporary file goes at the next pass's rename, and the
    /// next start downloads the file again.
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

impl Drop for Standby {
    fn drop(&mut self) {
        self.halt();
    }
}

async fn follow(
    bucket: &dyn Bucket,
    config: &StandbyConfig,
    status: &Mutex<StandbyStatus>,
    mut stopped: watch::Receiver<bool>,
) {
    let update = |f: &mut dyn FnMut(&mut StandbyStatus)| {
        f(&mut status.lock().unwrap_or_else(PoisonError::into_inner));
    };
    (config.log)(&format!(
        "db_embedded_replica: following {} into {}",
        config.chain.root(),
        config.dir.join(RESTORE_WAL).display()
    ));
    let prefetch = Prefetch { bucket, config };
    let mut failing = false;
    loop {
        if *stopped.borrow() {
            break;
        }
        if cluster_role(&config.dir) == ClusterRole::Primary {
            update(&mut |s| s.state = StandbyState::Promoted);
            (config.log)(
                "db_embedded_replica: the standby was promoted: it takes writes now, and the \
                 prefetch stops",
            );
            if let Some(on_promote) = &config.on_promote {
                on_promote();
            }
            return;
        }
        let pass = tokio::select! {
            pass = prefetch.pass() => pass,
            _ = stopped.wait_for(|s| *s) => break,
        };
        match pass {
            Ok(report) => {
                if failing {
                    failing = false;
                    (config.log)("db_embedded_replica: the prefetch works again");
                }
                update(&mut |s| {
                    s.fetched += report.fetched.len() as u64;
                    if let Some(last) = report.fetched.last() {
                        s.last_fetched = Some(last.clone());
                    }
                    s.newest_stored = report.newest_stored.as_ref().map(|n| n.as_str().into());
                    s.floor.clone_from(&report.floor);
                    s.last_error = None;
                });
            }
            Err(e) => {
                let text = e.to_string();
                if !failing {
                    failing = true;
                    (config.log)(&format!(
                        "db_embedded_replica: the prefetch failed, and tries again each {}s: \
                         {text}",
                        config.poll.as_secs()
                    ));
                }
                update(&mut |s| {
                    s.failures += 1;
                    s.last_error = Some(text.clone());
                });
            }
        }
        tokio::select! {
            () = tokio::time::sleep(config.poll) => {}
            _ = stopped.wait_for(|s| *s) => break,
        }
    }
    update(&mut |s| {
        if s.state == StandbyState::Following {
            s.state = StandbyState::Stopped;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use brocanth_storage::ObjectPath;

    fn stored(names: &[&str]) -> Vec<StoredWal> {
        names
            .iter()
            .map(|name| StoredWal {
                name: WalName::parse(name).expect("a WAL name"),
                path: ObjectPath::parse(&format!("pg18-1/wal/{name}.zst")).expect("a path"),
                size: 1,
            })
            .collect()
    }

    fn names(plan: &[&StoredWal]) -> Vec<String> {
        plan.iter().map(|f| f.name.as_str().to_string()).collect()
    }

    #[test]
    fn a_pass_fetches_what_is_new_from_the_floor_and_every_history() {
        let store = stored(&[
            "000000010000000000000003",
            "000000010000000000000004",
            "000000010000000000000004.00000028.backup",
            "000000010000000000000005",
            "000000010000000000000006.partial",
            "00000002.history",
            "000000020000000000000006",
        ]);
        let present: BTreeSet<String> = ["000000010000000000000004".to_string()].into();
        let plan = prefetch_plan(&store, Some(4), &present);
        assert_eq!(
            names(&plan),
            [
                "000000010000000000000005",
                "00000002.history",
                "000000020000000000000006"
            ]
        );
        // With no floor known, every segment that is not here yet.
        let plan = prefetch_plan(&store, None, &BTreeSet::new());
        assert_eq!(plan.len(), 5, "{:?}", names(&plan));
        // A history file is fetched once.
        let present: BTreeSet<String> = ["00000002.history".to_string()].into();
        assert!(!names(&prefetch_plan(&store, Some(7), &present))
            .contains(&"00000002.history".to_string()));
    }

    #[test]
    fn a_pass_reads_at_most_a_bounded_run_ahead_of_the_floor() {
        let all: Vec<String> = (0..PREFETCH_AHEAD + 10)
            .map(|segment| crate::chain::segment_name(1, segment))
            .collect();
        let refs: Vec<&str> = all.iter().map(String::as_str).collect();
        let store = stored(&refs);
        let plan = prefetch_plan(&store, Some(5), &BTreeSet::new());
        assert_eq!(plan.len() as u64, PREFETCH_AHEAD);
        assert_eq!(plan[0].name.segment(), Some(5));
    }

    #[test]
    fn the_files_before_the_floor_go_and_history_stays() {
        let local: BTreeSet<String> = [
            "000000010000000000000003",
            "000000010000000000000004",
            "000000010000000000000005",
            "00000002.history",
        ]
        .map(str::to_string)
        .into();
        assert_eq!(
            below_floor(&local, 5),
            ["000000010000000000000003", "000000010000000000000004"]
        );
        assert!(below_floor(&local, 0).is_empty());
    }

    #[test]
    fn the_local_listing_skips_temporary_files() {
        let dir =
            std::env::temp_dir().join(format!("brocanth-standby-local-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("000000010000000000000003"), "").unwrap();
        std::fs::write(dir.join(".000000010000000000000004.77.part"), "").unwrap();
        assert_eq!(
            local_files(&dir),
            ["000000010000000000000003".to_string()].into()
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
