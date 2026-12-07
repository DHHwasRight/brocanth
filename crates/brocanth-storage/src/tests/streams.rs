//! The streaming methods outside the conformance suite: the wrappers
//! forward them (D72), a dropped put leaves no temporary file (D78), a
//! disk reads in chunks (D77), and the hash of a stream is the hash of its
//! bytes.

use std::future::Future;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;

use crate::bucket::{
    Body, Bucket, ByteRange, ByteStream, GetObject, Listed, ObjectHead, ObjectPath, PutOptions,
    SignedGet, SignedMethod,
};
use crate::conformance::{bucket, Can};
use crate::key::{HashKey, Hasher, ObjectKey};
use crate::meta::{ContentType, ObjectInfo, ObjectMeta};
use crate::rt::block_on;
use crate::spec::VariantSpec;
use crate::storage::{collect, CachedVariant, Opened, Storage};
use crate::sweep::VariantInventory;
use crate::{Deferred, FsBucket, LocalDisk, ObjectStorage, StorageError};

/// A stream of `parts`.
pub(super) fn of(parts: Vec<Vec<u8>>) -> ByteStream {
    struct Parts(std::vec::IntoIter<Vec<u8>>);
    impl futures_core::Stream for Parts {
        type Item = Result<Bytes, StorageError>;
        fn poll_next(
            mut self: std::pin::Pin<&mut Self>,
            _: &mut Context<'_>,
        ) -> Poll<Option<Self::Item>> {
            Poll::Ready(self.0.next().map(|p| Ok(Bytes::from(p))))
        }
    }
    Box::pin(Parts(parts.into_iter()))
}

/// `parts`, then pending for ever: a client that stopped sending.
fn stalled(parts: Vec<Vec<u8>>) -> ByteStream {
    struct Stalled(std::vec::IntoIter<Vec<u8>>);
    impl futures_core::Stream for Stalled {
        type Item = Result<Bytes, StorageError>;
        fn poll_next(
            mut self: std::pin::Pin<&mut Self>,
            _: &mut Context<'_>,
        ) -> Poll<Option<Self::Item>> {
            match self.0.next() {
                Some(p) => Poll::Ready(Some(Ok(Bytes::from(p)))),
                None => Poll::Pending,
            }
        }
    }
    Box::pin(Stalled(parts.into_iter()))
}

/// Polls `future` until it waits, then drops it: what hyper does to a
/// handler when the client leaves.
fn poll_then_drop<F: Future>(future: F) {
    let mut future = Box::pin(future);
    let mut cx = Context::from_waker(Waker::noop());
    for _ in 0..100 {
        if future.as_mut().poll(&mut cx).is_ready() {
            panic!("the future was meant to wait on its stream");
        }
    }
    drop(future);
}

fn tmp_files(root: &std::path::Path) -> usize {
    std::fs::read_dir(root.join("tmp")).unwrap().count()
}

#[test]
fn the_hash_of_a_stream_is_the_hash_of_its_bytes() {
    let bytes = b"one two three four five".repeat(1000);
    let key = HashKey::from_secret(b"k");
    for (hash, expect) in [
        (None, ObjectKey::of(&bytes)),
        (Some(&key), ObjectKey::keyed(&key, &bytes)),
    ] {
        let mut hasher = Hasher::new(hash);
        for piece in bytes.chunks(7) {
            hasher.update(piece);
        }
        assert_eq!(hasher.finish(), expect);
    }
}

#[test]
fn collect_stops_at_the_chunk_past_the_limit() {
    assert_eq!(
        block_on(collect(of(vec![b"ab".to_vec(), b"cd".to_vec()]), 4)).unwrap(),
        b"abcd"
    );
    assert!(matches!(
        block_on(collect(of(vec![b"ab".to_vec(), b"cde".to_vec()]), 4)),
        Err(StorageError::TooLarge { size: 5, limit: 4 })
    ));
}

/// Says which methods it was called through. The buffered ones answer, so
/// a wrapper that falls back to a default still works, and the log shows
/// it.
#[derive(Default)]
struct Probe(Mutex<Vec<&'static str>>);

impl Probe {
    fn log(&self, what: &'static str) {
        self.0.lock().unwrap().push(what);
    }

    fn calls(&self) -> Vec<&'static str> {
        self.0.lock().unwrap().clone()
    }

    fn meta_of(key: &ObjectKey) -> ObjectMeta {
        ObjectMeta {
            key: *key,
            size: 3,
            content_type: ContentType::octet_stream(),
            filename: None,
        }
    }
}

#[async_trait]
impl Storage for Probe {
    async fn put(&self, _: &[u8], _: &ObjectInfo) -> Result<ObjectKey, StorageError> {
        self.log("put");
        Ok(ObjectKey::of(b"abc"))
    }
    async fn put_at(&self, _: &ObjectKey, _: &[u8], _: &ObjectInfo) -> Result<(), StorageError> {
        self.log("put_at");
        Ok(())
    }
    async fn get(&self, _: &ObjectKey) -> Result<Vec<u8>, StorageError> {
        self.log("get");
        Ok(b"abc".to_vec())
    }
    async fn get_range(&self, _: &ObjectKey, _: ByteRange) -> Result<Vec<u8>, StorageError> {
        self.log("get_range");
        Ok(b"abc".to_vec())
    }
    async fn meta(&self, key: &ObjectKey) -> Result<ObjectMeta, StorageError> {
        self.log("meta");
        Ok(Self::meta_of(key))
    }
    async fn exists(&self, _: &ObjectKey) -> Result<bool, StorageError> {
        self.log("exists");
        Ok(true)
    }
    async fn delete(&self, _: &ObjectKey) -> Result<(), StorageError> {
        Ok(())
    }
    async fn get_variant(
        &self,
        _: &ObjectKey,
        _: VariantSpec,
    ) -> Result<Option<Vec<u8>>, StorageError> {
        Ok(None)
    }
    async fn put_variant(
        &self,
        _: &ObjectKey,
        _: VariantSpec,
        _: &[u8],
    ) -> Result<(), StorageError> {
        Ok(())
    }
    async fn put_stream(
        &self,
        _: ByteStream,
        _: &ObjectInfo,
        _: u64,
    ) -> Result<ObjectKey, StorageError> {
        self.log("put_stream");
        Ok(ObjectKey::of(b"abc"))
    }
    async fn put_stream_at(
        &self,
        _: &ObjectKey,
        _: ByteStream,
        _: &ObjectInfo,
        _: u64,
    ) -> Result<(), StorageError> {
        self.log("put_stream_at");
        Ok(())
    }
    async fn open(&self, key: &ObjectKey, _: Option<ByteRange>) -> Result<Opened, StorageError> {
        self.log("open");
        Ok(Opened {
            meta: Self::meta_of(key),
            range: 0..3,
            body: of(vec![b"abc".to_vec()]),
        })
    }
    fn streams(&self) -> bool {
        true
    }
    async fn variants(&self, _: &ObjectKey) -> Result<Vec<CachedVariant>, StorageError> {
        self.log("variants");
        Ok(vec![CachedVariant {
            name: "r2_10x10".into(),
            size: 3,
        }])
    }
    async fn drop_variants(
        &self,
        _: &ObjectKey,
        keep: &(dyn for<'n> Fn(&'n str) -> bool + Sync),
    ) -> Result<u64, StorageError> {
        self.log("drop_variants");
        Ok(u64::from(!keep("r2_10x10")))
    }
    fn variant_inventory(&self) -> Option<VariantInventory> {
        self.log("variant_inventory");
        // A directory of the test's own: `FsBucket::open` creates and
        // restricts its root.
        static DIR: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
        let dir = DIR.get_or_init(|| tempfile::tempdir().expect("a directory"));
        VariantInventory::disk(dir.path()).ok()
    }
}

/// Calls the three variant methods through `wrapper`, and checks that the
/// probe below answered each: a wrapper that forgets one answers the
/// default, `Unsupported` or `None` (`docs/image-variants.md` D121).
fn forwards_variants(name: &str, probe: &Probe, wrapper: &dyn Storage) {
    let key = ObjectKey::of(b"abc");
    let listed = block_on(wrapper.variants(&key)).expect("variants");
    assert_eq!(listed.len(), 1, "{name}");
    assert_eq!(
        block_on(wrapper.drop_variants(&key, &|_| false)).expect("drop"),
        1,
        "{name}"
    );
    assert!(wrapper.variant_inventory().is_some(), "{name}");
    let calls = probe.calls();
    for wanted in ["variants", "drop_variants", "variant_inventory"] {
        assert!(
            calls.contains(&wanted),
            "{name} did not forward {wanted}: {calls:?}"
        );
    }
}

#[test]
fn every_wrapper_forwards_the_variant_methods() {
    let probe = Arc::new(Probe::default());
    forwards_variants("Arc", &probe, &probe.clone());

    let probe = Arc::new(Probe::default());
    let as_dyn: Arc<dyn Storage> = probe.clone();
    forwards_variants("Arc<dyn Storage>", &probe, &as_dyn);

    let probe = Arc::new(Probe::default());
    let deferred = Deferred::new();
    assert!(Deferred::new().variant_inventory().is_none(), "nothing set");
    deferred.set(probe.clone());
    forwards_variants("Deferred", &probe, &deferred);

    #[cfg(feature = "index")]
    {
        let probe = Arc::new(Probe::default());
        let indexed =
            crate::index::Indexed::new(probe.clone(), "default", crate::index::FileIndex::late());
        forwards_variants("Indexed", &probe, &indexed);
    }
}

/// A store that keeps every default answers `Unsupported`, which a caller
/// tells from a failure, and has no inventory.
#[test]
fn a_store_with_the_defaults_cannot_list_variants() {
    struct Bare;
    #[async_trait]
    impl Storage for Bare {
        async fn put(&self, _: &[u8], _: &ObjectInfo) -> Result<ObjectKey, StorageError> {
            Err(StorageError::NotFound)
        }
        async fn put_at(
            &self,
            _: &ObjectKey,
            _: &[u8],
            _: &ObjectInfo,
        ) -> Result<(), StorageError> {
            Err(StorageError::NotFound)
        }
        async fn get(&self, _: &ObjectKey) -> Result<Vec<u8>, StorageError> {
            Err(StorageError::NotFound)
        }
        async fn meta(&self, _: &ObjectKey) -> Result<ObjectMeta, StorageError> {
            Err(StorageError::NotFound)
        }
        async fn exists(&self, _: &ObjectKey) -> Result<bool, StorageError> {
            Ok(false)
        }
        async fn delete(&self, _: &ObjectKey) -> Result<(), StorageError> {
            Ok(())
        }
        async fn get_variant(
            &self,
            _: &ObjectKey,
            _: VariantSpec,
        ) -> Result<Option<Vec<u8>>, StorageError> {
            Ok(None)
        }
        async fn put_variant(
            &self,
            _: &ObjectKey,
            _: VariantSpec,
            _: &[u8],
        ) -> Result<(), StorageError> {
            Ok(())
        }
    }
    let key = ObjectKey::of(b"abc");
    let listed = block_on(Bare.variants(&key));
    assert!(
        matches!(listed, Err(StorageError::Unsupported(_))),
        "{listed:?}"
    );
    let message = listed.unwrap_err().to_string();
    assert!(message.contains("help:"), "{message}");
    assert!(matches!(
        block_on(Bare.drop_variants(&key, &|_| true)),
        Err(StorageError::Unsupported(_))
    ));
    assert!(Bare.variant_inventory().is_none());
    let served = crate::ServedVariants::default();
    assert!(matches!(
        block_on(crate::sweep_variants("bare", &Bare, &served, false)),
        Err(StorageError::Unsupported(_))
    ));
}

/// Calls the four streaming methods through `wrapper`, and checks that the
/// probe below saw each of them and no buffered method in its place. A
/// wrapper that forgets one fails here: a default buffers in silence.
fn forwards(name: &str, probe: &Probe, wrapper: &dyn Storage) {
    let key = ObjectKey::of(b"abc");
    let about = ObjectInfo::new();
    // A wrapper may fail after the inner call (the index has no database
    // here); only what reached the probe counts.
    let _ = block_on(wrapper.put_stream(of(vec![b"abc".to_vec()]), &about, 10));
    let _ = block_on(wrapper.put_stream_at(&key, of(vec![b"abc".to_vec()]), &about, 10));
    let opened = block_on(wrapper.open(&key, None)).expect("open");
    assert_eq!(opened.range, 0..3, "{name}");
    assert!(
        wrapper.streams(),
        "{name}: streams() did not reach the store"
    );
    let calls = probe.calls();
    for wanted in ["put_stream", "put_stream_at", "open"] {
        assert!(
            calls.contains(&wanted),
            "{name} did not forward {wanted}: {calls:?}"
        );
    }
    for buffered in ["put", "put_at", "get", "get_range"] {
        assert!(
            !calls.contains(&buffered),
            "{name} buffered through {buffered}: {calls:?}"
        );
    }
}

#[test]
fn every_wrapper_forwards_the_streaming_methods() {
    let probe = Arc::new(Probe::default());
    forwards("Arc", &probe, &probe.clone());

    let probe = Arc::new(Probe::default());
    let as_dyn: Arc<dyn Storage> = probe.clone();
    forwards("Arc<dyn Storage>", &probe, &as_dyn);

    let probe = Arc::new(Probe::default());
    let deferred = Deferred::new();
    deferred.set(probe.clone());
    forwards("Deferred", &probe, &deferred);
    assert!(!Deferred::new().streams(), "a Deferred with nothing set");

    #[cfg(feature = "index")]
    {
        let probe = Arc::new(Probe::default());
        let indexed =
            crate::index::Indexed::new(probe.clone(), "default", crate::index::FileIndex::late());
        forwards("Indexed", &probe, &indexed);
    }
}

/// D72: `streams()` survives every wrap of a store that streams.
#[test]
fn a_streaming_store_still_streams_through_every_wrap() {
    let dir = tempfile::tempdir().unwrap();
    let stores: Vec<Arc<dyn Storage>> = vec![
        Arc::new(LocalDisk::open(dir.path().join("disk")).unwrap()),
        Arc::new(ObjectStorage::new(Arc::new(
            FsBucket::open(dir.path().join("objects")).unwrap(),
        ))),
    ];
    for store in stores {
        assert!(store.streams());
        let arc: Arc<dyn Storage> = Arc::new(store.clone());
        assert!(arc.streams());
        let deferred = Deferred::new();
        deferred.set(store.clone());
        assert!(deferred.streams());
        #[cfg(feature = "index")]
        {
            let indexed = crate::index::Indexed::new(
                store.clone(),
                "default",
                crate::index::FileIndex::late(),
            );
            assert!(indexed.streams());
        }
    }
}

#[test]
fn a_dropped_disk_put_leaves_no_temporary_file() {
    let dir = tempfile::tempdir().unwrap();
    let disk = LocalDisk::open(dir.path()).unwrap();
    let about = ObjectInfo::new();
    poll_then_drop(disk.put_stream(
        stalled(vec![vec![1; 1000], vec![2; 1000]]),
        &about,
        u64::MAX,
    ));
    assert_eq!(tmp_files(dir.path()), 0);
    let key = ObjectKey::random().unwrap();
    poll_then_drop(disk.put_stream_at(&key, stalled(vec![vec![1; 1000]]), &about, u64::MAX));
    assert_eq!(tmp_files(dir.path()), 0);
    assert!(!disk.exists_blocking(&key).unwrap());

    let objects = ObjectStorage::new(Arc::new(FsBucket::open(dir.path()).unwrap()));
    poll_then_drop(objects.put_stream(stalled(vec![vec![1; 1000]]), &about, u64::MAX));
    assert_eq!(tmp_files(dir.path()), 0);
}

#[test]
fn a_dropped_or_failed_bucket_put_leaves_no_temporary_file() {
    let dir = tempfile::tempdir().unwrap();
    let b = FsBucket::open(dir.path()).unwrap();
    let p = ObjectPath::parse("a/b").unwrap();
    poll_then_drop(b.put(
        &p,
        Body::Stream(stalled(vec![vec![1; 1000]])),
        PutOptions::new(),
    ));
    assert_eq!(tmp_files(dir.path()), 0);
    assert!(block_on(b.put(
        &p,
        Body::Stream(of(vec![vec![1; 1000], vec![1; 1000]])),
        PutOptions::new().with_max_bytes(1500),
    ))
    .is_err());
    assert_eq!(tmp_files(dir.path()), 0);
    assert!(matches!(block_on(b.head(&p)), Err(StorageError::NotFound)));
}

#[test]
fn a_disk_reads_in_chunks_of_64_kib() {
    let dir = tempfile::tempdir().unwrap();
    let bytes: Vec<u8> = (0..200_000u32).map(|i| i as u8).collect();

    let b = FsBucket::open(dir.path().join("bucket")).unwrap();
    let p = ObjectPath::parse("big").unwrap();
    block_on(b.put(&p, bytes.clone().into(), PutOptions::new())).unwrap();
    let mut got = block_on(b.get(&p, Some(ByteRange::from(1)))).unwrap();
    let mut sizes = Vec::new();
    let mut out = Vec::new();
    while let Some(chunk) = block_on(crate::bucket::next(&mut got.body)) {
        let chunk = chunk.unwrap();
        sizes.push(chunk.len());
        out.extend_from_slice(&chunk);
    }
    assert_eq!(out, &bytes[1..]);
    assert_eq!(sizes, [65_536, 65_536, 65_536, 3_391]);

    let disk = LocalDisk::open(dir.path().join("disk")).unwrap();
    let key = disk.put_blocking(&bytes, &ObjectInfo::new()).unwrap();
    let mut opened = block_on(disk.open(&key, None)).unwrap();
    assert_eq!(opened.range, 0..200_000);
    let mut sizes = Vec::new();
    while let Some(chunk) = block_on(crate::bucket::next(&mut opened.body)) {
        sizes.push(chunk.unwrap().len());
    }
    assert_eq!(sizes, [65_536, 65_536, 65_536, 3_392]);
}

/// A bucket that keeps `Bucket::copy`'s default, over a disk: the default
/// keeps the bucket contract.
struct DefaultCopy(FsBucket);

#[async_trait]
impl Bucket for DefaultCopy {
    async fn put(
        &self,
        path: &ObjectPath,
        body: Body,
        options: PutOptions,
    ) -> Result<ObjectHead, StorageError> {
        self.0.put(path, body, options).await
    }
    async fn get(
        &self,
        path: &ObjectPath,
        range: Option<ByteRange>,
    ) -> Result<GetObject, StorageError> {
        self.0.get(path, range).await
    }
    async fn head(&self, path: &ObjectPath) -> Result<ObjectHead, StorageError> {
        self.0.head(path).await
    }
    async fn delete(&self, path: &ObjectPath) -> Result<(), StorageError> {
        self.0.delete(path).await
    }
    async fn list(&self, prefix: &str) -> Result<Vec<Listed>, StorageError> {
        self.0.list(prefix).await
    }
    async fn signed_url(
        &self,
        method: SignedMethod,
        path: &ObjectPath,
        ttl: Duration,
        overrides: &SignedGet,
    ) -> Result<Option<String>, StorageError> {
        self.0.signed_url(method, path, ttl, overrides).await
    }
    async fn probe(&self) -> Result<(), StorageError> {
        self.0.probe().await
    }
}

#[test]
fn the_default_copy_keeps_the_bucket_contract() {
    let dir = tempfile::tempdir().unwrap();
    block_on(bucket(
        Arc::new(DefaultCopy(FsBucket::open(dir.path()).unwrap())),
        "run",
        Can {
            limit: None,
            signs: false,
            fetch: None,
            big: false,
            create_only: true,
            verifies: false,
            disposition: false,
            copies: true,
        },
    ));
}
