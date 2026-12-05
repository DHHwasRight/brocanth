//! The memory a stream holds has a bound that does not grow with the
//! object (`docs/object-storage.md` §13.8, D77).
//!
//! A test binary of its own, because it installs a global allocator that
//! counts live bytes and their peak. nextest runs each test in a process of
//! its own, so each test has its own peak; under `cargo test` a lock runs
//! them one at a time. Each test warms up, takes the live bytes as its
//! baseline, then moves an object much larger than its bound and reads it
//! back through `open` into a hasher. It asserts on the peak above the
//! baseline.
//!
//! The source allocates each 64 KiB chunk afresh and lets it go when the
//! store drops it, as a socket does. A store that keeps the chunks, even
//! without a copy, then shows in the peak.
//!
//! The disk rows always run. The cloud rows run with
//! `BROCANTH_STORAGE_TEST_S3`, `_GCS` and `_AZURE`, the Postgres row with
//! `BROCANTH_TEST_DATABASE_URL` (feature `postgres`), as the conformance
//! suite does. `BROCANTH_STREAM_MEMORY_MIB` sets the size (256 by default;
//! the nightly job may ask for 1024).

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use brocanth_storage::{ByteRange, ByteStream, ObjectInfo, Storage, StorageError};
use bytes::Bytes;
use sha2::{Digest, Sha256};

// ---------------------------------------------------------------------------
// The counting allocator
// ---------------------------------------------------------------------------

struct Counting;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

// SAFETY: every call goes to `System` unchanged; the counters are atomics
// and allocate nothing.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's contract, passed on.
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            let live = LIVE.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
            PEAK.fetch_max(live, Ordering::Relaxed);
        }
        ptr
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's contract, passed on.
        let ptr = unsafe { System.alloc_zeroed(layout) };
        if !ptr.is_null() {
            let live = LIVE.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
            PEAK.fetch_max(live, Ordering::Relaxed);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller's contract, passed on.
        unsafe { System.dealloc(ptr, layout) };
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: the caller's contract, passed on.
        let new = unsafe { System.realloc(ptr, layout, new_size) };
        if !new.is_null() {
            if new_size >= layout.size() {
                let grown = new_size - layout.size();
                let live = LIVE.fetch_add(grown, Ordering::Relaxed) + grown;
                PEAK.fetch_max(live, Ordering::Relaxed);
            } else {
                LIVE.fetch_sub(layout.size() - new_size, Ordering::Relaxed);
            }
        }
        new
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

const MIB: u64 = 1024 * 1024;

/// One measure at a time under `cargo test`, where the tests share a
/// process. Under nextest each has its own.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// The live bytes now, as the baseline, with the peak reset to it.
fn baseline() -> usize {
    let live = LIVE.load(Ordering::SeqCst);
    PEAK.store(live, Ordering::SeqCst);
    live
}

/// The peak above `base`, in bytes.
fn above(base: usize) -> u64 {
    PEAK.load(Ordering::SeqCst).saturating_sub(base) as u64
}

fn size() -> u64 {
    std::env::var("BROCANTH_STREAM_MEMORY_MIB")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(256)
        * MIB
}

// ---------------------------------------------------------------------------
// The source and the sink
// ---------------------------------------------------------------------------

const CHUNK: usize = 64 * 1024;

/// The bytes of chunk `i`: a PNG header first, so the type sniffs, then a
/// pattern that differs per chunk.
fn chunk_bytes(i: u64) -> Vec<u8> {
    let mut out = vec![(i % 251) as u8; CHUNK];
    out[..8].copy_from_slice(&i.to_le_bytes());
    if i == 0 {
        out[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
    }
    out
}

/// `total` bytes in chunks of 64 KiB, each allocated when it is asked for.
/// `pulled` counts the chunks the store asked for.
fn source(total: u64, pulled: Arc<AtomicUsize>) -> ByteStream {
    struct Source {
        next: u64,
        chunks: u64,
        pulled: Arc<AtomicUsize>,
    }
    impl futures_core::Stream for Source {
        type Item = Result<Bytes, StorageError>;
        fn poll_next(
            mut self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Option<Self::Item>> {
            if self.next == self.chunks {
                return std::task::Poll::Ready(None);
            }
            let i = self.next;
            self.next += 1;
            self.pulled.fetch_add(1, Ordering::Relaxed);
            std::task::Poll::Ready(Some(Ok(Bytes::from(chunk_bytes(i)))))
        }
    }
    Box::pin(Source {
        next: 0,
        chunks: total / CHUNK as u64,
        pulled,
    })
}

/// The SHA-256 the source's bytes have, computed before the measure.
fn expected(total: u64) -> [u8; 32] {
    let mut h = Sha256::new();
    for i in 0..total / CHUNK as u64 {
        h.update(chunk_bytes(i));
    }
    h.finalize().into()
}

/// Reads a stream into a hasher, holding one chunk at a time.
async fn digest(mut body: ByteStream) -> ([u8; 32], u64) {
    let mut h = Sha256::new();
    let mut n = 0u64;
    while let Some(chunk) = std::future::poll_fn(|cx| body.as_mut().poll_next(cx)).await {
        let chunk = chunk.expect("a chunk");
        n += chunk.len() as u64;
        h.update(&chunk);
    }
    (h.finalize().into(), n)
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("a runtime")
}

/// Puts `total` bytes as a stream and reads them back through `open`,
/// asserting each peak under its bound. Answers the two peaks.
async fn measure(store: &dyn Storage, total: u64, put_bound: u64, open_bound: u64) -> (u64, u64) {
    let want = expected(total);
    // Warm up: the first put and open allocate what every later one
    // reuses (a pool, a client, a directory).
    let warm = Arc::new(AtomicUsize::new(0));
    let k = store
        .put_stream(source(4 * CHUNK as u64, warm), &ObjectInfo::new(), u64::MAX)
        .await
        .expect("warm-up put");
    let _ = digest(store.open(&k, None).await.expect("warm-up open").body).await;
    store.delete(&k).await.expect("warm-up delete");

    let pulled = Arc::new(AtomicUsize::new(0));
    let base = baseline();
    let key = store
        .put_stream(source(total, pulled), &ObjectInfo::new(), u64::MAX)
        .await
        .expect("put_stream");
    let put_peak = above(base);

    let base = baseline();
    let opened = store.open(&key, None).await.expect("open");
    assert_eq!(opened.meta.size, total);
    let (got, n) = digest(opened.body).await;
    let open_peak = above(base);

    assert_eq!(n, total);
    assert_eq!(got, want, "the bytes come back");
    // A range reads only what it asks for.
    let ranged = store
        .open(&key, Some(ByteRange::new(MIB, MIB + 10).unwrap()))
        .await
        .expect("a range");
    assert_eq!(digest(ranged.body).await.1, 10);
    store.delete(&key).await.expect("delete");

    eprintln!(
        "{total} bytes: put peaked {} KiB above the baseline, open {} KiB",
        put_peak / 1024,
        open_peak / 1024
    );
    assert!(
        put_peak <= put_bound,
        "a put of {total} bytes held {put_peak} bytes, past the bound of {put_bound}"
    );
    assert!(
        open_peak <= open_bound,
        "an open of {total} bytes held {open_peak} bytes, past the bound of {open_bound}"
    );
    (put_peak, open_peak)
}

// ---------------------------------------------------------------------------
// Disk rows: always
// ---------------------------------------------------------------------------

#[test]
fn local_disk_streams_in_a_mebibyte() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let rt = runtime();
    let dir = tempfile::tempdir().unwrap();
    let store = brocanth_storage::LocalDisk::open(dir.path()).unwrap();
    rt.block_on(measure(&store, size(), MIB, MIB));
}

#[test]
fn object_storage_on_a_disk_streams_in_a_mebibyte() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let rt = runtime();
    let dir = tempfile::tempdir().unwrap();
    let bucket = Arc::new(brocanth_storage::FsBucket::open(dir.path()).unwrap());
    let store = brocanth_storage::ObjectStorage::new(bucket).with_max_object_bytes(u64::MAX);
    rt.block_on(measure(&store, size(), MIB, MIB));
}

/// The bound is a bound, not a lucky run: a store that buffers fails it.
#[test]
fn a_buffering_store_fails_the_bound() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let rt = runtime();
    let dir = tempfile::tempdir().unwrap();
    // A wrapper that keeps the default `put_stream`: it collects.
    struct Buffering(brocanth_storage::LocalDisk);
    #[async_trait::async_trait]
    impl Storage for Buffering {
        async fn put(
            &self,
            c: &[u8],
            a: &ObjectInfo,
        ) -> Result<brocanth_storage::ObjectKey, StorageError> {
            self.0.put(c, a).await
        }
        async fn put_at(
            &self,
            k: &brocanth_storage::ObjectKey,
            c: &[u8],
            a: &ObjectInfo,
        ) -> Result<(), StorageError> {
            self.0.put_at(k, c, a).await
        }
        async fn get(&self, k: &brocanth_storage::ObjectKey) -> Result<Vec<u8>, StorageError> {
            self.0.get(k).await
        }
        async fn meta(
            &self,
            k: &brocanth_storage::ObjectKey,
        ) -> Result<brocanth_storage::ObjectMeta, StorageError> {
            self.0.meta(k).await
        }
        async fn exists(&self, k: &brocanth_storage::ObjectKey) -> Result<bool, StorageError> {
            self.0.exists(k).await
        }
        async fn delete(&self, k: &brocanth_storage::ObjectKey) -> Result<(), StorageError> {
            self.0.delete(k).await
        }
        async fn get_variant(
            &self,
            k: &brocanth_storage::ObjectKey,
            s: brocanth_storage::VariantSpec,
        ) -> Result<Option<Vec<u8>>, StorageError> {
            self.0.get_variant(k, s).await
        }
        async fn put_variant(
            &self,
            k: &brocanth_storage::ObjectKey,
            s: brocanth_storage::VariantSpec,
            c: &[u8],
        ) -> Result<(), StorageError> {
            self.0.put_variant(k, s, c).await
        }
    }
    let store = Buffering(brocanth_storage::LocalDisk::open(dir.path()).unwrap());
    let total = 16 * MIB;
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        rt.block_on(measure(&store, total, MIB, MIB))
    }));
    assert!(caught.is_err(), "a store that buffers must fail the bound");
}

// ---------------------------------------------------------------------------
// Postgres: buffered, under its cap (D76)
// ---------------------------------------------------------------------------

#[cfg(feature = "postgres")]
#[test]
fn postgres_holds_a_few_caps_at_most() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let Some(url) = std::env::var("BROCANTH_TEST_DATABASE_URL")
        .ok()
        .filter(|u| !u.trim().is_empty())
    else {
        skipped("Postgres", "BROCANTH_TEST_DATABASE_URL");
        return;
    };
    let rt = runtime();
    rt.block_on(async {
        let cap = 8 * MIB;
        let store = brocanth_storage::PgStorage::connect(&url)
            .await
            .expect("connecting")
            .with_max_object_bytes(cap)
            .unwrap();
        store.migrate().await.expect("the tables");
        assert!(!store.streams());
        // Past the cap: TooLarge, and the source is read no further than
        // the chunk that passed it.
        let pulled = Arc::new(AtomicUsize::new(0));
        let refused = store
            .put_stream(source(size(), pulled.clone()), &ObjectInfo::new(), u64::MAX)
            .await;
        assert!(
            matches!(refused, Err(StorageError::TooLarge { limit, .. }) if limit == cap),
            "{refused:?}"
        );
        assert_eq!(
            pulled.load(Ordering::Relaxed) as u64,
            cap / CHUNK as u64 + 1
        );
        // At the cap: a few caps, both ways. The driver's buffers are most
        // of it: about five caps for a put and four for a read, measured
        // with sqlx 0.9 (D92). The bound is a multiple of the cap, never of
        // the stream.
        measure(&store, cap, 6 * cap, 6 * cap).await;
    });
}

// ---------------------------------------------------------------------------
// Clouds: with their variables
// ---------------------------------------------------------------------------

#[cfg(any(feature = "s3", feature = "gcs", feature = "azure"))]
mod cloud {
    use super::*;

    /// `http://key:secret@host:port/bucket`, as its parts, the user
    /// percent-decoded.
    pub struct Target {
        pub endpoint: String,
        #[cfg_attr(not(any(feature = "s3", feature = "azure")), allow(dead_code))]
        pub user: Option<(String, String)>,
        pub bucket: String,
    }

    pub fn target(var: &str) -> Option<Target> {
        let raw = std::env::var(var).ok().filter(|v| !v.trim().is_empty())?;
        let (scheme, rest) = raw.split_once("://")?;
        let (authority, bucket) = rest.split_once('/')?;
        let (user, host) = match authority.rsplit_once('@') {
            Some((user, host)) => {
                let (k, s) = user.split_once(':')?;
                (Some((unescape(k), unescape(s))), host)
            }
            None => (None, authority),
        };
        Some(Target {
            endpoint: format!("{scheme}://{host}"),
            user,
            bucket: bucket.trim_end_matches('/').to_string(),
        })
    }

    fn unescape(text: &str) -> String {
        let bytes = text.as_bytes();
        let mut out = Vec::with_capacity(bytes.len());
        let mut i = 0;
        while i < bytes.len() {
            let hex = bytes
                .get(i + 1..i + 3)
                .and_then(|h| std::str::from_utf8(h).ok())
                .and_then(|h| u8::from_str_radix(h, 16).ok());
            match (bytes[i], hex) {
                (b'%', Some(b)) => {
                    out.push(b);
                    i += 3;
                }
                (b, _) => {
                    out.push(b);
                    i += 1;
                }
            }
        }
        String::from_utf8(out).expect("UTF-8")
    }

    pub fn prefix() -> String {
        format!(
            "memory-{}",
            &brocanth_storage::ObjectKey::random().unwrap().to_hex()[..16]
        )
    }

    /// 15 MiB of parts in flight and filling, and the HTTP client (D77).
    #[cfg_attr(not(any(feature = "s3", feature = "azure")), allow(dead_code))]
    pub const PUT_BOUND: u64 = 24 * MIB;
    pub const OPEN_BOUND: u64 = 4 * MIB;
}

#[cfg(feature = "s3")]
#[test]
fn s3_streams_in_its_bound() {
    use brocanth_storage::cloud::{CloudBucket, S3Config};
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let Some(t) = cloud::target("BROCANTH_STORAGE_TEST_S3") else {
        skipped("S3", "BROCANTH_STORAGE_TEST_S3");
        return;
    };
    let rt = runtime();
    rt.block_on(async {
        let bucket = Arc::new(
            CloudBucket::s3(&S3Config {
                bucket: t.bucket.clone(),
                region: "us-east-1".into(),
                endpoint: Some(t.endpoint.clone()),
                path_style: true,
                access_key_id: t.user.as_ref().map(|u| u.0.clone()),
                secret_access_key: t.user.as_ref().map(|u| u.1.clone()),
                prefix: Some(cloud::prefix()),
                ..S3Config::default()
            })
            .expect("a client"),
        );
        let store = brocanth_storage::ObjectStorage::new(bucket).with_max_object_bytes(u64::MAX);
        measure(&store, size(), cloud::PUT_BOUND, cloud::OPEN_BOUND).await;
    });
}

#[cfg(feature = "azure")]
#[test]
fn azure_streams_in_its_bound() {
    use brocanth_storage::cloud::{AzureConfig, CloudBucket};
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let Some(t) = cloud::target("BROCANTH_STORAGE_TEST_AZURE") else {
        skipped("Azure", "BROCANTH_STORAGE_TEST_AZURE");
        return;
    };
    let rt = runtime();
    rt.block_on(async {
        let (account, key) = t.user.clone().expect("account:key before @");
        // The conformance suite makes the container; this run takes it
        // as made, and makes it when it is not.
        let config = AzureConfig {
            endpoint: Some(format!("{}/{account}", t.endpoint)),
            account,
            container: t.bucket.clone(),
            access_key: Some(key),
            prefix: Some(cloud::prefix()),
        };
        let bucket = Arc::new(CloudBucket::azure(&config).expect("a client"));
        let store = brocanth_storage::ObjectStorage::new(bucket).with_max_object_bytes(u64::MAX);
        measure(&store, size(), cloud::PUT_BOUND, cloud::OPEN_BOUND).await;
    });
}

/// The GCS emulator has no multipart upload, so the put runs whole, below
/// the measure; the open is measured. Real GCS puts in parts like S3.
#[cfg(feature = "gcs")]
#[test]
fn gcs_opens_in_its_bound() {
    use brocanth_storage::cloud::{CloudBucket, GcsConfig};
    use brocanth_storage::{Bucket, ObjectPath, PutOptions};
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let Some(t) = cloud::target("BROCANTH_STORAGE_TEST_GCS") else {
        skipped("GCS", "BROCANTH_STORAGE_TEST_GCS");
        return;
    };
    let rt = runtime();
    rt.block_on(async {
        let r = reqwest::Client::new()
            .post(format!("{}/storage/v1/b?project=brocanth", t.endpoint))
            .header("content-type", "application/json")
            .body(format!(r#"{{"name":"{}"}}"#, t.bucket))
            .send()
            .await
            .expect("the emulator answers");
        assert!(r.status().is_success() || r.status().as_u16() == 409);
        let bucket = Arc::new(
            CloudBucket::gcs(&GcsConfig {
                bucket: t.bucket.clone(),
                credentials: None,
                endpoint: Some(t.endpoint.clone()),
                prefix: Some(cloud::prefix()),
            })
            .expect("a client"),
        );
        let total = 32 * MIB;
        let mut whole = Vec::with_capacity(total as usize);
        for i in 0..total / CHUNK as u64 {
            whole.extend_from_slice(&chunk_bytes(i));
        }
        let want: [u8; 32] = Sha256::digest(&whole).into();
        let path = ObjectPath::parse("objects/whole").unwrap();
        bucket
            .put(&path, whole.into(), PutOptions::new())
            .await
            .expect("a whole put");
        let base = baseline();
        let got = bucket.get(&path, None).await.expect("get");
        let (digest, n) = digest(got.body).await;
        let peak = above(base);
        assert_eq!((digest, n), (want, total));
        eprintln!("{total} bytes: open peaked {} KiB", peak / 1024);
        assert!(peak <= cloud::OPEN_BOUND, "an open held {peak} bytes");
        bucket.delete(&path).await.unwrap();
    });
}

#[allow(dead_code)] // unused when no backend feature is on
fn skipped(backend: &str, var: &str) {
    use std::io::Write as _;
    let _ = std::io::stderr().write_all(
        format!(
            "\n============================================================\n\
             SKIPPED: the {backend} memory bound did not run.\n\
             Set {var} to run it (docs/object-storage.md §13.8).\n\
             ============================================================\n\n"
        )
        .as_bytes(),
    );
}
