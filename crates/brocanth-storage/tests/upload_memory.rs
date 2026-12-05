//! An upload through the real route, over a real socket, holds a bounded
//! amount of memory (`docs/object-storage.md` §13.8, D77, D82).
//!
//! A test binary of its own, for the same reason as `stream_memory.rs`: it
//! installs a global allocator that counts live bytes and their peak, and
//! nextest gives each test a process of its own. Each test starts a real
//! `brocanth_server::Server` with the CSRF check and the file routes, with
//! the upload's body plan, and sends a multipart body from a client that
//! writes it in 64 KiB chunks, each allocated afresh. The client runs in
//! the same process, so its chunks count too.
//!
//! The disk rows always run. The MinIO row runs with
//! `BROCANTH_STORAGE_TEST_S3` (feature `s3`). `BROCANTH_STREAM_MEMORY_MIB`
//! sets the size (256 by default; the nightly CI step sets 1024).

#![cfg(feature = "routes")]

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use brocanth::plugin_api::{Lifecycle, Plugin, PluginError};
use brocanth::plugin_app::AppBuilder;
use brocanth::plugin_context::NoContext;
use brocanth::plugin_hooks::{HookRegistrar, HookSource, OnAsyncRequest};
use brocanth::plugin_order::{Order, Phase};
use brocanth::plugin_routes::Handler;
use brocanth::routing::Router;
use brocanth_middleware::{Csrf, CsrfConfig};
use brocanth_server::bridge::Bridge;
use brocanth_server::{Server, Stopper};
use brocanth_storage::routes::{FileRoutes, RoutesConfig};
use brocanth_storage::{FileTokenKey, FileTokens, ObjectKey, Storage};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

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

fn baseline() -> usize {
    let live = LIVE.load(Ordering::SeqCst);
    PEAK.store(live, Ordering::SeqCst);
    live
}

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

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("a runtime")
}

// ---------------------------------------------------------------------------
// The application: the CSRF check and the file routes
// ---------------------------------------------------------------------------

/// The plugin a project writes, cut down: the upload's body plan and the
/// two hooks around the CSRF check.
struct Files {
    routes: FileRoutes,
}

impl Plugin for Files {
    type Config = FileRoutes;
    type Provides = NoContext;
    const NAME: &'static str = "storage_routes";
    const INSTALLS_HOOKS: bool = true;

    fn new(routes: FileRoutes) -> Self {
        Self { routes }
    }

    fn after_config(&mut self, lc: &mut Lifecycle<'_>) -> Result<(), PluginError> {
        self.routes.plan_uploads(lc.body_plans());
        Ok(())
    }
}

impl HookSource for Files {
    type Families = OnAsyncRequest;

    fn install_hooks(&self, registrar: &mut HookRegistrar<'_>) -> Result<(), PluginError> {
        registrar.request_async("lift", Phase::Guard, Order::new(), self.routes.csrf_lift());
        registrar.request_async("answer", Phase::Cache, Order::new(), self.routes.clone());
        Ok(())
    }
}

const CSRF: &str = "ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12";

struct Running {
    addr: String,
    stopper: Stopper,
    task: tokio::task::JoinHandle<()>,
}

/// The application over `store`, served on an ephemeral port.
async fn serve(store: Arc<dyn Storage>, config: RoutesConfig) -> Running {
    let routes = FileRoutes::new(
        store,
        FileTokens::new(FileTokenKey::from_secret(b"memory")),
        config,
        |_: &http::Request<Vec<u8>>, _: &brocanth::plugin_hooks::RequestState| true,
    )
    .expect("the routes");
    let app = AppBuilder::new()
        .plugin_hooking(Csrf::new(CsrfConfig::default()))
        .plugin_hooking(Files::new(routes))
        .build()
        .expect("an application");
    let router: Router<Handler<_>> = Router::builder().build().expect("a table");
    let server = Server::bind("127.0.0.1:0").await.expect("a port");
    let addr = server.local_addr().expect("its address").to_string();
    let stopper = server.stopper();
    let task = tokio::spawn(async move {
        Bridge::new(app, router)
            .serve(server)
            .await
            .expect("the server ran");
    });
    Running {
        addr,
        stopper,
        task,
    }
}

impl Running {
    async fn stop(self) {
        self.stopper.stop();
        self.task.await.expect("the server task did not panic");
    }
}

// ---------------------------------------------------------------------------
// The client
// ---------------------------------------------------------------------------

const CHUNK: usize = 64 * 1024;

/// The bytes of file chunk `i`, a pattern that differs per chunk.
fn chunk_bytes(i: u64) -> Vec<u8> {
    let mut out = vec![(i % 251) as u8; CHUNK];
    out[..8].copy_from_slice(&i.to_le_bytes());
    out
}

fn expected(total: u64) -> [u8; 32] {
    let mut h = Sha256::new();
    for i in 0..total / CHUNK as u64 {
        h.update(chunk_bytes(i));
    }
    h.finalize().into()
}

/// The form around the file: the token first, then the file's head; and
/// the closing boundary.
fn form_ends() -> (Vec<u8>, Vec<u8>) {
    let head = format!(
        "--b\r\nContent-Disposition: form-data; name=\"_csrf_token\"\r\n\r\n{CSRF}\r\n\
         --b\r\nContent-Disposition: form-data; name=\"file\"; filename=\"big.bin\"\r\n\
         Content-Type: application/octet-stream\r\n\r\n"
    );
    (head.into_bytes(), b"\r\n--b--\r\n".to_vec())
}

/// What one upload got: the response, and how many body bytes the client
/// wrote before it stopped.
struct Sent {
    response: String,
    written: u64,
}

impl Sent {
    fn status(&self) -> u16 {
        self.response
            .get(9..12)
            .and_then(|s| s.parse().ok())
            .unwrap_or(0)
    }

    fn body(&self) -> &str {
        self.response
            .split_once("\r\n\r\n")
            .map_or("", |(_, body)| body)
    }
}

/// Posts a form with a file of `total` bytes, in 64 KiB chunks. With
/// `chunked`, the body goes in HTTP chunks with no length, so the route
/// and not the transport finds a body too large.
async fn upload(addr: &str, total: u64, chunked: bool) -> Sent {
    let stream = tokio::net::TcpStream::connect(addr)
        .await
        .expect("a connection");
    let (mut read, mut write) = stream.into_split();
    let (head, tail) = form_ends();
    let length = head.len() as u64 + total + tail.len() as u64;
    let framing = if chunked {
        "Transfer-Encoding: chunked".to_string()
    } else {
        format!("Content-Length: {length}")
    };
    let request = format!(
        "POST /files HTTP/1.1\r\nHost: x\r\nCookie: __Host-csrf_token={CSRF}\r\n\
         Content-Type: multipart/form-data; boundary=b\r\n{framing}\r\nConnection: close\r\n\r\n"
    );
    // The write half goes back with the count and stays open until the
    // response is read: hyper drops a connection whose client half-closes.
    let writer = tokio::spawn(async move {
        let mut written = 0u64;
        let send = async |write: &mut tokio::net::tcp::OwnedWriteHalf, bytes: Vec<u8>| {
            if chunked {
                write
                    .write_all(format!("{:x}\r\n", bytes.len()).as_bytes())
                    .await?;
                write.write_all(&bytes).await?;
                write.write_all(b"\r\n").await
            } else {
                write.write_all(&bytes).await
            }
        };
        let sent: std::io::Result<()> = async {
            write.write_all(request.as_bytes()).await?;
            send(&mut write, head).await?;
            for i in 0..total / CHUNK as u64 {
                send(&mut write, chunk_bytes(i)).await?;
                written += CHUNK as u64;
            }
            send(&mut write, tail).await?;
            if chunked {
                write.write_all(b"0\r\n\r\n").await?;
            }
            write.flush().await
        }
        .await;
        let _ = sent;
        (written, write)
    });
    let mut response = Vec::new();
    let _ = read.read_to_end(&mut response).await;
    let (written, _write) = writer.await.expect("the writer did not panic");
    Sent {
        response: String::from_utf8_lossy(&response).into_owned(),
        written,
    }
}

/// Reads an object into a hasher, one chunk at a time.
async fn digest(store: &dyn Storage, key: &ObjectKey) -> ([u8; 32], u64) {
    let mut body = store.open(key, None).await.expect("open").body;
    let mut h = Sha256::new();
    let mut n = 0u64;
    while let Some(chunk) = std::future::poll_fn(|cx| body.as_mut().poll_next(cx)).await {
        let chunk = chunk.expect("a chunk");
        n += chunk.len() as u64;
        h.update(&chunk);
    }
    (h.finalize().into(), n)
}

/// Uploads `size()` bytes through the route over `store` and asserts the
/// peak under `bound`, and the bytes stored. A small upload warms up first.
async fn measure(store: Arc<dyn Storage>, bound: u64) -> u64 {
    let total = size();
    let want = expected(total);
    let server = serve(
        Arc::clone(&store),
        RoutesConfig {
            max_bytes: total as usize,
            ..RoutesConfig::default()
        },
    )
    .await;
    let warm = upload(&server.addr, 4 * CHUNK as u64, false).await;
    assert_eq!(warm.status(), 201, "{}", warm.response);

    let base = baseline();
    let sent = upload(&server.addr, total, false).await;
    let peak = above(base);
    assert_eq!(sent.status(), 201, "{}", sent.response);
    let key = ObjectKey::parse(sent.body().trim()).expect("the address");
    let (got, n) = digest(store.as_ref(), &key).await;
    assert_eq!(n, total);
    assert_eq!(got, want, "the bytes stored are the bytes sent");
    store.delete(&key).await.expect("delete");
    server.stop().await;
    eprintln!(
        "an upload of {total} bytes through the route peaked {} KiB above the baseline",
        peak / 1024
    );
    assert!(
        peak <= bound,
        "an upload of {total} bytes held {peak} bytes, past the bound of {bound}"
    );
    peak
}

// ---------------------------------------------------------------------------
// The rows
// ---------------------------------------------------------------------------

/// The disk bound of §13.8: the store's 64 KiB chunks, the reader's chunk,
/// hyper's read buffer and the client's chunk.
const DISK_BOUND: u64 = 4 * MIB;

#[test]
fn an_upload_to_a_disk_through_the_route_stays_in_its_bound() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let store: Arc<dyn Storage> = Arc::new(brocanth_storage::LocalDisk::open(dir.path()).unwrap());
    runtime().block_on(measure(store, DISK_BOUND));
}

#[test]
fn an_upload_to_a_disk_bucket_through_the_route_stays_in_its_bound() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let bucket = Arc::new(brocanth_storage::FsBucket::open(dir.path()).unwrap());
    let store: Arc<dyn Storage> =
        Arc::new(brocanth_storage::ObjectStorage::new(bucket).with_max_object_bytes(u64::MAX));
    runtime().block_on(measure(store, DISK_BOUND));
}

/// A body past `max_bytes` is a 413 once the route has read about the
/// limit, not the whole body; and nothing is stored.
#[test]
fn a_body_past_max_bytes_is_a_413_after_about_max_bytes() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let store: Arc<dyn Storage> = Arc::new(brocanth_storage::LocalDisk::open(dir.path()).unwrap());
    runtime().block_on(async {
        let server = serve(
            Arc::clone(&store),
            RoutesConfig {
                max_bytes: 2 * MIB as usize,
                ..RoutesConfig::default()
            },
        )
        .await;
        let sent = upload(&server.addr, 256 * MIB, true).await;
        assert_eq!(sent.status(), 413, "{}", sent.response);
        assert!(sent.body().contains("help:"), "{}", sent.response);
        // The socket buffers hold a few MiB; the route stopped reading at
        // about 2 MiB, so the client could not send the rest.
        eprintln!(
            "the client wrote {} KiB before the 413",
            sent.written / 1024
        );
        assert!(
            sent.written < 64 * MIB,
            "the client wrote {} bytes before the 413",
            sent.written
        );
        server.stop().await;
    });
    let mut stack = vec![dir.path().to_path_buf()];
    while let Some(at) = stack.pop() {
        for entry in std::fs::read_dir(&at).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else {
                assert!(path.ends_with(".gitignore"), "left behind: {path:?}");
            }
        }
    }
}

/// The put bound of §13.8 for a bucket: 15 MiB of parts (D77) and the
/// HTTP client. The route adds what the disk row holds, about 2 MiB.
#[cfg(feature = "s3")]
const CLOUD_BOUND: u64 = 24 * MIB;

#[cfg(feature = "s3")]
#[test]
fn an_upload_to_minio_through_the_route_stays_in_its_bound() {
    use brocanth_storage::cloud::{CloudBucket, S3Config};
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let Some(raw) = std::env::var("BROCANTH_STORAGE_TEST_S3")
        .ok()
        .filter(|v| !v.trim().is_empty())
    else {
        eprintln!("skipped: S3 needs BROCANTH_STORAGE_TEST_S3");
        return;
    };
    // `http://key:secret@host:port/bucket`.
    let (scheme, rest) = raw.split_once("://").expect("a URL");
    let (authority, bucket) = rest.split_once('/').expect("a bucket");
    let (user, host) = authority.rsplit_once('@').expect("key:secret@");
    let (key, secret) = user.split_once(':').expect("key:secret");
    let prefix = format!(
        "upload-memory-{}",
        &ObjectKey::random().unwrap().to_hex()[..16]
    );
    let bucket = CloudBucket::s3(&S3Config {
        bucket: bucket.trim_end_matches('/').to_string(),
        region: "us-east-1".into(),
        endpoint: Some(format!("{scheme}://{host}")),
        path_style: true,
        access_key_id: Some(key.to_string()),
        secret_access_key: Some(secret.to_string()),
        prefix: Some(prefix),
        ..S3Config::default()
    })
    .expect("a client");
    let store: Arc<dyn Storage> = Arc::new(
        brocanth_storage::ObjectStorage::new(Arc::new(bucket)).with_max_object_bytes(u64::MAX),
    );
    runtime().block_on(measure(store, CLOUD_BOUND));
}
