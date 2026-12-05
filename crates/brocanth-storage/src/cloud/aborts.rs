//! A writer dropped before `finish` aborts its upload, once; a part that
//! fails aborts it too (`docs/object-storage.md` D78, §13.8). On
//! `object_store`'s in-memory store, behind a wrapper that counts.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use bytes::Bytes;
use futures_util::stream::BoxStream;
use object_store::memory::InMemory;
use object_store::path::Path as OsPath;
use object_store::{
    CopyOptions, GetOptions, GetResult, ListResult, MultipartUpload, ObjectMeta, ObjectStore,
    PutMultipartOptions, PutOptions as OsPutOptions, PutPayload, PutResult, UploadPart,
};

use super::{CloudBucket, Signing};
use crate::bucket::{Body, Bucket, ByteStream, ObjectPath, PutOptions};
use crate::StorageError;

#[derive(Debug, Default)]
struct Counts {
    parts: AtomicUsize,
    aborts: AtomicUsize,
}

/// `InMemory`, with its uploads counted, and its parts failed when `fail`
/// is set.
#[derive(Debug)]
struct Counting {
    inner: InMemory,
    counts: Arc<Counts>,
    fail: bool,
}

impl std::fmt::Display for Counting {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Counting")
    }
}

#[derive(Debug)]
struct CountingUpload {
    inner: Box<dyn MultipartUpload>,
    counts: Arc<Counts>,
    fail: bool,
}

#[async_trait]
impl MultipartUpload for CountingUpload {
    fn put_part(&mut self, data: PutPayload) -> UploadPart {
        self.counts.parts.fetch_add(1, Ordering::SeqCst);
        if self.fail {
            return Box::pin(async {
                Err(object_store::Error::Generic {
                    store: "Counting",
                    source: "a part failed".into(),
                })
            });
        }
        self.inner.put_part(data)
    }

    async fn complete(&mut self) -> object_store::Result<PutResult> {
        self.inner.complete().await
    }

    async fn abort(&mut self) -> object_store::Result<()> {
        self.counts.aborts.fetch_add(1, Ordering::SeqCst);
        self.inner.abort().await
    }
}

#[async_trait]
impl ObjectStore for Counting {
    async fn put_opts(
        &self,
        location: &OsPath,
        payload: PutPayload,
        opts: OsPutOptions,
    ) -> object_store::Result<PutResult> {
        self.inner.put_opts(location, payload, opts).await
    }

    async fn put_multipart_opts(
        &self,
        location: &OsPath,
        opts: PutMultipartOptions,
    ) -> object_store::Result<Box<dyn MultipartUpload>> {
        let inner = self.inner.put_multipart_opts(location, opts).await?;
        Ok(Box::new(CountingUpload {
            inner,
            counts: self.counts.clone(),
            fail: self.fail,
        }))
    }

    async fn get_opts(
        &self,
        location: &OsPath,
        options: GetOptions,
    ) -> object_store::Result<GetResult> {
        self.inner.get_opts(location, options).await
    }

    fn delete_stream(
        &self,
        locations: BoxStream<'static, object_store::Result<OsPath>>,
    ) -> BoxStream<'static, object_store::Result<OsPath>> {
        self.inner.delete_stream(locations)
    }

    fn list(
        &self,
        prefix: Option<&OsPath>,
    ) -> BoxStream<'static, object_store::Result<ObjectMeta>> {
        self.inner.list(prefix)
    }

    async fn list_with_delimiter(
        &self,
        prefix: Option<&OsPath>,
    ) -> object_store::Result<ListResult> {
        self.inner.list_with_delimiter(prefix).await
    }

    async fn copy_opts(
        &self,
        from: &OsPath,
        to: &OsPath,
        options: CopyOptions,
    ) -> object_store::Result<()> {
        self.inner.copy_opts(from, to, options).await
    }
}

fn bucket(fail: bool) -> (CloudBucket, Arc<Counts>) {
    let counts = Arc::new(Counts::default());
    let store = Arc::new(Counting {
        inner: InMemory::new(),
        counts: counts.clone(),
        fail,
    });
    // Nothing here signs; an S3 client built offline stands in.
    let signer = object_store::aws::AmazonS3Builder::new()
        .with_bucket_name("unused")
        .with_region("us-east-1")
        .with_access_key_id("unused")
        .with_secret_access_key("unused")
        .build()
        .expect("an offline client");
    let bucket = CloudBucket {
        store,
        signer: Signing::Client(Arc::new(signer)),
        service: "memory",
        bucket: "test".into(),
        prefix: None,
        endpoint: "memory".into(),
    };
    (bucket, counts)
}

/// `chunks` chunks of 64 KiB, then, with `hang`, pending for ever.
fn source(chunks: usize, hang: bool) -> ByteStream {
    struct Source(usize, bool);
    impl futures_core::Stream for Source {
        type Item = Result<Bytes, StorageError>;
        fn poll_next(
            mut self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Option<Self::Item>> {
            if self.0 == 0 {
                return if self.1 {
                    std::task::Poll::Pending
                } else {
                    std::task::Poll::Ready(None)
                };
            }
            self.0 -= 1;
            std::task::Poll::Ready(Some(Ok(Bytes::from(vec![7u8; 64 * 1024]))))
        }
    }
    Box::pin(Source(chunks, hang))
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("a runtime")
}

/// Waits two seconds at most for `done`.
fn eventually(done: impl Fn() -> bool) -> bool {
    for _ in 0..200 {
        if done() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    done()
}

#[test]
fn a_put_dropped_before_finish_aborts_its_upload_once() {
    let rt = runtime();
    let (bucket, counts) = bucket(false);
    let path = ObjectPath::parse("dropped").unwrap();
    // 12 MiB, then nothing: the upload is in parts and never ends.
    let task = rt.spawn(async move {
        let _ = bucket
            .put(&path, Body::Stream(source(192, true)), PutOptions::new())
            .await;
    });
    assert!(eventually(|| counts.parts.load(Ordering::SeqCst) >= 2));
    assert_eq!(counts.aborts.load(Ordering::SeqCst), 0);
    // The client left: the handler's future is dropped.
    task.abort();
    assert!(eventually(|| counts.aborts.load(Ordering::SeqCst) == 1));
    std::thread::sleep(std::time::Duration::from_millis(50));
    assert_eq!(counts.aborts.load(Ordering::SeqCst), 1, "abort runs once");
}

#[test]
fn a_failed_part_aborts_the_upload() {
    let rt = runtime();
    let (bucket, counts) = bucket(true);
    let path = ObjectPath::parse("failed").unwrap();
    // 40 MiB: the failure shows at a wait for capacity, long before the end.
    let put = rt.block_on(bucket.put(&path, Body::Stream(source(640, false)), PutOptions::new()));
    assert!(matches!(put, Err(StorageError::Backend(_))), "{put:?}");
    assert!(eventually(|| counts.aborts.load(Ordering::SeqCst) == 1));
    assert!(
        counts.parts.load(Ordering::SeqCst) < 8,
        "the stream stops at the first failed part, not at its end"
    );
    assert!(matches!(
        rt.block_on(bucket.head(&path)),
        Err(StorageError::NotFound)
    ));
}

#[test]
fn a_finished_put_aborts_nothing() {
    let rt = runtime();
    let (bucket, counts) = bucket(false);
    let path = ObjectPath::parse("whole").unwrap();
    let head = rt
        .block_on(bucket.put(&path, Body::Stream(source(192, false)), PutOptions::new()))
        .expect("put in parts");
    assert_eq!(head.size, 12 * 1024 * 1024);
    assert!(counts.parts.load(Ordering::SeqCst) >= 3);
    std::thread::sleep(std::time::Duration::from_millis(50));
    assert_eq!(counts.aborts.load(Ordering::SeqCst), 0);
    assert_eq!(rt.block_on(bucket.head(&path)).unwrap().size, head.size);
}
