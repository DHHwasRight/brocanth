//! The uploader scenarios every bucket runs: the disk in tests/archiver.rs,
//! the clouds in tests/clouds.rs. Synthetic spool files, no Postgres.
#![allow(dead_code)]

use std::path::Path;
use std::sync::{Arc, Mutex};

use brocanth_db::embedded::ClusterIdentity;
use brocanth_db_backup::{
    decode, sha256_hex, ArchiverConfig, ArchiverState, Chain, Encryption, Uploader, PLAIN_SHA256,
    SHA256,
};
use brocanth_storage::{Bucket, ObjectPath, PutOptions};

/// A cluster that never ran: the layout needs only its numbers.
pub fn identity(timeline: u32) -> ClusterIdentity {
    ClusterIdentity {
        system_identifier: 7_441_892_203_011_542_817,
        timeline,
        major: 18,
    }
}

/// The bytes of a WAL file: a little noise, then zeros, as a switched
/// segment is. 1 MiB: the uploader does not read the size.
pub fn wal_bytes(seed: u8) -> Vec<u8> {
    let mut bytes = vec![0u8; 1 << 20];
    for (i, b) in bytes.iter_mut().take(4096).enumerate() {
        *b = (i as u8).wrapping_mul(31).wrapping_add(seed);
    }
    bytes
}

/// The log lines the uploader wrote.
pub type Lines = Arc<Mutex<Vec<String>>>;

/// A config with `age` to `recipient`, logging into the returned lines.
pub fn config(
    spool: &Path,
    prefix: &str,
    recipient: &age::x25519::Identity,
) -> (ArchiverConfig, Lines) {
    let chain = Chain::new(prefix, &identity(1)).expect("a chain");
    let mut config = ArchiverConfig::new(
        spool.to_path_buf(),
        chain,
        1,
        Encryption::Age(vec![recipient.to_public()]),
    );
    let lines: Lines = Arc::default();
    let sink = lines.clone();
    config.log = Arc::new(move |line: &str| sink.lock().unwrap().push(line.to_string()));
    (config, lines)
}

pub fn write(spool: &Path, name: &str, bytes: &[u8]) {
    std::fs::create_dir_all(spool).unwrap();
    std::fs::write(spool.join(name), bytes).unwrap();
}

pub fn spool_names(spool: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(spool)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

pub fn object(prefix: &str, file: &str) -> ObjectPath {
    let chain = Chain::new(prefix, &identity(1)).expect("a chain");
    ObjectPath::parse(&format!("{}{file}", chain.wal_prefix())).expect("a path")
}

/// Every file goes to the store once, decodes to the spool's bytes with
/// the identity, carries both hashes, and leaves the spool.
pub async fn sends_each_file_once(bucket: Arc<dyn Bucket>, prefix: &str, spool: &Path) {
    let key = age::x25519::Identity::generate();
    let (config, _lines) = config(spool, prefix, &key);
    let files = [
        ("000000010000000000000001", wal_bytes(1)),
        ("000000010000000000000002", wal_bytes(2)),
        (
            "000000010000000000000002.00000028.backup",
            b"START WAL LOCATION: 0/2000028\n".to_vec(),
        ),
        ("000000010000000000000003", wal_bytes(3)),
    ];
    for (name, bytes) in &files {
        write(spool, name, bytes);
    }
    let mut uploader = Uploader::new(bucket.clone(), config);
    let pass = uploader.pass().await;
    assert_eq!(pass.uploaded, files.len(), "{:?}", uploader.status());
    assert!(!pass.failed);
    assert!(spool_names(spool).is_empty(), "the spool is empty");
    let status = uploader.status();
    assert_eq!(status.archived_total, files.len() as u64);
    assert_eq!(
        status.last_archived.as_deref(),
        Some("000000010000000000000003")
    );
    assert_eq!(status.lag, std::time::Duration::ZERO);
    assert_eq!(status.spool_bytes, 0);
    for (name, bytes) in &files {
        let path = object(prefix, &format!("{name}.zst.age"));
        let stored = bucket.get(&path, None).await.expect("stored");
        let head = stored.head.clone();
        let stored = stored.bytes().await.expect("bytes");
        assert_eq!(head.metadata.get(PLAIN_SHA256), Some(&sha256_hex(bytes)));
        assert_eq!(head.metadata.get(SHA256), Some(&sha256_hex(&stored)));
        assert!(stored.len() < 8 * 1024, "{name} is {} bytes", stored.len());
        assert_eq!(
            &decode(&stored, true, std::slice::from_ref(&key)).expect("decode"),
            bytes
        );
    }
    // A second pass has nothing to send.
    assert_eq!(uploader.pass().await.uploaded, 0);
}

/// Postgres archives a file again after a crash (between the put and the
/// deletion, or before it marked the file done): the store has it, so
/// the put is a success and the spool file goes.
pub async fn a_retry_of_the_same_file_succeeds(
    bucket: Arc<dyn Bucket>,
    prefix: &str,
    spool: &Path,
) {
    let key = age::x25519::Identity::generate();
    let (config, _lines) = config(spool, prefix, &key);
    let mut uploader = Uploader::new(bucket.clone(), config);
    write(spool, "000000010000000000000007", &wal_bytes(7));
    assert_eq!(uploader.pass().await.uploaded, 1);
    let path = object(prefix, "000000010000000000000007.zst.age");
    let first = bucket
        .get(&path, None)
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    write(spool, "000000010000000000000007", &wal_bytes(7));
    let pass = uploader.pass().await;
    assert_eq!(pass.uploaded, 1);
    assert!(!pass.failed);
    assert!(spool_names(spool).is_empty());
    assert_eq!(uploader.status().state, ArchiverState::Running);
    assert_eq!(uploader.status().archived_total, 2);
    // Never overwritten: the first ciphertext stays.
    let after = bucket
        .get(&path, None)
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    assert_eq!(first, after);
}

/// Two servers write one chain: the same name with other bytes stops the
/// uploader, and the spool keeps the file.
pub async fn other_bytes_under_a_stored_name_halt(
    bucket: Arc<dyn Bucket>,
    prefix: &str,
    spool: &Path,
) {
    let key = age::x25519::Identity::generate();
    let (config, lines) = config(spool, prefix, &key);
    let mut uploader = Uploader::new(bucket.clone(), config);
    write(spool, "000000010000000000000009", &wal_bytes(9));
    assert_eq!(uploader.pass().await.uploaded, 1);
    write(spool, "000000010000000000000009", &wal_bytes(99));
    write(spool, "00000001000000000000000A", &wal_bytes(10));
    let pass = uploader.pass().await;
    assert!(pass.failed);
    assert_eq!(pass.uploaded, 0);
    assert!(matches!(
        uploader.status().state,
        ArchiverState::Halted { ref reason } if reason.contains("two servers")
    ));
    assert_eq!(
        spool_names(spool),
        ["000000010000000000000009", "00000001000000000000000A"]
    );
    let logged = lines.lock().unwrap().join("\n");
    assert!(logged.contains("two servers write the chain"), "{logged}");
    assert!(
        logged.contains("help: stop one of the two servers"),
        "{logged}"
    );
    // Halted: nothing more is sent, the spool is still measured.
    let pass = uploader.pass().await;
    assert_eq!(pass.uploaded, 0);
    assert_eq!(uploader.status().spool_files, 2);
    assert!(bucket
        .head(&object(prefix, "00000001000000000000000A.zst.age"))
        .await
        .is_err());
}

/// A history file of a higher timeline in the chain trips the fence once;
/// the server's own history file in its spool does not.
pub async fn a_higher_timeline_fences(bucket: Arc<dyn Bucket>, prefix: &str, spool: &Path) {
    let key = age::x25519::Identity::generate();
    let (mut config, lines) = config(spool, prefix, &key);
    let fenced: Arc<Mutex<Vec<u32>>> = Arc::default();
    let seen = fenced.clone();
    config.on_fence = Some(Arc::new(move |t| seen.lock().unwrap().push(t)));
    let mut uploader = Uploader::new(bucket.clone(), config);
    assert!(
        !uploader.check_fence().await,
        "an empty chain fences nothing"
    );

    // This server promotes: its own timeline 2 history goes through the
    // spool, and the fence looks for timeline 3.
    write(
        spool,
        "00000002.history",
        b"1\t0/3000000\tno recovery target specified\n",
    );
    write(spool, "000000020000000000000003", &wal_bytes(3));
    assert_eq!(uploader.pass().await.uploaded, 2);
    assert_eq!(uploader.status().timeline, 2);
    assert!(
        !uploader.check_fence().await,
        "its own timeline fences nothing"
    );

    // Another server takes timeline 3 of this chain.
    bucket
        .put(
            &object(prefix, "00000003.history.zst"),
            b"stolen".to_vec().into(),
            PutOptions::new(),
        )
        .await
        .expect("a put");
    assert!(uploader.check_fence().await);
    assert!(uploader.check_fence().await, "a fence stays");
    assert_eq!(*fenced.lock().unwrap(), [3], "on_fence runs once");
    let status = uploader.status();
    assert!(status.fenced());
    assert_eq!(status.state, ArchiverState::Fenced { timeline: 3 });
    write(spool, "000000020000000000000004", &wal_bytes(4));
    assert_eq!(
        uploader.pass().await.uploaded,
        0,
        "a fenced uploader sends nothing"
    );
    let logged = lines.lock().unwrap().join("\n");
    assert!(
        logged.contains("another server took over this chain"),
        "{logged}"
    );
}
