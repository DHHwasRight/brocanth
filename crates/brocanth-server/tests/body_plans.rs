//! A route with a body plan, over a real socket.
//!
//! The server collects every request body before the handler runs, except
//! for a route named in its `BodyPlans`: that route gets an empty body and a
//! stream it reads itself (`docs/object-storage.md` D79, D80). These tests
//! prove each rule of that over the wire: what the handler gets, where each
//! limit answers, and that a handler that refuses first reads nothing.
//!
//! The requests are written by hand with a `TcpStream`, as `serves.rs` does.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use brocanth::plugin_body::{
    next_chunk, BodyError, BodyPlan, BodyPlans, BodyStream, Chunk, RequestStream,
};
use brocanth::routing::Verb;
use brocanth_server::{Request, Response, Server, Stopper};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

struct Running {
    addr: String,
    stopper: Stopper,
    task: tokio::task::JoinHandle<()>,
}

impl Running {
    async fn start<F, Fut>(configure: impl FnOnce(Server) -> Server, handle: F) -> Self
    where
        F: Fn(Request) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = Response> + Send + 'static,
    {
        let server = configure(
            Server::bind("127.0.0.1:0")
                .await
                .expect("an ephemeral port"),
        );
        let addr = server.local_addr().expect("local addr").to_string();
        let stopper = server.stopper();
        let task = tokio::spawn(async move {
            server.run(handle).await.expect("the server ran");
        });
        Self {
            addr,
            stopper,
            task,
        }
    }

    async fn stop(self) {
        self.stopper.stop();
        self.task.await.expect("the server task did not panic");
    }
}

/// One plan: `POST /upload`, at most `max` bytes, with short timeouts so a
/// test waits milliseconds and not the defaults.
fn planned(max: u64, idle: Duration, total: Duration) -> impl FnOnce(Server) -> Server {
    move |server| {
        let plans = BodyPlans::new();
        plans.add(
            BodyPlan::new(Verb::Post, "/upload", max)
                .idle(idle)
                .total(total),
        );
        server.with_body_plans(plans)
    }
}

const SHORT: Duration = Duration::from_millis(300);
const LONG: Duration = Duration::from_secs(30);

/// Reads the whole stream. Answers `200` with the size and whether the
/// collected body was empty, or the error's status and its message.
async fn drain(mut request: Request) -> Response {
    let collected_empty = request.body.is_empty();
    let Some(mut stream) = request.take_stream() else {
        return Response::text(200, format!("collected {}", request.body.len()));
    };
    let mut size = 0usize;
    while let Some(chunk) = next_chunk(stream.as_mut()).await {
        match chunk {
            Ok(bytes) => size += bytes.len(),
            Err(e) => return Response::text(e.status(), e.to_string()),
        }
    }
    Response::text(200, format!("streamed {size} empty={collected_empty}"))
}

async fn send_tolerantly(addr: &str, raw: &[u8]) -> String {
    let Ok(mut stream) = TcpStream::connect(addr).await else {
        return String::new();
    };
    let _ = stream.write_all(raw).await;
    let _ = stream.flush().await;
    let mut response = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(10), stream.read_to_end(&mut response)).await;
    String::from_utf8_lossy(&response).into_owned()
}

/// A chunked body of `pieces` chunks of `size` bytes each.
fn chunked(path: &str, pieces: usize, size: usize) -> Vec<u8> {
    let mut raw = format!(
        "POST {path} HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
    )
    .into_bytes();
    for _ in 0..pieces {
        raw.extend_from_slice(format!("{size:x}\r\n").as_bytes());
        raw.extend(std::iter::repeat_n(b'u', size));
        raw.extend_from_slice(b"\r\n");
    }
    raw.extend_from_slice(b"0\r\n\r\n");
    raw
}

#[tokio::test]
async fn a_planned_route_gets_no_collected_body_and_reads_a_stream_past_max_body() {
    // 4 MiB through a server whose `max_body` is 1 MiB: the plan's limit
    // counts, and the body is never collected.
    let server = Running::start(
        |server| planned(8 << 20, LONG, LONG)(server.max_body(1 << 20)),
        drain,
    )
    .await;
    let response = send_tolerantly(&server.addr, &chunked("/upload", 64, 64 << 10)).await;
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert!(
        response.ends_with(&format!("streamed {} empty=true", 4 << 20)),
        "{response}"
    );
    server.stop().await;
}

#[tokio::test]
async fn an_unplanned_route_keeps_max_body() {
    let server = Running::start(
        |server| planned(8 << 20, LONG, LONG)(server.max_body(1 << 10)),
        drain,
    )
    .await;
    // Another path, and the planned path under another method.
    for raw in [chunked("/other", 4, 1024), {
        let mut raw = chunked("/upload", 4, 1024);
        raw.splice(0..5, b"PUT ".iter().copied());
        raw
    }] {
        let response = send_tolerantly(&server.addr, &raw).await;
        assert!(response.starts_with("HTTP/1.1 413"), "{response}");
    }
    // Under the cap, an unplanned body is collected, as before.
    let response = send_tolerantly(&server.addr, &chunked("/other", 1, 100)).await;
    assert!(response.ends_with("collected 100"), "{response}");
    server.stop().await;
}

#[tokio::test]
async fn a_content_length_over_the_plan_is_413_before_the_handler() {
    let called = Arc::new(AtomicBool::new(false));
    let seen = Arc::clone(&called);
    let server = Running::start(planned(1000, LONG, LONG), move |request| {
        seen.store(true, Ordering::SeqCst);
        drain(request)
    })
    .await;
    // The headers alone: the server must answer without the body.
    let response = send_tolerantly(
        &server.addr,
        b"POST /upload HTTP/1.1\r\nHost: x\r\nContent-Length: 1001\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert!(response.starts_with("HTTP/1.1 413"), "{response}");
    assert!(!called.load(Ordering::SeqCst), "the handler ran");
    server.stop().await;
}

#[tokio::test]
async fn a_stream_past_the_plan_is_413_from_the_handler() {
    // Chunked, so no length warns the server: the count stops it.
    let server = Running::start(planned(10_000, LONG, LONG), drain).await;
    let response = send_tolerantly(&server.addr, &chunked("/upload", 20, 1000)).await;
    assert!(response.starts_with("HTTP/1.1 413"), "{response}");
    assert!(
        response.contains("over the limit of 10000 bytes"),
        "{response}"
    );
    assert!(response.contains("help: "), "{response}");
    server.stop().await;
}

#[tokio::test]
async fn a_body_that_stops_arriving_is_408_after_the_idle_timeout() {
    let server = Running::start(planned(1 << 20, SHORT, LONG), drain).await;
    let mut stream = TcpStream::connect(&server.addr).await.expect("connect");
    stream
        .write_all(b"POST /upload HTTP/1.1\r\nHost: x\r\nContent-Length: 10\r\n\r\nab")
        .await
        .expect("write");
    let mut bytes = Vec::new();
    let read = tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut bytes)).await;
    assert!(read.is_ok(), "the server waited past the idle timeout");
    let response = String::from_utf8_lossy(&bytes);
    assert!(response.starts_with("HTTP/1.1 408"), "{response}");
    assert!(response.contains("sent nothing"), "{response}");
    server.stop().await;
}

#[tokio::test]
async fn a_body_that_trickles_past_the_total_timeout_is_408() {
    // A byte every 50 ms never trips the idle timeout; the total does.
    let server = Running::start(planned(1 << 20, SHORT, SHORT), drain).await;
    let mut stream = TcpStream::connect(&server.addr).await.expect("connect");
    stream
        .write_all(b"POST /upload HTTP/1.1\r\nHost: x\r\nContent-Length: 100\r\n\r\n")
        .await
        .expect("write");
    let mut response = Vec::new();
    let trickle = async {
        for _ in 0..100 {
            if stream.write_all(b"t").await.is_err() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), trickle)
        .await
        .expect("the trickle ends");
    let _ = tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut response)).await;
    let response = String::from_utf8_lossy(&response);
    assert!(response.starts_with("HTTP/1.1 408"), "{response}");
    assert!(response.contains("took longer than"), "{response}");
    server.stop().await;
}

#[tokio::test]
async fn a_handler_that_refuses_first_reads_no_body_and_sends_no_100_continue() {
    // The client asks to continue and waits. A handler that answers before
    // it polls the stream makes hyper send no `100 Continue`, so the client
    // sends nothing.
    let server = Running::start(
        planned(1 << 30, LONG, LONG),
        |request: Request| async move {
            assert!(request.header("expect").is_some());
            Response::text(403, "no")
        },
    )
    .await;
    let mut stream = TcpStream::connect(&server.addr).await.expect("connect");
    stream
        .write_all(
            b"POST /upload HTTP/1.1\r\nHost: x\r\nContent-Length: 1000000\r\n\
              Expect: 100-continue\r\n\r\n",
        )
        .await
        .expect("write");
    let mut bytes = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut bytes)).await;
    let response = String::from_utf8_lossy(&bytes);
    assert!(response.starts_with("HTTP/1.1 403"), "{response}");
    assert!(!response.contains("100 Continue"), "{response}");
    server.stop().await;
}

#[tokio::test]
async fn a_handler_that_reads_gets_its_100_continue_and_the_body() {
    let server = Running::start(planned(1 << 20, LONG, LONG), drain).await;
    let mut stream = TcpStream::connect(&server.addr).await.expect("connect");
    stream
        .write_all(
            b"POST /upload HTTP/1.1\r\nHost: x\r\nContent-Length: 5\r\n\
              Expect: 100-continue\r\nConnection: close\r\n\r\n",
        )
        .await
        .expect("write");
    let mut first = [0u8; 25];
    stream
        .read_exact(&mut first)
        .await
        .expect("the interim answer");
    assert!(
        first.starts_with(b"HTTP/1.1 100 Continue"),
        "{}",
        String::from_utf8_lossy(&first)
    );
    stream.write_all(b"hello").await.expect("the body");
    let mut rest = Vec::new();
    stream.read_to_end(&mut rest).await.expect("read");
    let rest = String::from_utf8_lossy(&rest);
    assert!(rest.ends_with("streamed 5 empty=true"), "{rest}");
    server.stop().await;
}

#[tokio::test]
async fn a_plan_added_after_the_server_was_given_the_plans_counts() {
    let plans = BodyPlans::new();
    let given = plans.clone();
    let server = Running::start(move |server| server.with_body_plans(given), drain).await;
    let response = send_tolerantly(&server.addr, &chunked("/upload", 1, 10)).await;
    assert!(response.ends_with("collected 10"), "{response}");
    plans.add(BodyPlan::new(Verb::Post, "/upload", 100));
    let response = send_tolerantly(&server.addr, &chunked("/upload", 1, 10)).await;
    assert!(response.ends_with("streamed 10 empty=true"), "{response}");
    server.stop().await;
}

#[test]
fn an_in_process_request_carries_a_stream_it_was_given() {
    struct Two(usize);
    impl RequestStream for Two {
        fn poll_chunk(&mut self, _: &mut Context<'_>) -> brocanth::plugin_body::RequestChunk {
            self.0 += 1;
            Poll::Ready((self.0 <= 2).then(|| Ok(vec![b'x'])))
        }
    }
    let mut request = Request::new(Verb::Post, "/upload").with_stream(Two(0));
    assert!(request.take_stream().is_some());
    assert!(request.take_stream().is_none(), "taken once");
    assert_eq!(BodyError::TooLarge { limit: 1 }.status(), 413);
}

// ---------------------------------------------------------------------------
// D93, end to end: a stream that states its length
// ---------------------------------------------------------------------------

/// `n` bytes in chunks of 1000, counted as they are polled.
struct Sized {
    left: usize,
    polled: Arc<AtomicUsize>,
}

impl BodyStream for Sized {
    fn poll_chunk(&mut self, _: &mut Context<'_>) -> Chunk {
        self.polled.fetch_add(1, Ordering::SeqCst);
        if self.left == 0 {
            return Poll::Ready(None);
        }
        let n = self.left.min(1000);
        self.left -= n;
        Poll::Ready(Some(Ok(vec![b'd'; n])))
    }
}

#[tokio::test]
async fn a_streamed_response_with_a_length_reaches_the_client_with_that_length() {
    // `docs/object-storage.md` D93: a download streams and states its size.
    // Over a real socket the client sees the `content-length`, no
    // `chunked`, and exactly that many bytes on GET; on HEAD the same
    // length and no body, and the stream is never polled.
    const SIZE: usize = 12_345;
    let polled = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&polled);
    let server = Running::start(
        |server| server,
        move |_request: Request| {
            let polled = Arc::clone(&counter);
            async move {
                Response::stream(
                    200,
                    "application/octet-stream",
                    Sized { left: SIZE, polled },
                )
                .with_header("content-length", &SIZE.to_string())
            }
        },
    )
    .await;

    let get = send_tolerantly(
        &server.addr,
        b"GET /file HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
    )
    .await;
    let (head, body) = get.split_once("\r\n\r\n").expect("a head and a body");
    let head = head.to_ascii_lowercase();
    assert!(head.starts_with("http/1.1 200"), "{head}");
    assert!(head.contains(&format!("content-length: {SIZE}")), "{head}");
    assert!(!head.contains("transfer-encoding"), "{head}");
    assert_eq!(body.len(), SIZE);
    assert!(polled.load(Ordering::SeqCst) > 0);

    polled.store(0, Ordering::SeqCst);
    let head = send_tolerantly(
        &server.addr,
        b"HEAD /file HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
    )
    .await;
    let lower = head.to_ascii_lowercase();
    assert!(lower.starts_with("http/1.1 200"), "{head}");
    assert!(lower.contains(&format!("content-length: {SIZE}")), "{head}");
    assert!(!lower.contains("transfer-encoding"), "{head}");
    assert!(head.ends_with("\r\n\r\n"), "a HEAD sent a body: {head:?}");
    assert_eq!(polled.load(Ordering::SeqCst), 0, "a HEAD polled the stream");
    server.stop().await;
}

/// A handler holds `&Request` across an `.await`, so the stream it may
/// carry must not cost the request its `Sync`.
#[test]
fn a_request_with_a_stream_stays_send_and_sync() {
    fn shared<T: Send + Sync>() {}
    shared::<Request>();
}
