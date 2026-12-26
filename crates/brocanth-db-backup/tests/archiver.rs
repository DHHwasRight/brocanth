//! The uploader against `FsBucket`, with synthetic spool files: order,
//! retry, create-only with the same and another hash, a crash between put
//! and delete, the fence, the lag and spool reports, and the archiver's
//! thread. No Postgres, no network: each pull request runs it.

mod common;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use brocanth_db_backup::{Archiver, ArchiverState, Uploader};
use brocanth_storage::bucket::{GetObject, Listed, ObjectHead, SignedGet, SignedMethod};
use brocanth_storage::{Body, Bucket, ByteRange, FsBucket, ObjectPath, PutOptions, StorageError};
use common::*;

fn disk() -> (tempfile::TempDir, Arc<dyn Bucket>, std::path::PathBuf) {
    let dir = tempfile::tempdir().expect("a directory");
    let bucket = FsBucket::open(dir.path().join("store")).expect("a bucket");
    let spool = dir.path().join("wal-spool");
    std::fs::create_dir_all(&spool).unwrap();
    (dir, Arc::new(bucket), spool)
}

#[tokio::test]
async fn each_file_goes_to_the_store_once_and_leaves_the_spool() {
    let (_dir, bucket, spool) = disk();
    sends_each_file_once(bucket, "prod/app", &spool).await;
}

#[tokio::test]
async fn a_file_archived_again_after_a_crash_is_a_success() {
    let (_dir, bucket, spool) = disk();
    a_retry_of_the_same_file_succeeds(bucket, "", &spool).await;
}

#[tokio::test]
async fn other_bytes_under_a_stored_name_stop_the_uploader() {
    let (_dir, bucket, spool) = disk();
    other_bytes_under_a_stored_name_halt(bucket, "", &spool).await;
}

#[tokio::test]
async fn a_higher_timeline_in_the_chain_trips_the_fence() {
    let (_dir, bucket, spool) = disk();
    a_higher_timeline_fences(bucket, "fence", &spool).await;
}

/// A bucket that fails every call while `down` is set, and records the
/// order of the puts.
struct Flaky {
    inner: Arc<dyn Bucket>,
    down: AtomicBool,
    puts: Mutex<Vec<String>>,
    /// Fails the put after this many succeed, once; `usize::MAX`: never.
    fail_after: AtomicUsize,
}

impl Flaky {
    fn new(inner: Arc<dyn Bucket>) -> Arc<Self> {
        Arc::new(Self {
            inner,
            down: AtomicBool::new(false),
            puts: Mutex::default(),
            fail_after: AtomicUsize::new(usize::MAX),
        })
    }

    fn check(&self) -> Result<(), StorageError> {
        if self.down.load(Ordering::SeqCst) {
            return Err(StorageError::backend("the store does not answer"));
        }
        Ok(())
    }
}

#[async_trait]
impl Bucket for Flaky {
    async fn put(
        &self,
        path: &ObjectPath,
        body: Body,
        options: PutOptions,
    ) -> Result<ObjectHead, StorageError> {
        self.check()?;
        let left = self.fail_after.load(Ordering::SeqCst);
        if left == 0 {
            self.fail_after.store(usize::MAX, Ordering::SeqCst);
            return Err(StorageError::backend("a put cut short"));
        }
        if left != usize::MAX {
            self.fail_after.store(left - 1, Ordering::SeqCst);
        }
        self.puts.lock().unwrap().push(path.to_string());
        self.inner.put(path, body, options).await
    }

    async fn get(
        &self,
        path: &ObjectPath,
        range: Option<ByteRange>,
    ) -> Result<GetObject, StorageError> {
        self.check()?;
        self.inner.get(path, range).await
    }

    async fn head(&self, path: &ObjectPath) -> Result<ObjectHead, StorageError> {
        self.check()?;
        self.inner.head(path).await
    }

    async fn delete(&self, path: &ObjectPath) -> Result<(), StorageError> {
        self.check()?;
        self.inner.delete(path).await
    }

    async fn list(&self, prefix: &str) -> Result<Vec<Listed>, StorageError> {
        self.check()?;
        self.inner.list(prefix).await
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
        self.check()
    }
}

#[tokio::test]
async fn files_go_oldest_first_and_a_failure_keeps_the_rest_for_the_next_pass() {
    let (_dir, inner, spool) = disk();
    let flaky = Flaky::new(inner);
    let key = age::x25519::Identity::generate();
    let (config, lines) = config(&spool, "", &key);
    // Written newest first: the order comes from the names.
    for name in [
        "000000020000000000000005",
        "00000002.history",
        "000000010000000000000004.partial",
        "000000010000000000000004",
        "000000010000000000000003",
    ] {
        write(&spool, name, &wal_bytes(1));
    }
    flaky.fail_after.store(2, Ordering::SeqCst);
    let mut uploader = Uploader::new(flaky.clone(), config);
    let pass = uploader.pass().await;
    assert_eq!(pass.uploaded, 2);
    assert!(pass.failed);
    assert_eq!(
        spool_names(&spool),
        [
            "000000010000000000000004.partial",
            "00000002.history",
            "000000020000000000000005"
        ],
        "a failure keeps its file and every later one"
    );
    let status = uploader.status();
    assert_eq!(status.failures_total, 1);
    assert!(status
        .last_error
        .as_deref()
        .is_some_and(|e| e.contains("000000010000000000000004.partial")));
    let pass = uploader.pass().await;
    assert_eq!(pass.uploaded, 3);
    assert!(!pass.failed);
    assert_eq!(uploader.status().last_error, None);
    let puts: Vec<String> = flaky
        .puts
        .lock()
        .unwrap()
        .iter()
        .map(|p| p.rsplit('/').next().unwrap().to_string())
        .collect();
    assert_eq!(
        puts,
        [
            "000000010000000000000003.zst.age",
            "000000010000000000000004.zst.age",
            "000000010000000000000004.partial.zst.age",
            "00000002.history.zst.age",
            "000000020000000000000005.zst.age",
        ]
    );
    let logged = lines.lock().unwrap().join("\n");
    assert!(
        logged.contains("could not send 000000010000000000000004.partial"),
        "{logged}"
    );
    assert!(logged.contains("the store takes WAL again"), "{logged}");
}

#[tokio::test]
async fn a_store_outage_reports_the_lag_each_minute_and_the_backlog_drains_after() {
    let (_dir, inner, spool) = disk();
    let flaky = Flaky::new(inner);
    let key = age::x25519::Identity::generate();
    let (mut config, lines) = config(&spool, "", &key);
    config.spool_warn = 1_000_000;
    for (i, name) in ["000000010000000000000001", "000000010000000000000002"]
        .iter()
        .enumerate()
    {
        write(&spool, name, &wal_bytes(i as u8));
    }
    // The oldest file waited 20 minutes: past `max_archive_lag` (15).
    let old = SystemTime::now() - Duration::from_secs(20 * 60);
    std::fs::File::options()
        .write(true)
        .open(spool.join("000000010000000000000001"))
        .unwrap()
        .set_modified(old)
        .unwrap();
    flaky.down.store(true, Ordering::SeqCst);
    let mut uploader = Uploader::new(flaky.clone(), config);
    assert!(uploader.pass().await.failed);
    assert!(uploader.pass().await.failed);
    let status = uploader.status();
    assert_eq!(
        status.state,
        ArchiverState::Running,
        "an outage halts nothing"
    );
    assert!(status.lag >= Duration::from_secs(20 * 60), "{status:?}");
    assert_eq!(status.spool_files, 2);
    assert_eq!(status.spool_bytes, 2 << 20);
    assert_eq!(status.failures_total, 2);
    {
        let lines = lines.lock().unwrap();
        let count = |needle: &str| {
            lines
                .iter()
                .filter(|l| l.starts_with(needle) || l.contains(&format!(" {needle}")))
                .count()
        };
        assert_eq!(
            count("db_embedded_backup: could not send"),
            1,
            "one line per outage: {lines:?}"
        );
        assert_eq!(
            count("past `max_archive_lag`"),
            1,
            "one per minute: {lines:?}"
        );
        assert_eq!(count("past `spool_warn`"), 1, "one per minute: {lines:?}");
        let lag = lines
            .iter()
            .find(|l| l.contains("past `max_archive_lag`"))
            .unwrap();
        assert!(lag.contains("the store does not answer"), "{lag}");
        assert!(lag.contains("help: "), "{lag}");
        assert!(lag.contains("keeps serving"), "{lag}");
    }
    flaky.down.store(false, Ordering::SeqCst);
    let pass = uploader.pass().await;
    assert_eq!(pass.uploaded, 2, "the backlog drains in one pass");
    let status = uploader.status();
    assert_eq!(status.lag, Duration::ZERO);
    assert_eq!(status.spool_files, 0);
    let logged = lines.lock().unwrap().join("\n");
    assert!(logged.contains("the store takes WAL again"), "{logged}");
    assert!(logged.contains("back under `max_archive_lag`"), "{logged}");
}

#[tokio::test]
async fn an_object_left_without_its_hash_is_written_again() {
    let (_dir, bucket, spool) = disk();
    let key = age::x25519::Identity::generate();
    let (config, lines) = config(&spool, "", &key);
    let path = object("", "000000010000000000000001.zst.age");
    // A crash between a disk store's object and its metadata.
    bucket
        .put(&path, b"half".to_vec().into(), PutOptions::new())
        .await
        .unwrap();
    write(&spool, "000000010000000000000001", &wal_bytes(1));
    let mut uploader = Uploader::new(bucket.clone(), config);
    assert_eq!(uploader.pass().await.uploaded, 1);
    let stored = bucket.get(&path, None).await.unwrap();
    assert!(stored
        .head
        .metadata
        .contains_key(brocanth_db_backup::PLAIN_SHA256));
    let bytes = stored.bytes().await.unwrap();
    assert_eq!(
        brocanth_db_backup::decode(&bytes, true, &[key]).unwrap(),
        wal_bytes(1)
    );
    assert!(lines.lock().unwrap().join("\n").contains("written again"));
}

#[tokio::test]
async fn temporary_and_stray_files_are_left_alone() {
    let (_dir, bucket, spool) = disk();
    let key = age::x25519::Identity::generate();
    let (config, lines) = config(&spool, "", &key);
    write(
        &spool,
        "archtemp.000000010000000000000001.42.1765000000",
        b"half a copy",
    );
    write(&spool, "notes.txt", b"hello");
    write(&spool, "000000010000000000000001", &wal_bytes(1));
    let mut uploader = Uploader::new(bucket, config);
    assert_eq!(uploader.pass().await.uploaded, 1);
    assert_eq!(uploader.pass().await.uploaded, 0);
    assert_eq!(
        spool_names(&spool),
        [
            "archtemp.000000010000000000000001.42.1765000000",
            "notes.txt"
        ]
    );
    assert_eq!(uploader.status().spool_files, 0, "only WAL counts");
    let lines = lines.lock().unwrap();
    assert_eq!(
        lines.iter().filter(|l| l.contains("notes.txt")).count(),
        1,
        "a stray file is named once: {lines:?}"
    );
}

#[test]
fn the_archiver_thread_sends_files_as_they_come_and_stops() {
    let (_dir, bucket, spool) = disk();
    let key = age::x25519::Identity::generate();
    let (mut config, _lines) = config(&spool, "", &key);
    config.poll = Duration::from_millis(20);
    let archiver = Archiver::start(bucket.clone(), config).expect("it starts");
    write(&spool, "000000010000000000000001", &wal_bytes(1));
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while archiver.status().archived_total < 1 {
        assert!(
            std::time::Instant::now() < deadline,
            "{:?}",
            archiver.status()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    write(&spool, "000000010000000000000002", &wal_bytes(2));
    while archiver.status().archived_total < 2 {
        assert!(
            std::time::Instant::now() < deadline,
            "{:?}",
            archiver.status()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(spool_names(&spool).is_empty());
    let started = std::time::Instant::now();
    archiver.stop();
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "a stop is prompt"
    );
}

#[test]
fn a_stop_during_an_outage_is_prompt_and_keeps_the_spool() {
    let (_dir, inner, spool) = disk();
    let flaky = Flaky::new(inner);
    flaky.down.store(true, Ordering::SeqCst);
    let key = age::x25519::Identity::generate();
    let (mut config, _lines) = config(&spool, "", &key);
    config.poll = Duration::from_millis(20);
    write(&spool, "000000010000000000000001", &wal_bytes(1));
    let archiver = Archiver::start(flaky, config).expect("it starts");
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    // The first failure can be the fence's listing, before the first pass
    // counts the spool: wait for the failed put.
    while !archiver
        .status()
        .last_error
        .is_some_and(|e| e.contains("could not send"))
    {
        assert!(
            std::time::Instant::now() < deadline,
            "{:?}",
            archiver.status()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let status = archiver.status();
    assert_eq!(status.state, ArchiverState::Running);
    assert_eq!(status.spool_files, 1);
    let started = std::time::Instant::now();
    archiver.stop();
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "a backoff does not delay a stop"
    );
    assert_eq!(spool_names(&spool), ["000000010000000000000001"]);
}
