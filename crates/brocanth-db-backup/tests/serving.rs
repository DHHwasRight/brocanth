//! `Backups`, the two tasks the generated plugin starts: the archiver sends
//! the spool, the fence stops the scheduler and sets the flag `/readyz`
//! reads, and a stop ends both. Over `FsBucket`, with no Postgres.

mod common;

use std::process::Command;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use brocanth_db_backup::{Backups, BaseBackupConfig, BaseSource};
use brocanth_storage::{Bucket, FsBucket, PutOptions};
use common::*;

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn the_fence_stops_the_base_backups_and_sets_the_flag() {
    let dir = tempfile::tempdir().expect("a directory");
    let bucket: Arc<dyn Bucket> =
        Arc::new(FsBucket::open(dir.path().join("store")).expect("a bucket"));
    let spool = dir.path().join("wal-spool");
    std::fs::create_dir_all(&spool).unwrap();
    let key = age::x25519::Identity::generate();
    let (mut archiver, lines) = config(&spool, "serving", &key);
    archiver.poll = Duration::from_millis(20);
    archiver.fence_every = Duration::from_millis(50);
    let theirs: Arc<Mutex<Vec<u32>>> = Arc::default();
    let seen = theirs.clone();
    archiver.on_fence = Some(Arc::new(move |t| seen.lock().unwrap().push(t)));
    // A source that fails at once: the scheduler then waits to retry.
    let mut base = BaseBackupConfig::new(
        archiver.chain.clone(),
        1,
        archiver.encryption.clone(),
        BaseSource::command(|_| Command::new("false")),
    );
    base.check_every = Duration::from_millis(20);
    base.log = archiver.log.clone();

    let backups = Backups::start(Arc::clone(&bucket), archiver, base).expect("started");
    assert!(!backups.is_fenced());
    assert!(backups.base_status().is_some(), "the scheduler runs");

    // The archiver sends what the spool holds.
    write(&spool, "000000010000000000000001", &wal_bytes(1));
    wait_until("the archiver", || {
        backups.archiver_status().map(|s| s.archived_total) == Some(1)
    });

    // Another server takes timeline 2 of this chain.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime
        .block_on(bucket.put(
            &object("serving", "00000002.history.zst"),
            b"taken".to_vec().into(),
            PutOptions::new(),
        ))
        .expect("a put");
    let fenced = backups.fenced();
    wait_until("the fence", || fenced.load(Ordering::Acquire));
    wait_until("the caller's on_fence", || {
        !theirs.lock().unwrap().is_empty()
    });
    assert!(backups.is_fenced());
    assert!(
        backups.base_status().is_none(),
        "the fence stopped the scheduler"
    );
    assert_eq!(
        *theirs.lock().unwrap(),
        [2],
        "the caller's on_fence runs too"
    );
    assert!(
        lines
            .lock()
            .unwrap()
            .iter()
            .any(|l| l.contains("timeline 2") && l.contains("help:")),
        "{lines:?}"
    );
    let started = Instant::now();
    backups.stop();
    assert!(started.elapsed() < Duration::from_secs(5), "a prompt stop");
}

#[test]
fn a_stop_ends_both_tasks_promptly() {
    let dir = tempfile::tempdir().expect("a directory");
    let bucket: Arc<dyn Bucket> =
        Arc::new(FsBucket::open(dir.path().join("store")).expect("a bucket"));
    let spool = dir.path().join("wal-spool");
    std::fs::create_dir_all(&spool).unwrap();
    let key = age::x25519::Identity::generate();
    let (archiver, _lines) = config(&spool, "stop", &key);
    // A source that sends nothing: a base backup in flight at the stop.
    let base = BaseBackupConfig::new(
        archiver.chain.clone(),
        1,
        archiver.encryption.clone(),
        BaseSource::command(|_| {
            let mut sleep = Command::new("sleep");
            sleep.arg("30");
            sleep
        }),
    );
    let backups = Backups::start(bucket, archiver, base).expect("started");
    wait_until("a running base backup", || {
        backups.base_status().is_some_and(|s| s.running)
    });
    let started = Instant::now();
    backups.stop();
    assert!(started.elapsed() < Duration::from_secs(5), "a prompt stop");
}
