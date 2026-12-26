//! Base backups against `FsBucket`, with a synthetic tar from `cat` in
//! place of `pg_basebackup`: the stream, the WAL wait, `backup.json` last,
//! a failed, stalled or foreign source, the scheduler and retention, and
//! the `db-backups` report. No Postgres, no network: each pull request
//! runs it. Unix only: the source is `cat`, `sh` or `sleep`.
#![cfg(unix)]

use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use brocanth_db::embedded::ClusterIdentity;
use brocanth_db_backup::{
    db_backups, decode, format_time, segment_name, sha256_hex, BackupJson, BaseBackup,
    BaseBackupConfig, BaseBackups, BaseSource, Chain, ChainListing, Encryption, Retention, WalName,
    WAL_SEGMENT_SIZE,
};
use brocanth_storage::bucket::{GetObject, Listed, ObjectHead, SignedGet, SignedMethod};
use brocanth_storage::{Body, Bucket, ByteRange, FsBucket, ObjectPath, PutOptions, StorageError};

const SYSTEM_ID: u64 = 7_441_892_203_011_542_817;

/// A tar of `members`, each a regular file, as `pg_basebackup` writes one.
fn tar(members: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    for (name, data) in members {
        let mut header = [0u8; 512];
        header[..name.len()].copy_from_slice(name.as_bytes());
        header[100..108].copy_from_slice(b"0000600\0");
        header[108..116].copy_from_slice(b"0000000\0");
        header[116..124].copy_from_slice(b"0000000\0");
        header[124..136].copy_from_slice(format!("{:011o}\0", data.len()).as_bytes());
        header[136..148].copy_from_slice(b"00000000000\0");
        header[156] = b'0';
        header[257..263].copy_from_slice(b"ustar\0");
        header[263..265].copy_from_slice(b"00");
        header[148..156].copy_from_slice(b"        ");
        let sum: u32 = header.iter().map(|b| u32::from(*b)).sum();
        header[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        out.extend_from_slice(&header);
        out.extend_from_slice(data);
        out.resize(out.len().div_ceil(512) * 512, 0);
    }
    out.resize(out.len() + 1024, 0);
    out
}

/// A cluster's tar whose manifest names `system_id` and a WAL range from
/// segment `start` to the middle of segment `stop`, on timeline 1.
fn cluster_tar(system_id: u64, start: u64, stop: u64, manifest: bool) -> Vec<u8> {
    let start_lsn = format!("0/{:X}", start * WAL_SEGMENT_SIZE + 0x28);
    let stop_lsn = format!("0/{:X}", stop * WAL_SEGMENT_SIZE + 0x100);
    let json = format!(
        r#"{{ "PostgreSQL-Backup-Manifest-Version": 2, "System-Identifier": {system_id},
        "Files": [], "WAL-Ranges": [ {{ "Timeline": 1, "Start-LSN": "{start_lsn}",
        "End-LSN": "{stop_lsn}" }} ], "Manifest-Checksum": "00" }}"#
    );
    // Some bytes zstd cannot shrink much, past one chunk of the stream.
    let mut noise = vec![0u8; 3 << 20];
    let mut x = 0x2545_f491_4f6c_dd1du64;
    for b in &mut noise {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        *b = x as u8;
    }
    let mut members: Vec<(&str, &[u8])> = vec![
        ("PG_VERSION", b"18\n"),
        ("backup_label", b"START WAL LOCATION: ...\n"),
        ("base/1/1259", &noise),
    ];
    if manifest {
        members.push(("backup_manifest", json.as_bytes()));
    }
    tar(&members)
}

fn identity() -> ClusterIdentity {
    ClusterIdentity {
        system_identifier: SYSTEM_ID,
        timeline: 1,
        major: 18,
    }
}

struct Setup {
    _dir: tempfile::TempDir,
    root: PathBuf,
    bucket: Arc<dyn Bucket>,
    chain: Chain,
    key: age::x25519::Identity,
    log: Arc<Mutex<Vec<String>>>,
}

fn setup() -> Setup {
    let dir = tempfile::tempdir().expect("a directory");
    let root = dir.path().to_path_buf();
    let bucket: Arc<dyn Bucket> = Arc::new(FsBucket::open(root.join("store")).expect("a store"));
    Setup {
        _dir: dir,
        root,
        bucket,
        chain: Chain::new("app", &identity()).expect("a chain"),
        key: age::x25519::Identity::generate(),
        log: Arc::default(),
    }
}

impl Setup {
    fn encryption(&self) -> Encryption {
        Encryption::Age(vec![self.key.to_public()])
    }

    /// A config whose source runs `sh -c script`, with short waits.
    fn config(&self, script: &str) -> BaseBackupConfig {
        let script = script.to_string();
        let source = BaseSource::command(move |_label| {
            let mut command = Command::new("sh");
            command.args(["-c", &script]);
            command
        });
        let mut config = BaseBackupConfig::new(self.chain.clone(), 1, self.encryption(), source);
        config.wal_wait = Duration::from_secs(10);
        config.poll = Duration::from_millis(20);
        config.check_every = Duration::from_millis(50);
        config.retry_after = Duration::from_secs(60);
        let log = self.log.clone();
        config.log = Arc::new(move |line: &str| log.lock().unwrap().push(line.to_string()));
        config
    }

    /// The config of a source that `cat`s `bytes` from a file.
    fn cat(&self, name: &str, bytes: &[u8]) -> BaseBackupConfig {
        let file = self.root.join(name);
        std::fs::write(&file, bytes).expect("the tar");
        self.config(&format!("cat '{}'", file.display()))
    }

    fn block<T>(&self, f: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(f)
    }

    /// Stores WAL segments `range` of timeline 1 as the archiver would.
    fn store_wal(&self, range: std::ops::RangeInclusive<u64>) {
        for segment in range {
            self.store_wal_name(&segment_name(1, segment));
        }
    }

    fn store_wal_name(&self, name: &str) {
        let name = WalName::parse(name).expect("a name");
        let path = self.chain.wal_object(&name, &self.encryption());
        self.block(
            self.bucket
                .put(&path, b"wal".as_slice().into(), PutOptions::new()),
        )
        .expect("a WAL object");
    }

    fn paths(&self) -> Vec<String> {
        let listed = self
            .block(self.bucket.list(""))
            .expect("a listing")
            .into_iter()
            .map(|l| l.path.as_str().to_string())
            .collect::<Vec<_>>();
        let mut listed = listed;
        listed.sort();
        listed
    }

    fn listing(&self) -> ChainListing {
        self.block(ChainListing::read(&*self.bucket, &self.chain))
            .expect("a listing")
    }

    fn get(&self, path: &str) -> Vec<u8> {
        let path = brocanth_storage::ObjectPath::parse(path).expect("a path");
        self.block(async { self.bucket.get(&path, None).await?.bytes().await })
            .expect("stored")
    }
}

fn under_base(paths: &[String]) -> Vec<&String> {
    paths.iter().filter(|p| p.contains("/base/")).collect()
}

#[test]
fn a_base_backup_streams_waits_for_its_wal_and_writes_backup_json_last() {
    let s = setup();
    let tar = cluster_tar(SYSTEM_ID, 2, 3, true);
    let config = s.cat("base.tar", &tar);
    s.store_wal(2..=2);
    let backup = BaseBackup::new(s.bucket.clone(), config);
    let running = std::thread::spawn(move || backup.run());
    // The tar is stored, and backup.json waits for segment 3.
    let deadline = Instant::now() + Duration::from_secs(10);
    while under_base(&s.paths()).is_empty() {
        assert!(Instant::now() < deadline, "no tar stored");
        std::thread::sleep(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_millis(200));
    let paths = s.paths();
    let base = under_base(&paths);
    assert_eq!(base.len(), 1, "{paths:?}");
    assert!(base[0].ends_with("/base.tar.zst.age"), "{paths:?}");
    assert!(!running.is_finished());
    s.store_wal(3..=3);
    let json = running.join().unwrap().expect("a base backup");

    let dir = format!("{}/base/{}", s.chain.root(), json.id);
    assert_eq!(json.format, 1);
    assert_eq!(json.label, format!("brocanth-{}", json.id));
    assert_eq!(json.object, "base.tar.zst.age");
    assert_eq!(json.system_identifier, SYSTEM_ID.to_string());
    assert_eq!(json.timeline, 1);
    assert_eq!(json.start_lsn, "0/2000028");
    assert_eq!(json.stop_lsn, "0/3000100");
    assert_eq!(json.start_wal, "000000010000000000000002");
    assert_eq!(json.stop_wal, "000000010000000000000003");
    assert_eq!(
        json.postgres_version,
        brocanth_db::embedded::POSTGRES_VERSION
    );
    assert_eq!(json.encryption, "age");
    assert_eq!(json.recipients, s.encryption().fingerprints());
    assert_eq!(json.recipients[0].len(), 16);
    assert!(json.started().unwrap() <= json.stopped().unwrap());
    assert_eq!(json.plain_bytes, tar.len() as u64);

    // The stored tar is the source's, whole, under the hash backup.json names.
    let stored = s.get(&format!("{dir}/base.tar.zst.age"));
    assert_eq!(stored.len() as u64, json.stored_bytes);
    assert_eq!(sha256_hex(&stored), json.sha256);
    assert!(stored.starts_with(b"age-encryption.org/v1"));
    let plain = decode(&stored, true, std::slice::from_ref(&s.key)).expect("decode");
    assert_eq!(plain, tar);
    // backup.json is plain JSON: a listing reads it with no identity.
    let marker: BackupJson =
        serde_json::from_slice(&s.get(&format!("{dir}/backup.json"))).expect("json");
    assert_eq!(marker, json);
    let listing = s.listing();
    assert_eq!(listing.backups, [json]);
    assert!(listing.incomplete.is_empty());
}

#[test]
fn unencrypted_is_zstd_alone() {
    let s = setup();
    let tar = cluster_tar(SYSTEM_ID, 2, 2, true);
    let mut config = s.cat("base.tar", &tar);
    config.encryption = Encryption::None;
    let name = WalName::parse(&segment_name(1, 2)).unwrap();
    let path = s.chain.wal_object(&name, &Encryption::None);
    s.block(
        s.bucket
            .put(&path, b"wal".as_slice().into(), PutOptions::new()),
    )
    .unwrap();
    let json = BaseBackup::new(s.bucket.clone(), config)
        .run()
        .expect("a base backup");
    assert_eq!(json.object, "base.tar.zst");
    assert_eq!(json.encryption, "none");
    assert!(json.recipients.is_empty());
    let stored = s.get(&format!("{}/base/{}/base.tar.zst", s.chain.root(), json.id));
    assert_eq!(decode(&stored, false, &[]).expect("decode"), tar);
}

#[test]
fn a_source_that_fails_stores_nothing_and_says_why() {
    let s = setup();
    let file = s.root.join("base.tar");
    std::fs::write(&file, cluster_tar(SYSTEM_ID, 2, 2, true)).unwrap();
    s.store_wal(2..=2);
    let config = s.config(&format!(
        "cat '{}'; echo 'pg_basebackup: error: connection lost' >&2; exit 3",
        file.display()
    ));
    let error = BaseBackup::new(s.bucket.clone(), config)
        .run()
        .expect_err("a failed source")
        .to_string();
    assert!(error.contains("connection lost"), "{error}");
    assert!(error.contains("\nhelp: "), "{error}");
    assert!(under_base(&s.paths()).is_empty(), "{:?}", s.paths());
}

#[test]
fn a_stream_without_a_manifest_or_not_a_tar_stores_nothing() {
    let s = setup();
    let config = s.cat("base.tar", &cluster_tar(SYSTEM_ID, 2, 2, false));
    let error = BaseBackup::new(s.bucket.clone(), config)
        .run()
        .expect_err("no manifest")
        .to_string();
    assert!(error.contains("backup_manifest"), "{error}");
    let config = s.cat("junk.tar", &[7u8; 4096]);
    let error = BaseBackup::new(s.bucket.clone(), config)
        .run()
        .expect_err("not a tar")
        .to_string();
    assert!(error.contains("not a tar"), "{error}");
    assert!(under_base(&s.paths()).is_empty(), "{:?}", s.paths());
}

#[test]
fn another_clusters_backup_gets_no_backup_json() {
    let s = setup();
    let config = s.cat("base.tar", &cluster_tar(SYSTEM_ID + 1, 2, 2, true));
    s.store_wal(2..=2);
    let error = BaseBackup::new(s.bucket.clone(), config)
        .run()
        .expect_err("another cluster")
        .to_string();
    assert!(error.contains("another cluster's"), "{error}");
    assert!(!s.paths().iter().any(|p| p.ends_with("backup.json")));
}

#[test]
fn a_source_that_sends_nothing_is_stopped_after_the_stall_timeout() {
    let s = setup();
    let mut config = s.config("sleep 30");
    config.stall_timeout = Duration::from_millis(300);
    let began = Instant::now();
    let error = BaseBackup::new(s.bucket.clone(), config)
        .run()
        .expect_err("stalled")
        .to_string();
    assert!(
        began.elapsed() < Duration::from_secs(10),
        "{:?}",
        began.elapsed()
    );
    assert!(error.contains("sent nothing"), "{error}");
    assert!(error.contains("wal-spool"), "{error}");
    assert!(under_base(&s.paths()).is_empty(), "{:?}", s.paths());
}

#[test]
fn wal_that_never_arrives_leaves_an_incomplete_directory_retention_deletes() {
    let s = setup();
    let mut config = s.cat("base.tar", &cluster_tar(SYSTEM_ID, 2, 3, true));
    config.wal_wait = Duration::from_millis(300);
    s.store_wal(2..=2);
    let error = BaseBackup::new(s.bucket.clone(), config.clone())
        .run()
        .expect_err("no WAL")
        .to_string();
    assert!(
        error.contains("000000010000000000000003") && error.contains("did not reach the store"),
        "{error}"
    );
    let listing = s.listing();
    assert!(listing.backups.is_empty());
    assert_eq!(listing.incomplete.len(), 1);
    // The next one completes, and its retention deletes the cut one.
    s.store_wal(3..=3);
    std::thread::sleep(Duration::from_millis(1100));
    let backup = BaseBackup::new(s.bucket.clone(), config);
    let json = backup.run().expect("a base backup");
    let plan = backup.retain().expect("retention");
    assert_eq!(plan.incomplete, listing.incomplete);
    let listing = s.listing();
    assert_eq!(listing.backups, [json]);
    assert!(listing.incomplete.is_empty());
}

/// Two base backups as an older process left them: `backup.json` with old
/// times, and a tar.
fn store_old_backup(s: &Setup, id: &str, days_ago: u64, start: u64) {
    let at = format_time(SystemTime::now() - Duration::from_secs(days_ago * 86_400));
    let json = BackupJson {
        format: 1,
        id: id.to_string(),
        label: format!("brocanth-{id}"),
        object: "base.tar.zst.age".to_string(),
        postgres_version: "18.7.0".to_string(),
        system_identifier: SYSTEM_ID.to_string(),
        timeline: 1,
        start_lsn: format!("0/{:X}", start * WAL_SEGMENT_SIZE + 0x28),
        stop_lsn: format!("0/{:X}", start * WAL_SEGMENT_SIZE + 0x100),
        start_wal: segment_name(1, start),
        stop_wal: segment_name(1, start),
        start_time: at.clone(),
        stop_time: at,
        plain_bytes: 3,
        stored_bytes: 3,
        sha256: String::new(),
        encryption: "age".to_string(),
        recipients: Vec::new(),
    };
    s.block(async {
        s.bucket
            .put(
                &s.chain.base_object(id, &s.encryption()),
                b"tar".as_slice().into(),
                PutOptions::new(),
            )
            .await?;
        s.bucket
            .put(
                &s.chain.backup_json(id),
                serde_json::to_vec(&json).unwrap().into(),
                PutOptions::new(),
            )
            .await
    })
    .expect("an old backup");
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn the_scheduler_takes_a_due_backup_and_retention_drops_the_old_ones() {
    let s = setup();
    store_old_backup(&s, "20260101T020000Z", 20, 2);
    store_old_backup(&s, "20260110T020000Z", 10, 4);
    s.store_wal(1..=7);
    s.store_wal_name("00000002.history");
    let mut config = s.cat("base.tar", &cluster_tar(SYSTEM_ID, 6, 7, true));
    config.every = Duration::from_secs(3600);
    config.retention = Retention { days: 7, min: 1 };
    let scheduler = BaseBackups::start(s.bucket.clone(), config).expect("a scheduler");
    wait_until("one base backup", || {
        scheduler.status().completed_total == 1
    });
    wait_until("retention", || s.listing().backups.len() == 1);
    // Due once: the next check finds a fresh backup.
    std::thread::sleep(Duration::from_millis(300));
    let status = scheduler.status();
    assert_eq!(status.completed_total, 1, "{status:?}");
    assert_eq!(status.failures_total, 0, "{status:?}");
    assert!(!status.running);
    assert!(status.last_duration.is_some());
    let last = status.last.expect("the last backup");
    scheduler.stop();

    let listing = s.listing();
    assert_eq!(listing.backups, std::slice::from_ref(&last));
    let wal: Vec<&str> = listing.wal.iter().map(|w| w.name.as_str()).collect();
    assert_eq!(
        wal,
        [
            "000000010000000000000006",
            "000000010000000000000007",
            "00000002.history"
        ]
    );
    assert!(
        !s.paths().iter().any(|p| p.contains("2026010")),
        "{:?}",
        s.paths()
    );
    let log = s.log.lock().unwrap().join("\n");
    assert!(
        log.contains(&format!("base backup {} stored", last.id)),
        "{log}"
    );
    assert!(log.contains("retention dropped 2 base backup(s)"), "{log}");

    // db-backups reads it back with no identity.
    let report = db_backups(s.bucket.clone(), "app").expect("a report");
    assert!(report.contains("1 chain(s) under \"app\""), "{report}");
    assert!(
        report.contains(&format!("chain app/pg18-{SYSTEM_ID}")),
        "{report}"
    );
    assert!(report.contains(&last.id), "{report}");
    assert!(report.contains("WAL: 2 segments"), "{report}");
    assert!(
        report.contains(&format!(
            "recovery window: from {} to the end of 000000010000000000000007",
            last.stop_time
        )),
        "{report}"
    );
    assert!(!report.contains("gap"), "{report}");
}

#[test]
fn the_scheduler_waits_while_the_newest_backup_is_fresh_and_a_stop_ends_a_backup() {
    let s = setup();
    store_old_backup(&s, "20260101T020000Z", 0, 2);
    let mut config = s.config("sleep 30");
    config.every = Duration::from_secs(3600);
    let scheduler = BaseBackups::start(s.bucket.clone(), config.clone()).expect("a scheduler");
    // The first listing sets `last`; a slow machine takes its time.
    wait_until("the first listing", || scheduler.status().last.is_some());
    // A few more checks find it fresh: no backup starts.
    std::thread::sleep(Duration::from_millis(300));
    let status = scheduler.status();
    assert!(!status.running, "{status:?}");
    assert_eq!(status.completed_total, 0, "{status:?}");
    assert_eq!(
        status.last.map(|b| b.id).as_deref(),
        Some("20260101T020000Z")
    );
    scheduler.stop();

    // Due: a backup starts on a source that hangs, and a stop ends it at once.
    config.every = Duration::from_secs(60);
    config.timeline = 2;
    let scheduler = BaseBackups::start(s.bucket.clone(), config).expect("a scheduler");
    wait_until("a running backup", || scheduler.status().running);
    let began = Instant::now();
    scheduler.stop();
    assert!(
        began.elapsed() < Duration::from_secs(5),
        "{:?}",
        began.elapsed()
    );
    assert_eq!(s.listing().backups.len(), 1);
}

#[test]
fn db_backups_names_an_empty_store_gaps_and_incomplete_directories() {
    let s = setup();
    let report = db_backups(s.bucket.clone(), "").expect("a report");
    assert!(
        report.contains("no backup chain under the store's root"),
        "{report}"
    );
    assert!(report.contains("help: "), "{report}");

    store_old_backup(&s, "20260101T020000Z", 1, 2);
    s.store_wal(2..=3);
    s.store_wal(5..=6);
    let incomplete = s.chain.base_object("20260102T020000Z", &s.encryption());
    s.block(
        s.bucket
            .put(&incomplete, b"cut".as_slice().into(), PutOptions::new()),
    )
    .unwrap();
    let report = db_backups(s.bucket.clone(), "/app/").expect("a report");
    assert!(report.contains("20260101T020000Z  timeline 1"), "{report}");
    assert!(
        report.contains("incomplete: 20260102T020000Z has no backup.json"),
        "{report}"
    );
    assert!(
        report.contains("to the end of 000000010000000000000003"),
        "{report}"
    );
    assert!(
        report.contains("gap: 000000010000000000000004 is missing"),
        "{report}"
    );
    assert!(report.contains("WAL: 4 segments"), "{report}");
    // Another prefix holds nothing.
    let other = db_backups(s.bucket.clone(), "elsewhere").expect("a report");
    assert!(other.contains("no backup chain"), "{other}");
}

/// A bucket that deletes one object right after a list, as retention does
/// while a listing reads.
struct DeletesAfterList {
    inner: Arc<dyn Bucket>,
    delete: ObjectPath,
}

#[async_trait::async_trait]
impl Bucket for DeletesAfterList {
    async fn put(
        &self,
        path: &ObjectPath,
        body: Body,
        options: PutOptions,
    ) -> Result<ObjectHead, StorageError> {
        self.inner.put(path, body, options).await
    }

    async fn get(
        &self,
        path: &ObjectPath,
        range: Option<ByteRange>,
    ) -> Result<GetObject, StorageError> {
        self.inner.get(path, range).await
    }

    async fn head(&self, path: &ObjectPath) -> Result<ObjectHead, StorageError> {
        self.inner.head(path).await
    }

    async fn delete(&self, path: &ObjectPath) -> Result<(), StorageError> {
        self.inner.delete(path).await
    }

    async fn list(&self, prefix: &str) -> Result<Vec<Listed>, StorageError> {
        let listed = self.inner.list(prefix).await?;
        self.inner.delete(&self.delete).await?;
        Ok(listed)
    }

    async fn signed_url(
        &self,
        method: SignedMethod,
        path: &ObjectPath,
        ttl: Duration,
        overrides: &SignedGet,
    ) -> Result<Option<String>, StorageError> {
        self.inner.signed_url(method, path, ttl, overrides).await
    }

    async fn probe(&self) -> Result<(), StorageError> {
        self.inner.probe().await
    }
}

#[test]
fn a_backup_json_retention_deletes_during_a_listing_reads_as_incomplete() {
    let s = setup();
    store_old_backup(&s, "20260101T020000Z", 20, 2);
    store_old_backup(&s, "20260110T020000Z", 10, 4);
    let racing = DeletesAfterList {
        inner: s.bucket.clone(),
        delete: s.chain.backup_json("20260101T020000Z"),
    };
    let listing = s
        .block(ChainListing::read(&racing, &s.chain))
        .expect("a listing");
    let ids: Vec<&str> = listing.backups.iter().map(|b| b.id.as_str()).collect();
    assert_eq!(ids, ["20260110T020000Z"]);
    assert_eq!(listing.incomplete, ["20260101T020000Z"]);
    assert!(listing.damaged.is_empty(), "{:?}", listing.damaged);
}
