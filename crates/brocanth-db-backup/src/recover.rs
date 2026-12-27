//! Restore to a point in time (`db-recover`, §3.5) and the proof of a
//! backup by a restore (`db-backup-verify`, §3.8).
//!
//! 1. Lock `dir` (the application must be stopped), read the chain, and
//!    plan: the base backup and the WAL for the target ([`plan_restore`]).
//! 2. Download the base backup to a file, check its SHA-256 against
//!    `backup.json`, then decrypt, decompress and unpack it into
//!    `data.restore/`. `pg_verifybackup --no-parse-wal` checks the files.
//! 3. Download, check and decode every WAL file of the plan into
//!    `restore-wal/` before Postgres starts (E15).
//! 4. Start Postgres on `data.restore/` with `recovery.signal` and the
//!    target; it copies each file from `restore-wal/`, promotes, and the
//!    server is stopped.
//! 5. Set the current superuser password in single-user mode (E16).
//! 6. Swap `data.restore/` in for `data/` ([`crate::swap`]).
//!
//! A failure before the swap deletes what the run made, and `data/` is as
//! it was.

use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

pub use brocanth_db::embedded::RESTORE_WAL;
use brocanth_db::embedded::{
    cluster_identity, install_binaries, lock_stopped, set_superuser_password_single_user,
    superuser_password_value, EmbeddedConfig, DATA_RESTORE, POSTGRES_VERSION, RECOVER_SWAP,
    WAL_SPOOL,
};
use brocanth_storage::{Bucket, ByteRange, ObjectPath};
use sha2::{Digest, Sha256};

use crate::archiver::Log;
use crate::base::{backup_id, format_time, on_own_runtime, BackupJson};
use crate::chain::Chain;
use crate::codec::{decode, sha256_hex};
use crate::error::BackupError;
use crate::listing::{bytes, read_chains, StoredWal};
use crate::server::{control, Control, Server};
use crate::swap::{resume_swap, swap_in};
use crate::target::{choose_chain, plan_restore, RecoveryTarget, RestorePlan};
use crate::{PLAIN_SHA256, SHA256};

/// The server log of the last recovery, under `dir`.
pub const RECOVER_LOG: &str = "recover.log";

/// The downloaded base backup, under `dir`, until it is unpacked.
pub(crate) const BASE_PART: &str = "restore-base.partial";

/// How much of a base backup's object the identity check reads: the `age`
/// header, a few hundred bytes per recipient.
const HEADER_BYTES: u64 = 64 << 10;

/// The `age` identities (private keys) in the text of an identity file, as
/// `age-keygen` writes it: one `AGE-SECRET-KEY-1…` per line, `#` comments.
///
/// # Errors
///
/// [`BackupError::Config`] when a line is not a key, or there is none. The
/// error never quotes the text.
pub fn parse_identities(text: &str) -> Result<Vec<age::x25519::Identity>, BackupError> {
    let help = "give the file `age-keygen` wrote: one `AGE-SECRET-KEY-1…` per line, `#` comments \
                allowed; a public key (`age1…`) cannot decrypt";
    let mut out = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let identity = line.parse::<age::x25519::Identity>().map_err(|_| {
            BackupError::config(
                format!(
                    "line {} of the identity is not an `age` X25519 private key",
                    index + 1
                ),
                help,
            )
        })?;
        out.push(identity);
    }
    if out.is_empty() {
        return Err(BackupError::config("the identity holds no key", help));
    }
    Ok(out)
}

/// What `db-recover` needs.
#[derive(Clone)]
pub struct RecoverConfig {
    /// The embedded server's config: `dir`, the archive to install from on
    /// a new volume, and the superuser password the restored cluster gets
    /// (E16).
    pub embedded: EmbeddedConfig,
    /// `prefix` under [db_embedded_backup].
    pub prefix: String,
    /// Where the replay stops.
    pub target: RecoveryTarget,
    /// The base backup to start from (`--backup <id>`); `None`: the newest
    /// that suits the target.
    pub backup: Option<String>,
    /// The `age` identities; empty for a chain stored with `none`.
    pub identities: Vec<age::x25519::Identity>,
    /// The cluster to restore, when the store holds several chains and
    /// `data/` names none of them.
    pub system_identifier: Option<u64>,
    /// The longest a stop of the replaying server may take: 10 minutes.
    pub stop_timeout: Duration,
    /// Where progress lines go.
    pub log: Log,
}

impl std::fmt::Debug for RecoverConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RecoverConfig")
            .field("embedded", &self.embedded)
            .field("prefix", &self.prefix)
            .field("target", &self.target)
            .field("backup", &self.backup)
            .field("identities", &self.identities.len())
            .field("system_identifier", &self.system_identifier)
            .field("stop_timeout", &self.stop_timeout)
            .finish_non_exhaustive()
    }
}

impl RecoverConfig {
    /// The defaults, for `embedded`, `prefix`, `target` and `identities`.
    pub fn new(
        embedded: EmbeddedConfig,
        prefix: impl Into<String>,
        target: RecoveryTarget,
        identities: Vec<age::x25519::Identity>,
    ) -> Self {
        Self {
            embedded,
            prefix: prefix.into(),
            target,
            backup: None,
            identities,
            system_identifier: None,
            stop_timeout: Duration::from_secs(600),
            log: Arc::new(|line: &str| eprintln!("{line}")),
        }
    }
}

/// What `db-recover` did.
#[derive(Debug, Clone)]
pub struct Recovered {
    /// `<dir>/data`, the restored cluster.
    pub data: PathBuf,
    /// The chain it came from.
    pub chain: String,
    /// The base backup it started from.
    pub base: BackupJson,
    /// Where the replay stopped.
    pub target: RecoveryTarget,
    /// The WAL files downloaded.
    pub wal_files: usize,
    /// The last segment downloaded.
    pub last_segment: String,
    /// The restored cluster's timeline: one more than the one it left.
    pub timeline: u32,
    /// Its last checkpoint, after the stop.
    pub checkpoint: String,
    /// The old `data/`, now `data.before-<time>/`, when there was one.
    pub before: Option<PathBuf>,
    /// Its size on disk.
    pub before_bytes: u64,
    /// The time the whole recovery took.
    pub took: Duration,
}

impl Recovered {
    /// The text `db-recover` prints.
    pub fn render(&self) -> String {
        let old = match &self.before {
            Some(path) => format!(
                "  the old cluster is {} ({}): delete it once the application serves as expected",
                path.display(),
                bytes(self.before_bytes)
            ),
            None => "  there was no old cluster: the directory had no data/".to_string(),
        };
        format!(
            "db-recover: {} holds the cluster restored to {}\n  from the base backup {} \
             (timeline {}) of {}, and {} WAL file(s) to {}\n  the cluster is on timeline {} at \
             {}, in {:.1} s\n{old}\nhelp: start the application: it takes a base backup of the \
             new timeline at once\n",
            self.data.display(),
            self.target,
            self.base.id,
            self.base.timeline,
            self.chain,
            self.wal_files,
            self.last_segment,
            self.timeline,
            self.checkpoint,
            self.took.as_secs_f64(),
        )
    }
}

/// `db-recover`: restores the cluster of `config.embedded.dir` to
/// `config.target` from the store, with the application stopped, on a
/// runtime of its own.
///
/// # Errors
///
/// [`BackupError`], with a `help:` line, when the application runs, a swap
/// is pending ([`recover_resume`]), the chain or the target does not fit
/// ([`plan_restore`]), no identity opens the backup, an object does not
/// match its hash, `pg_verifybackup` refuses the files, the replay ends
/// before the target, or the password cannot be set. Each leaves `data/`
/// as it was.
pub fn recover(bucket: Arc<dyn Bucket>, config: &RecoverConfig) -> Result<Recovered, BackupError> {
    let config = config.clone();
    on_own_runtime(move |runtime| run_recover(runtime, &*bucket, &config))
}

fn run_recover(
    runtime: &tokio::runtime::Runtime,
    bucket: &dyn Bucket,
    config: &RecoverConfig,
) -> Result<Recovered, BackupError> {
    let began = Instant::now();
    let dir = absolute(&config.embedded.dir)?;
    let _lock = lock_stopped(&dir)?;
    if dir.join(RECOVER_SWAP).exists() {
        return Err(BackupError::config(
            format!(
                "{} exists: an earlier db-recover stopped during its swap",
                dir.join(RECOVER_SWAP).display()
            ),
            "run `db-recover --resume` first: it finishes that swap",
        ));
    }
    // What a run cut short left: no cluster anyone uses.
    let scratch = Scratch::new(&dir);
    scratch.clean()?;
    let _ = std::fs::remove_file(dir.join(RECOVER_LOG));
    let bin = install_binaries(&config.embedded)?;
    let password = superuser_password_value(&config.embedded)?;
    let local = dir
        .join("data/postgresql.conf")
        .is_file()
        .then(|| cluster_identity(&dir).ok())
        .flatten()
        .map(|identity| identity.system_identifier);
    let chains = runtime.block_on(read_chains(bucket, &config.prefix))?;
    let listing = choose_chain(chains, major(), config.system_identifier, local)?;
    let plan = plan_restore(
        &listing,
        &config.target,
        config.backup.as_deref(),
        SystemTime::now(),
    )?;
    (config.log)(&format!(
        "db-recover: restoring {} to {} from the base backup {} and {} WAL file(s)",
        listing.chain.root(),
        config.target,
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
    let spool = dir.join(WAL_SPOOL);
    make_private_dir(&spool)?;
    let replayed = restore.replay(&config.target, Some(&spool), config.stop_timeout)?;
    set_superuser_password_single_user(&bin, &dir.join(DATA_RESTORE), &password)?;
    let now = SystemTime::now();
    let before = swap_in(&dir, &backup_id(now), &format_time(now))?;
    scratch.clean()?;
    let before_bytes = before.as_deref().map_or(0, size_of);
    Ok(Recovered {
        data: dir.join("data"),
        chain: listing.chain.root().to_string(),
        base: plan.base,
        target: config.target,
        wal_files: plan.wal.len(),
        last_segment: plan.last_segment,
        timeline: replayed.timeline,
        checkpoint: replayed.checkpoint,
        before,
        before_bytes,
        took: began.elapsed(),
    })
}

/// `db-recover --resume`: finishes a swap a crash cut short (§7), with the
/// application stopped. The text it prints.
///
/// # Errors
///
/// [`BackupError`], with a `help:` line, when the application runs, or the
/// directories are in no state a swap leaves.
pub fn recover_resume(config: &EmbeddedConfig) -> Result<String, BackupError> {
    let dir = absolute(&config.dir)?;
    let _lock = lock_stopped(&dir)?;
    let Some(before) = resume_swap(&dir)? else {
        return Ok(format!(
            "db-recover: no swap to finish under {}\n",
            dir.display()
        ));
    };
    let _ = std::fs::remove_dir_all(dir.join(RESTORE_WAL));
    let old = before.map_or_else(
        || "there was no old cluster".to_string(),
        |path| format!("the old cluster is {}", path.display()),
    );
    Ok(format!(
        "db-recover: finished the swap: {} holds the restored cluster; {old}\n",
        dir.join("data").display()
    ))
}

/// What `db-backup-verify` needs.
#[derive(Clone)]
pub struct VerifyConfig {
    /// Where the binaries are: `dir/server/<version>/`, installed there
    /// from `archive` when missing. No cluster under it is read or changed.
    pub embedded: EmbeddedConfig,
    /// The directory the temporary restore goes into; it is deleted after.
    pub work_dir: PathBuf,
    /// `prefix` under [db_embedded_backup].
    pub prefix: String,
    /// The base backup to check (`--backup <id>`), replayed to its
    /// consistent point; `None`: the newest, replayed to the end of the
    /// archive.
    pub backup: Option<String>,
    /// The `age` identities; empty for a chain stored with `none`.
    pub identities: Vec<age::x25519::Identity>,
    /// The cluster, when the store holds several chains.
    pub system_identifier: Option<u64>,
    /// The longest a stop of a server may take: 10 minutes.
    pub stop_timeout: Duration,
    /// Where progress lines go.
    pub log: Log,
}

impl std::fmt::Debug for VerifyConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VerifyConfig")
            .field("embedded", &self.embedded)
            .field("work_dir", &self.work_dir)
            .field("prefix", &self.prefix)
            .field("backup", &self.backup)
            .field("identities", &self.identities.len())
            .field("system_identifier", &self.system_identifier)
            .finish_non_exhaustive()
    }
}

impl VerifyConfig {
    /// The defaults: the system's temporary directory, the newest backup.
    pub fn new(
        embedded: EmbeddedConfig,
        prefix: impl Into<String>,
        identities: Vec<age::x25519::Identity>,
    ) -> Self {
        Self {
            embedded,
            work_dir: std::env::temp_dir(),
            prefix: prefix.into(),
            backup: None,
            identities,
            system_identifier: None,
            stop_timeout: Duration::from_secs(600),
            log: Arc::new(|line: &str| eprintln!("{line}")),
        }
    }
}

/// One database's check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatabaseCheck {
    /// Its name.
    pub name: String,
    /// `count(*)` of `pg_class`.
    pub relations: u64,
    /// The B-tree indexes `bt_index_check` passed: the ten largest.
    pub indexes_checked: u64,
}

/// What `db-backup-verify` proved.
#[derive(Debug, Clone)]
pub struct Verified {
    /// The chain.
    pub chain: String,
    /// The base backup restored.
    pub base: BackupJson,
    /// Where the replay stopped.
    pub target: RecoveryTarget,
    /// The WAL files replayed.
    pub wal_files: usize,
    /// The restored cluster's timeline.
    pub timeline: u32,
    /// Its last checkpoint: the restored LSN.
    pub checkpoint: String,
    /// Each database that takes connections, checked.
    pub databases: Vec<DatabaseCheck>,
    /// The restored cluster's size on disk.
    pub bytes: u64,
    /// The time the whole check took.
    pub took: Duration,
}

impl Verified {
    /// The text `db-backup-verify` prints.
    pub fn render(&self) -> String {
        let mut out = format!(
            "db-backup-verify: {} restored from the base backup {} (timeline {}) to {} with {} \
             WAL file(s)\n  pg_verifybackup: every file matches the backup's manifest\n  \
             restored at {} on timeline {}: {} on disk, in {:.1} s\n",
            self.chain,
            self.base.id,
            self.base.timeline,
            self.target,
            self.wal_files,
            self.checkpoint,
            self.timeline,
            bytes(self.bytes),
            self.took.as_secs_f64()
        );
        for db in &self.databases {
            out.push_str(&format!(
                "  database {}: {} relations, {} index(es) checked with amcheck\n",
                db.name, db.relations, db.indexes_checked
            ));
        }
        out
    }
}

/// `db-backup-verify`: restores a chain into a temporary directory under
/// `config.work_dir`, checks the files with `pg_verifybackup`, replays,
/// starts the server and runs `SELECT count(*) FROM pg_class` and
/// `amcheck`'s `bt_index_check` on the ten largest B-tree indexes of each
/// database. The directory is deleted after, on success or failure. It
/// runs on a runtime of its own; no application needs to stop.
///
/// # Errors
///
/// [`BackupError`], with a `help:` line, on the first failure of a step.
pub fn verify_backup(
    bucket: Arc<dyn Bucket>,
    config: &VerifyConfig,
) -> Result<Verified, BackupError> {
    let config = config.clone();
    on_own_runtime(move |runtime| run_verify(runtime, &*bucket, &config))
}

const LARGEST_BTREES: &str = "SELECT c.oid FROM pg_index i \
     JOIN pg_class c ON c.oid = i.indexrelid JOIN pg_am a ON a.oid = c.relam \
     WHERE a.amname = 'btree' AND c.relpersistence = 'p' AND i.indisvalid AND i.indisready \
     ORDER BY pg_relation_size(c.oid) DESC LIMIT 10";

fn run_verify(
    runtime: &tokio::runtime::Runtime,
    bucket: &dyn Bucket,
    config: &VerifyConfig,
) -> Result<Verified, BackupError> {
    let began = Instant::now();
    let bin = install_binaries(&config.embedded)?;
    std::fs::create_dir_all(&config.work_dir).map_err(|e| io(&config.work_dir, &e))?;
    let work = config.work_dir.join(format!(
        "brocanth-verify-{}-{}",
        backup_id(SystemTime::now()),
        std::process::id()
    ));
    make_private_dir(&work)?;
    let _remove = RemoveOnDrop(work.clone());
    let chains = runtime.block_on(read_chains(bucket, &config.prefix))?;
    let listing = choose_chain(chains, major(), config.system_identifier, None)?;
    let target = if config.backup.is_some() {
        RecoveryTarget::Immediate
    } else {
        RecoveryTarget::Latest
    };
    let plan = plan_restore(
        &listing,
        &target,
        config.backup.as_deref(),
        SystemTime::now(),
    )?;
    let restore = Restore {
        bucket,
        root: &work,
        bin: &bin,
        identities: &config.identities,
        log: &config.log,
    };
    restore.fetch(runtime, &listing.chain, &plan)?;
    let replayed = restore.replay(&target, None, config.stop_timeout)?;
    let data = work.join(DATA_RESTORE);
    let password = random_password()?;
    set_superuser_password_single_user(&bin, &data, &password)?;
    let mut server = Server::start(
        &bin,
        &data,
        &[("archive_mode".to_string(), "off".to_string())],
        &work.join(RECOVER_LOG),
    )?;
    server.wait_ready(&password, Duration::from_secs(120))?;
    let names = server.psql(
        &password,
        "postgres",
        "SELECT datname FROM pg_database WHERE datallowconn ORDER BY datname",
    )?;
    let count = |text: String| {
        text.trim()
            .lines()
            .next()
            .unwrap_or("0")
            .trim()
            .parse::<u64>()
            .unwrap_or(0)
    };
    let mut databases = Vec::new();
    for name in names.lines().map(str::trim).filter(|n| !n.is_empty()) {
        let relations = count(server.psql(&password, name, "SELECT count(*) FROM pg_class")?);
        server.psql(&password, name, "CREATE EXTENSION IF NOT EXISTS amcheck")?;
        let indexes = count(server.psql(
            &password,
            name,
            &format!("SELECT count(*) FROM ({LARGEST_BTREES}) AS largest"),
        )?);
        server.psql(
            &password,
            name,
            &format!("SELECT bt_index_check(oid) FROM ({LARGEST_BTREES}) AS largest"),
        )?;
        databases.push(DatabaseCheck {
            name: name.to_string(),
            relations,
            indexes_checked: indexes,
        });
    }
    server.stop(config.stop_timeout)?;
    Ok(Verified {
        chain: listing.chain.root().to_string(),
        base: plan.base,
        target,
        wal_files: plan.wal.len(),
        timeline: replayed.timeline,
        checkpoint: replayed.checkpoint,
        databases,
        bytes: size_of(&data),
        took: began.elapsed(),
    })
}

/// One restore into `root`: `data.restore/` and `restore-wal/` under it.
pub(crate) struct Restore<'a> {
    pub(crate) bucket: &'a dyn Bucket,
    pub(crate) root: &'a Path,
    pub(crate) bin: &'a Path,
    pub(crate) identities: &'a [age::x25519::Identity],
    pub(crate) log: &'a Log,
}

impl Restore<'_> {
    /// Steps 3 and 4 of §3.5: the base backup unpacked and checked, then
    /// every WAL file of the plan.
    pub(crate) fn fetch(
        &self,
        runtime: &tokio::runtime::Runtime,
        chain: &Chain,
        plan: &RestorePlan,
    ) -> Result<(), BackupError> {
        let base = &plan.base;
        let object = ObjectPath::parse(&format!("{}{}", chain.base_dir(&base.id), base.object))
            .map_err(|e| {
                BackupError::config(
                    format!(
                        "the backup.json of {} names the object {:?}: {e}",
                        base.id, base.object
                    ),
                    "restore from another base backup: pass --backup <id>",
                )
            })?;
        let encrypted = base.encryption != "none";
        if encrypted {
            runtime.block_on(self.check_identity(&object, base))?;
        }
        let part = self.root.join(BASE_PART);
        runtime.block_on(self.download(&object, base, &part))?;
        (self.log)(&format!(
            "db-recover: the base backup {} is downloaded ({}); unpacking",
            base.id,
            bytes(base.stored_bytes)
        ));
        let data = self.root.join(DATA_RESTORE);
        self.unpack(&part, encrypted, &data, base)?;
        let _ = std::fs::remove_file(&part);
        self.verify_files(&data, base)?;
        runtime.block_on(self.fetch_wal(&plan.wal))
    }

    /// The identity opens the backup's `age` header: a wrong one fails
    /// here, before any large download.
    async fn check_identity(
        &self,
        object: &ObjectPath,
        base: &BackupJson,
    ) -> Result<(), BackupError> {
        if self.identities.is_empty() {
            return Err(no_identity(base));
        }
        let range = ByteRange::new(0, HEADER_BYTES.min(base.stored_bytes.max(1)))
            .expect("a range that is not empty");
        let head = self
            .bucket
            .get(object, Some(range))
            .await
            .map_err(|e| store_failed(object, &e))?
            .bytes()
            .await
            .map_err(|e| store_failed(object, &e))?;
        if let Ok(decryptor) = age::Decryptor::new_buffered(head.as_slice()) {
            let opened = decryptor.decrypt(self.identities.iter().map(|i| i as &dyn age::Identity));
            if let Err(age::DecryptError::NoMatchingKeys) = opened {
                return Err(wrong_identity(base));
            }
        }
        Ok(())
    }

    /// The stored object into `part`, its SHA-256 checked against
    /// `backup.json` before anything decrypts it (E10).
    async fn download(
        &self,
        object: &ObjectPath,
        base: &BackupJson,
        part: &Path,
    ) -> Result<(), BackupError> {
        let got = self
            .bucket
            .get(object, None)
            .await
            .map_err(|e| store_failed(object, &e))?;
        let mut file = std::fs::File::create(part).map_err(|e| io(part, &e))?;
        let mut hash = Sha256::new();
        let mut body = got.body;
        while let Some(chunk) = std::future::poll_fn(|cx| body.as_mut().poll_next(cx)).await {
            let chunk = chunk.map_err(|e| store_failed(object, &e))?;
            hash.update(&chunk);
            file.write_all(&chunk).map_err(|e| io(part, &e))?;
        }
        let found: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
        if found != base.sha256 {
            return Err(BackupError::Io {
                message: format!(
                    "the stored base backup {object} does not match its backup.json: its SHA-256 \
                     is {found}, and backup.json says {}",
                    base.sha256
                ),
                help: "the object is damaged or was replaced: restore from another base backup \
                       (--backup <id>); data/ is as it was"
                    .to_string(),
            });
        }
        Ok(())
    }

    /// Decrypts, decompresses and unpacks `part` into `data` (mode `0700`).
    fn unpack(
        &self,
        part: &Path,
        encrypted: bool,
        data: &Path,
        base: &BackupJson,
    ) -> Result<(), BackupError> {
        make_private_dir(data)?;
        let reader = BufReader::new(std::fs::File::open(part).map_err(|e| io(part, &e))?);
        let plain: Box<dyn Read> = if encrypted {
            let decryptor =
                age::Decryptor::new_buffered(reader).map_err(|e| BackupError::Codec {
                    message: format!("the base backup {} is not an age file: {e}", base.id),
                    help: "the object is damaged: restore from another base backup (--backup <id>)"
                        .to_string(),
                })?;
            Box::new(
                decryptor
                    .decrypt(self.identities.iter().map(|i| i as &dyn age::Identity))
                    .map_err(|_| wrong_identity(base))?,
            )
        } else {
            Box::new(reader)
        };
        let unpacked = zstd::stream::read::Decoder::new(plain).and_then(|decoder| {
            let mut archive = tar::Archive::new(decoder);
            archive.set_preserve_permissions(true);
            archive.unpack(data)
        });
        unpacked.map_err(|e| BackupError::Codec {
            message: format!("could not unpack the base backup {}: {e}", base.id),
            help: "the object is damaged or cut short, or the volume is full: check the free \
                   space, or restore from another base backup (--backup <id>)"
                .to_string(),
        })?;
        // Postgres refuses a data directory others can read.
        set_private(data)
    }

    /// `pg_verifybackup --no-parse-wal` on the unpacked files: the manifest
    /// is the tar's last member, now `data.restore/backup_manifest` (§1.4).
    fn verify_files(&self, data: &Path, base: &BackupJson) -> Result<(), BackupError> {
        let program = self
            .bin
            .join(format!("pg_verifybackup{}", std::env::consts::EXE_SUFFIX));
        let out = Command::new(&program)
            .env("LC_ALL", "C")
            .arg("--no-parse-wal")
            .arg(data)
            .output()
            .map_err(|e| BackupError::Io {
                message: format!("could not run {}: {e}", program.display()),
                help: "check that the binaries are installed".to_string(),
            })?;
        if out.status.success() {
            return Ok(());
        }
        Err(BackupError::Recovery {
            message: format!(
                "pg_verifybackup refused the files of the base backup {}",
                base.id
            ),
            log: format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            ),
            help: "the base backup is damaged: restore from another one (--backup <id>); data/ \
                   is as it was"
                .to_string(),
        })
    }

    /// Every WAL file of the plan into `restore-wal/`, each checked
    /// against its stored and plaintext SHA-256 (E10, E35).
    async fn fetch_wal(&self, wal: &[StoredWal]) -> Result<(), BackupError> {
        let dir = self.root.join(RESTORE_WAL);
        make_private_dir(&dir)?;
        for (index, file) in wal.iter().enumerate() {
            fetch_wal_file(self.bucket, file, self.identities, &dir).await?;
            if (index + 1) % 100 == 0 {
                (self.log)(&format!(
                    "db-recover: {} of {} WAL files downloaded",
                    index + 1,
                    wal.len()
                ));
            }
        }
        Ok(())
    }

    /// Step 5 of §3.5: Postgres on `data.restore/` with `recovery.signal`
    /// replays to `target` and promotes; then it is stopped. With `spool`,
    /// it archives with `basic_archive` there once promoted: the new
    /// timeline's history file reaches the store through the application's
    /// archiver.
    fn replay(
        &self,
        target: &RecoveryTarget,
        spool: Option<&Path>,
        stop_timeout: Duration,
    ) -> Result<Control, BackupError> {
        let data = self.root.join(DATA_RESTORE);
        let signal = data.join("recovery.signal");
        std::fs::write(&signal, "").map_err(|e| io(&signal, &e))?;
        let settings = replay_settings(target, spool);
        let log = self.root.join(RECOVER_LOG);
        (self.log)(&format!("db-recover: replaying the WAL to {target}"));
        let mut server = Server::start(self.bin, &data, &settings, &log)?;
        if server.wait_for_promotion().is_err() {
            let tail = server.log_tail();
            drop(server);
            return Err(replay_failed(target, tail));
        }
        let status = server.stop(stop_timeout)?;
        if !status.success() {
            return Err(BackupError::Recovery {
                message: format!("the restored server did not stop cleanly ({status})"),
                log: crate::server::log_tail(&log),
                help: "read the server's last lines above; data/ is as it was".to_string(),
            });
        }
        control(self.bin, &data)
    }
}

/// One WAL object into `dir`, checked against its stored and plaintext
/// SHA-256 (E10, E35) and decoded. It is written beside its name and
/// renamed: a reader of `dir` (Postgres's `cp`) never sees half a file.
pub(crate) async fn fetch_wal_file(
    bucket: &dyn Bucket,
    file: &StoredWal,
    identities: &[age::x25519::Identity],
    dir: &Path,
) -> Result<(), BackupError> {
    let got = bucket
        .get(&file.path, None)
        .await
        .map_err(|e| store_failed(&file.path, &e))?;
    let metadata = got.head.metadata.clone();
    let stored = got
        .bytes()
        .await
        .map_err(|e| store_failed(&file.path, &e))?;
    let damaged = |what: &str| BackupError::Io {
        message: format!(
            "the WAL file {} does not match its {what} SHA-256",
            file.path
        ),
        help: format!(
            "the object is damaged: recover to a target before {} (--lsn or --to), or from \
             another chain; data/ is as it was",
            file.name.as_str()
        ),
    };
    if metadata
        .get(SHA256)
        .is_some_and(|expected| *expected != sha256_hex(&stored))
    {
        return Err(damaged("stored"));
    }
    let encrypted = file.path.as_str().ends_with(".age");
    if encrypted && identities.is_empty() {
        return Err(BackupError::config(
            format!(
                "the WAL file {} is encrypted, and no identity is given",
                file.path
            ),
            "pass --identity-file <file> with the key of one of the backup's recipients",
        ));
    }
    let plain = decode(&stored, encrypted, identities)?;
    if metadata
        .get(PLAIN_SHA256)
        .is_some_and(|expected| *expected != sha256_hex(&plain))
    {
        return Err(damaged("plaintext"));
    }
    let path = dir.join(file.name.as_str());
    let part = dir.join(format!(
        ".{}.{}.part",
        file.name.as_str(),
        std::process::id()
    ));
    std::fs::write(&part, &plain).map_err(|e| io(&part, &e))?;
    std::fs::rename(&part, &path).map_err(|e| {
        let _ = std::fs::remove_file(&part);
        io(&path, &e)
    })
}

/// The settings of the replaying server (§3.5 step 5).
fn replay_settings(target: &RecoveryTarget, spool: Option<&Path>) -> Vec<(String, String)> {
    let mut settings = vec![
        // Run by a shell in the data directory: the path is relative, so
        // no character of `dir` needs quoting.
        (
            "restore_command".to_string(),
            format!("cp \"../{RESTORE_WAL}/%f\" \"%p\""),
        ),
        ("recovery_target_timeline".to_string(), "latest".to_string()),
        ("recovery_target_action".to_string(), "promote".to_string()),
    ];
    settings.extend(target.settings());
    match spool {
        Some(spool) => settings.extend([
            ("archive_mode".to_string(), "on".to_string()),
            ("archive_library".to_string(), "basic_archive".to_string()),
            (
                "basic_archive.archive_directory".to_string(),
                spool.display().to_string(),
            ),
        ]),
        None => settings.push(("archive_mode".to_string(), "off".to_string())),
    }
    settings
}

fn replay_failed(target: &RecoveryTarget, tail: String) -> BackupError {
    if tail.contains("recovery ended before configured recovery target was reached") {
        return BackupError::Recovery {
            message: format!(
                "the archive ends before the target {target}: the replay found no transaction \
                 past it"
            ),
            log: tail,
            help: "give an earlier target, or --latest for everything the archive holds; \
                   `db-backups` prints the window; data/ is as it was"
                .to_string(),
        };
    }
    BackupError::Recovery {
        message: format!("the replay to {target} failed"),
        log: tail,
        help: "read the server's last lines above; data/ is as it was".to_string(),
    }
}

pub(crate) fn no_identity(base: &BackupJson) -> BackupError {
    BackupError::config(
        format!(
            "the base backup {} is encrypted with age, and no identity is given",
            base.id
        ),
        format!(
            "pass --identity-file <file> with the key of one of its recipients ({})",
            base.recipients.join(", ")
        ),
    )
}

pub(crate) fn wrong_identity(base: &BackupJson) -> BackupError {
    BackupError::Codec {
        message: format!(
            "no identity given opens the base backup {}: it is encrypted to the recipients {}",
            base.id,
            base.recipients.join(", ")
        ),
        help: "pass the identity of one of those recipients (a fingerprint is the first 16 hex \
               digits of the SHA-256 of the `age1…` public key); data/ is as it was"
            .to_string(),
    }
}

pub(crate) fn store_failed(object: &ObjectPath, e: &brocanth_storage::StorageError) -> BackupError {
    BackupError::Io {
        message: format!("could not read {object} from the store: {e}"),
        help: "check the store and its credentials; data/ is as it was".to_string(),
    }
}

pub(crate) fn io(path: &Path, e: &std::io::Error) -> BackupError {
    BackupError::Io {
        message: format!("{}: {e}", path.display()),
        help: "check the directory's permissions and free space; data/ is as it was".to_string(),
    }
}

pub(crate) fn absolute(dir: &Path) -> Result<PathBuf, BackupError> {
    std::path::absolute(dir).map_err(|e| io(dir, &e))
}

/// The major version of the pinned Postgres: 18.
pub(crate) fn major() -> u32 {
    POSTGRES_VERSION
        .split('.')
        .next()
        .and_then(|m| m.parse().ok())
        .expect("POSTGRES_VERSION starts with its major")
}

/// Creates `dir`, mode `0700`.
pub(crate) fn make_private_dir(dir: &Path) -> Result<(), BackupError> {
    std::fs::create_dir_all(dir).map_err(|e| io(dir, &e))?;
    set_private(dir)
}

pub(crate) fn set_private(dir: &Path) -> Result<(), BackupError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| io(dir, &e))
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        Ok(())
    }
}

/// 32 random bytes in hex, for the superuser of a temporary cluster.
fn random_password() -> Result<String, BackupError> {
    let mut random = [0u8; 32];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut random))
        .map_err(|e| io(Path::new("/dev/urandom"), &e))?;
    Ok(random.iter().map(|b| format!("{b:02x}")).collect())
}

/// The bytes of the files under `path`.
pub(crate) fn size_of(path: &Path) -> u64 {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return 0;
    };
    if !meta.is_dir() {
        return meta.len();
    }
    std::fs::read_dir(path)
        .map(|entries| entries.flatten().map(|e| size_of(&e.path())).sum())
        .unwrap_or(0)
}

/// The files a recovery makes under `dir` before its swap.
struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new(dir: &Path) -> Self {
        Self {
            dir: dir.to_path_buf(),
        }
    }

    /// Deletes them. `data.restore/` stays while a swap marker names it.
    fn clean(&self) -> Result<(), BackupError> {
        let mut paths = vec![self.dir.join(RESTORE_WAL), self.dir.join(BASE_PART)];
        if !self.dir.join(RECOVER_SWAP).exists() {
            paths.push(self.dir.join(DATA_RESTORE));
        }
        for path in paths {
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

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = self.clean();
    }
}

struct RemoveOnDrop(PathBuf);

impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_identity_file_reads_with_comments_and_refuses_a_public_key() {
        let key = age::x25519::Identity::generate();
        let secret = {
            use age::secrecy::ExposeSecret;
            key.to_string().expose_secret().to_string()
        };
        let text = format!(
            "# created: 2026-12-27\n# public key: {}\n{secret}\n",
            key.to_public()
        );
        let parsed = parse_identities(&text).expect("a key");
        assert_eq!(parsed.len(), 1);
        assert_eq!(
            parsed[0].to_public().to_string(),
            key.to_public().to_string()
        );
        let error = parse_identities(&key.to_public().to_string())
            .err()
            .expect("a public key is refused")
            .to_string();
        assert!(error.contains("line 1"), "{error}");
        assert!(!error.contains(&key.to_public().to_string()), "{error}");
        assert!(parse_identities("# nothing\n").is_err());
    }

    #[test]
    fn the_replay_copies_from_beside_the_data_and_archives_only_when_asked() {
        let settings = replay_settings(&RecoveryTarget::Latest, Some(Path::new("/v/wal-spool")));
        let get = |settings: &[(String, String)], name: &str| {
            settings
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, v)| v.clone())
        };
        assert_eq!(
            get(&settings, "restore_command").as_deref(),
            Some("cp \"../restore-wal/%f\" \"%p\"")
        );
        assert_eq!(
            get(&settings, "recovery_target_action").as_deref(),
            Some("promote")
        );
        assert_eq!(get(&settings, "archive_mode").as_deref(), Some("on"));
        assert_eq!(
            get(&settings, "basic_archive.archive_directory").as_deref(),
            Some("/v/wal-spool")
        );
        assert_eq!(get(&settings, "recovery_target_time"), None);
        let settings = replay_settings(&RecoveryTarget::Immediate, None);
        assert_eq!(get(&settings, "archive_mode").as_deref(), Some("off"));
        assert_eq!(
            get(&settings, "recovery_target").as_deref(),
            Some("immediate")
        );
    }

    #[test]
    fn a_replay_that_ends_short_names_the_target() {
        let error = replay_failed(
            &RecoveryTarget::Latest,
            "FATAL:  recovery ended before configured recovery target was reached".to_string(),
        )
        .to_string();
        assert!(
            error.contains("the archive ends before the target"),
            "{error}"
        );
        assert!(error.contains("\n  FATAL:"), "{error}");
        assert!(error.contains("help: give an earlier target"), "{error}");
    }
}
