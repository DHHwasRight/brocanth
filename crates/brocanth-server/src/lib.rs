#![doc = include_str!("../README.md")]
//!
//! ---
//!
//! An HTTP entrypoint for a brocanth application, on Tokio and hyper.
//!
//! # What this crate does not know
//!
//! It does not know what a `Ctx` is, what a `Page` is, that a router exists,
//! or that middleware exists. Those types belong to the application -- the
//! scaffold writes them into `src/pages/mod.rs` and the core is generic over
//! them -- so a server crate naming them would be deciding something the
//! application is supposed to decide.
//!
//! What it takes is one async function: given a [`Request`], return a
//! [`Response`]. Routing, the middleware chain, the 404 and the 405 all live
//! on the far side of it, in `main`, where a reader can see them. This crate
//! owns sockets, tasks and HTTP framing, and nothing else. hyper's types do
//! not appear in its public API either, so swapping the implementation would
//! not reach an application.
//!
//! ```no_run
//! use brocanth_server::{Response, Server};
//!
//! #[tokio::main]
//! async fn main() -> Result<(), Box<dyn std::error::Error>> {
//!     Server::bind("127.0.0.1:3000")
//!         .await?
//!         .run(|request| async move {
//!             Response::text(200, format!("you asked for {}", request.path))
//!         })
//!         .await?;
//!     Ok(())
//! }
//! ```
//!
//! # M:N, and where it currently stops
//!
//! A connection costs a task rather than an OS thread, so ten thousand idle
//! keep-alives are affordable and Tokio's work-stealing scheduler spreads
//! handlers over the cores by itself.
//!
//! The honest limit: [`brocanth::routing::MiddlewareStack::run`] is still
//! synchronous, so a handler reached *through the chain* cannot yet `.await`.
//! Until the core grows an async chain, handler bodies occupy their worker
//! while they compute -- which is correct for CPU work and wrong for a
//! database call. The server is async all the way to the application's door;
//! the last few metres are the core's next job.
//!
//! # The core, when it is asked for
//!
//! The function above is the whole contract, and an application is free to
//! write the far side of it by hand. The `bridge` feature writes it instead:
//! [`bridge::serve`] takes an `App` and a `Router` and does the conversion,
//! the dispatch and the 404. It is off by default, so with the feature off
//! this crate is exactly what it was -- a socket and one function -- and the
//! module is not compiled at all.
//!
//! The limit above is what the bridge has to answer, and it answers it with
//! `tokio::task::spawn_blocking`: the core runs on a blocking thread so the
//! async workers stay free. The cost is one thread per concurrent request,
//! stated and measured in [`bridge`].
//!
//! A route that *can* wait does not pay it. The core's route table holds
//! handlers of two kinds, and the bridge reads the kind before it touches the
//! handler: a route that waits is awaited inline and costs a task, a route
//! that cannot is sent to a blocking thread as before. Fifty concurrent 100 ms
//! handlers are fifty OS threads in the second case and two in the first.
//! [`bridge`] has both numbers, what the inline arm does about a panicking
//! handler, and what that does not cover.

//!
//! # Stopping in Kubernetes
//!
//! Kubernetes stops a pod in this order, and each step has a setting here:
//!
//! 1. The pod is marked for deletion. The kubelet sends SIGTERM, and, at the
//!    same time, the endpoint controller removes the pod from the Service.
//!    That removal reaches every node a few seconds later.
//! 2. Readiness fails first. An application with a `/readyz` probe answers
//!    503 from the moment SIGTERM arrives (`Readiness::drain` in the core;
//!    the generated `serve` and `brocanth-observe` do it).
//! 3. The listener stays open for a drain delay
//!    ([`Server::stop_on_signals`]'s `delay`, or `[observability]
//!    drain_delay_secs` in a generated project), so the requests that still
//!    arrive during the endpoint change are answered. distroless has no
//!    `sleep` for a `preStop` hook, so the delay is in the process.
//! 4. The listener closes. Open response streams end with their last frame,
//!    and open requests have the grace period ([`Server::drain_grace`]) to
//!    finish.
//! 5. The process exits 0. The delay plus the grace must stay below
//!    `terminationGracePeriodSeconds` (30 by default), or the kubelet sends
//!    SIGKILL first.
//!
//! ```no_run
//! use std::time::Duration;
//! use brocanth_server::{Response, Server};
//!
//! #[tokio::main]
//! async fn main() -> Result<(), Box<dyn std::error::Error>> {
//!     Server::bind("0.0.0.0:3000")
//!         .await?
//!         .stop_on_signals(Duration::from_secs(5))
//!         .drain_grace(Duration::from_secs(20))
//!         .run(|_request| async { Response::text(200, "ok") })
//!         .await?;
//!     Ok(())
//! }
//! ```

#[cfg(feature = "bridge")]
pub mod bridge;
pub mod sse;
pub mod upgrade;
#[cfg(feature = "websocket")]
pub mod websocket;

use std::convert::Infallible;
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};
use std::time::Duration;

use brocanth::plugin_body::{
    BodyError, BodyPlan, BodyPlans, BodyStream, RequestChunk, RequestStream, StreamError,
    StreamGate, Streaming,
};
use brocanth::routing::Verb;
use bytes::Bytes;
use http_body_util::BodyExt;
use hyper::body::{Body as _, Frame, Incoming, SizeHint};
use hyper::service::service_fn;
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use hyper_util::server::conn::auto;
use hyper_util::server::graceful::GracefulShutdown;
use tokio::net::TcpListener;
use tokio::sync::{Notify, Semaphore};

/// The most of a request body this server holds in memory, unless
/// [`Server::max_body`] says otherwise.
///
/// Stated rather than unbounded: without a cap, one client announcing a large
/// `Content-Length` is all it takes to exhaust the process. 16 MiB is what
/// `brocanth-input`'s multipart reader accepts by default, so a form with a
/// photo from a phone arrives.
pub const MAX_BODY: usize = 16 * 1024 * 1024;

/// How long a client has to send the request line and headers, unless
/// [`Server::header_timeout`] says otherwise.
pub const HEADER_TIMEOUT: Duration = Duration::from_secs(30);

/// How long a client has to send the whole body, unless
/// [`Server::body_timeout`] says otherwise.
pub const BODY_TIMEOUT: Duration = Duration::from_secs(60);

/// How many connections are served at once, unless
/// [`Server::max_connections`] says otherwise. Past it, the server stops
/// accepting until one closes, and the kernel's backlog holds the rest.
pub const MAX_CONNECTIONS: usize = 1024;

/// How long the accept loop waits after the process ran out of file
/// descriptors or memory, before it accepts again.
const EXHAUSTED_PAUSE: Duration = Duration::from_secs(1);

/// Why a server could not start, or could not keep running.
#[derive(Debug)]
pub enum ServeError {
    /// The address was taken, malformed, or not ours to bind.
    Bind { addr: String, reason: String },
    /// Accepting a connection failed in a way that is not transient.
    Accept(std::io::Error),
    /// [`Server::stop_on_signals`] could not install its signal handler.
    Signal(std::io::Error),
}

impl std::fmt::Display for ServeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Bind { addr, reason } => write!(
                f,
                "cannot bind {addr}: {reason}\n\
                 help: stop the other process on {addr}, or set a different address or port"
            ),
            Self::Accept(e) => write!(
                f,
                "cannot accept a connection: {e}\n\
                 help: raise the open-file limit (`ulimit -n`), or lower `Server::max_connections`"
            ),
            Self::Signal(e) => write!(
                f,
                "cannot listen for SIGTERM: {e}\n\
                 help: run without `stop_on_signals`, or in a process that may install signal handlers"
            ),
        }
    }
}

impl std::error::Error for ServeError {}

/// One request, already parsed.
pub struct Request {
    /// The verb, as the router spells it.
    pub verb: Verb,
    /// The path alone. The query string is split off into [`Request::query`],
    /// because a router matching `/users/7?tab=logs` would match nothing.
    pub path: String,
    /// Everything after the first `?`, without it. Empty when there was none.
    pub query: String,
    /// The body, up to [`Server::max_body`]. Empty for the verbs that carry
    /// none, and for a route with a [`BodyPlan`]: its body is a stream, for
    /// [`Request::take_stream`].
    pub body: Bytes,
    /// The TCP peer: the address at the other end of the socket.
    ///
    /// Behind a load balancer or a reverse proxy this is the proxy, not the
    /// client. No forwarded header is read here; the client address behind a
    /// trusted proxy is `brocanth-middleware`'s `proxy_headers`. `None` only
    /// for a request built in process with [`Request::new`].
    pub peer: Option<SocketAddr>,
    headers: Vec<(String, String)>,
    /// The body of a planned route, not yet read. See
    /// [`Server::with_body_plans`]. In a `Mutex` only so that a `Request`
    /// stays `Sync`, as it was: a handler holds `&Request` across an
    /// `.await`. Nothing contends for it; [`Request::take_stream`] takes it
    /// by `&mut`.
    stream: Option<Mutex<Box<dyn RequestStream>>>,
}

impl Request {
    /// A request built in process, with no body, no query and no headers.
    ///
    /// The wire never needs it: [`Server::run`] parses what arrives. A
    /// wrapper around a handler, and a test of one, do: they make a request
    /// without a socket. `path` is the path alone; put a query string in
    /// [`Request::query`].
    pub fn new(verb: Verb, path: impl Into<String>) -> Self {
        Self {
            verb,
            path: path.into(),
            query: String::new(),
            body: Bytes::new(),
            peer: None,
            headers: Vec::new(),
            stream: None,
        }
    }

    /// The body of a route with a [`BodyPlan`], once, as a stream.
    ///
    /// [`None`] for every other route, whose body is [`Request::body`], and
    /// at every call after the first. Nothing reads the socket until the
    /// stream is polled, so a handler that refuses first costs no body. The
    /// stream counts the bytes against the plan and applies its timeouts;
    /// its [`BodyError`] carries the status to answer.
    pub fn take_stream(&mut self) -> Option<Box<dyn RequestStream>> {
        self.stream
            .take()
            .map(|held| held.into_inner().unwrap_or_else(PoisonError::into_inner))
    }

    /// Sets the body stream, for a request built in process (a wrapper, or
    /// a test of a handler that reads a stream).
    #[must_use]
    pub fn with_stream(mut self, stream: impl RequestStream) -> Self {
        self.stream = Some(Mutex::new(Box::new(stream)));
        self
    }

    /// Adds a header. Repeat for a header that may appear more than once.
    #[must_use]
    pub fn with_header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_string(), value.to_string()));
        self
    }

    /// Sets a header, and drops every other header of that name first.
    ///
    /// A wrapper uses it to hand the handler a value it decided on, such as
    /// the request id it generated, without a second copy that disagrees.
    pub fn set_header(&mut self, name: &str, value: &str) {
        self.headers
            .retain(|(held, _)| !held.eq_ignore_ascii_case(name));
        self.headers.push((name.to_string(), value.to_string()));
    }

    /// A header by name, case-insensitively, or `None`.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// Every header, in the order they arrived.
    pub fn headers(&self) -> impl Iterator<Item = (&str, &str)> {
        self.headers
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
    }
}

/// A body on its way out: every byte, or a promise of them.
///
/// The streaming half is [`brocanth::plugin_body::Streaming`] rather than a
/// type of this crate's own, because the core already owns the contract --
/// what a chunk is, and what a shutdown means to a body that has not finished
/// -- and two spellings of it would drift. hyper is still nowhere in this
/// crate's public API.
pub enum Body {
    /// Every byte. Framed with a `content-length`.
    Bytes(Bytes),
    /// Bytes that do not exist yet. Framed `chunked`, because the length is
    /// unknown by definition.
    Stream(Streaming),
}

impl Body {
    /// How many bytes, when that is knowable. [`None`] for a stream.
    pub fn len(&self) -> Option<usize> {
        match self {
            Self::Bytes(bytes) => Some(bytes.len()),
            Self::Stream(_) => None,
        }
    }

    /// Whether this body is known to carry no bytes. `false` for a stream.
    pub fn is_empty(&self) -> bool {
        self.len() == Some(0)
    }

    /// The bytes, when there are bytes. [`None`] for a stream.
    pub fn bytes(&self) -> Option<&Bytes> {
        match self {
            Self::Bytes(bytes) => Some(bytes),
            Self::Stream(_) => None,
        }
    }
}

impl<T: Into<Bytes>> From<T> for Body {
    fn from(bytes: T) -> Self {
        Self::Bytes(bytes.into())
    }
}

impl std::fmt::Debug for Body {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Bytes(bytes) => write!(f, "Bytes({} bytes)", bytes.len()),
            Self::Stream(_) => f.write_str("Stream(..)"),
        }
    }
}

/// What to send back.
pub struct Response {
    pub status: u16,
    pub body: Body,
    headers: Vec<(String, String)>,
}

impl Response {
    /// A header by name, case-insensitively, or `None`.
    ///
    /// The same reader [`Request::header`] has. A response is read as well
    /// as written: a hook checks what an earlier one set, and a test checks
    /// what the handler sent.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// Every header, in the order they were added.
    pub fn headers(&self) -> impl Iterator<Item = (&str, &str)> {
        self.headers
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
    }

    /// A response with a body and an explicit content type.
    pub fn new(status: u16, content_type: &str, body: impl Into<Bytes>) -> Self {
        Self {
            status,
            body: Body::Bytes(body.into()),
            headers: vec![("content-type".to_string(), content_type.to_string())],
        }
    }

    /// A response whose body is written as it is produced.
    ///
    /// The first bytes reach the client before the last are made, which is
    /// what SSE, a streamed shell and a large download all need. There is no
    /// `content-length` and no `ETag`: neither is knowable here. A handler
    /// that knows the length (a file of a known size) states it with
    /// `with_header("content-length", ..)`, and the body is framed by it.
    ///
    /// A stream that may live a long time should implement
    /// [`BodyStream::finish`], or a deploy waits for it. See
    /// [`Server::drain_grace`].
    pub fn stream(status: u16, content_type: &str, stream: impl BodyStream) -> Self {
        Self {
            status,
            body: Body::Stream(Streaming::new(stream)),
            headers: vec![("content-type".to_string(), content_type.to_string())],
        }
    }

    /// `text/event-stream`, with the two headers every SSE client needs:
    /// nothing may cache it and nothing may buffer it.
    ///
    /// [`sse::channel`] builds the stream from async code without a
    /// hand-written `poll`.
    pub fn events(stream: impl BodyStream) -> Self {
        Self::stream(200, "text/event-stream", stream)
            .with_header("cache-control", "no-cache")
            .with_header("x-accel-buffering", "no")
    }

    /// `101 Switching Protocols` to `protocol`: the connection leaves HTTP
    /// after these headers, and `on_socket` runs with it.
    ///
    /// The headers are `connection: upgrade` and `upgrade: <protocol>`. A
    /// protocol with a handshake of its own adds its headers with
    /// [`Response::with_header`]; the `websocket` feature's
    /// `Handshake::response` does it for a WebSocket. See [`upgrade`].
    pub fn upgrade<F, Fut>(protocol: &str, on_socket: F) -> Self
    where
        F: FnOnce(upgrade::Socket) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        Self {
            status: 101,
            body: Body::Stream(upgrade::switch(on_socket)),
            headers: vec![
                ("connection".to_string(), "upgrade".to_string()),
                ("upgrade".to_string(), protocol.to_string()),
            ],
        }
    }

    /// `text/plain; charset=utf-8`.
    pub fn text(status: u16, body: impl Into<Bytes>) -> Self {
        Self::new(status, "text/plain; charset=utf-8", body)
    }

    /// `text/html; charset=utf-8`.
    pub fn html(status: u16, body: impl Into<Bytes>) -> Self {
        Self::new(status, "text/html; charset=utf-8", body)
    }

    /// `application/json`. The body is sent as given; this crate has no JSON
    /// encoder and does not want one.
    pub fn json(status: u16, body: impl Into<Bytes>) -> Self {
        Self::new(status, "application/json", body)
    }

    /// Adds a header. Repeat for a header that may appear more than once.
    #[must_use]
    pub fn with_header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_string(), value.to_string()));
        self
    }

    /// Drops every header with this name, ignoring case.
    ///
    /// The counterpart of [`with_header`](Self::with_header), which appends
    /// because `set-cookie` has to repeat. A single-valued header does not:
    /// two `content-type` lines are not an override, they are two claims
    /// and the client picks. A caller replacing one drops it first.
    #[must_use]
    pub fn without_header(mut self, name: &str) -> Self {
        self.headers
            .retain(|(held, _)| !held.eq_ignore_ascii_case(name));
        self
    }
}

/// Stops a running server.
///
/// Cloneable and `Send`, so it can go to a signal handler or a test. Stopping
/// closes the listener and lets connections already in flight finish.
#[derive(Clone)]
pub struct Stopper(Arc<Notify>);

impl Stopper {
    /// Asks the accept loop to stop. `run` returns once in-flight connections
    /// have drained.
    pub fn stop(&self) {
        // `notify_waiters` would be lost if `run` has not reached its select
        // yet; the permit `notify_one` stores survives that race.
        self.0.notify_one();
    }
}

/// A bound listener, waiting to be given a handler.
pub struct Server {
    listener: TcpListener,
    stop: Arc<Notify>,
    streams: StreamGate,
    drain: Option<Duration>,
    signals: Option<Duration>,
    limits: Limits,
    body_plans: BodyPlans,
}

/// What one client may cost: in memory, in time, and in connections.
#[derive(Clone, Copy, Debug)]
struct Limits {
    max_body: usize,
    header_timeout: Duration,
    body_timeout: Duration,
    max_connections: usize,
}

impl Server {
    /// Binds, without accepting anything yet.
    ///
    /// Binding here rather than in `run` is deliberate: "the port is taken" is
    /// something an application wants to report *before* it announces that it
    /// started.
    pub async fn bind(addr: &str) -> Result<Self, ServeError> {
        let listener = TcpListener::bind(addr)
            .await
            .map_err(|e| ServeError::Bind {
                addr: addr.to_string(),
                reason: e.to_string(),
            })?;
        Ok(Self {
            listener,
            stop: Arc::new(Notify::new()),
            streams: StreamGate::new(),
            drain: None,
            signals: None,
            limits: Limits {
                max_body: MAX_BODY,
                header_timeout: HEADER_TIMEOUT,
                body_timeout: BODY_TIMEOUT,
                max_connections: MAX_CONNECTIONS,
            },
            body_plans: BodyPlans::new(),
        })
    }

    /// The most of a request body this server holds in memory, in bytes.
    /// A larger body gets 413 and never reaches the handler. Default
    /// [`MAX_BODY`], 16 MiB. A route with a [`BodyPlan`] has the plan's
    /// limit instead, and its body is never held.
    #[must_use]
    pub fn max_body(mut self, bytes: usize) -> Self {
        self.limits.max_body = bytes;
        self
    }

    /// How long a client has to send its request line and headers before
    /// the connection is closed. Default [`HEADER_TIMEOUT`]. A client that
    /// sends one byte a minute (slowloris) holds a connection no longer
    /// than this.
    #[must_use]
    pub fn header_timeout(mut self, timeout: Duration) -> Self {
        self.limits.header_timeout = timeout;
        self
    }

    /// How long a client has to send the whole body. Past it the request
    /// gets 408 and the handler does not run. Default [`BODY_TIMEOUT`]. A
    /// route with a [`BodyPlan`] has the plan's timeouts instead.
    #[must_use]
    pub fn body_timeout(mut self, timeout: Duration) -> Self {
        self.limits.body_timeout = timeout;
        self
    }

    /// How many connections are served at once. Past it the server stops
    /// accepting until one closes. Default [`MAX_CONNECTIONS`]. An open
    /// SSE stream or WebSocket counts, so a server with many subscribers
    /// raises it, and the process's open-file limit with it.
    #[must_use]
    pub fn max_connections(mut self, connections: usize) -> Self {
        self.limits.max_connections = connections.max(1);
        self
    }

    /// The address actually bound. Port 0 becomes a real port here, which is
    /// how the tests get one without racing for a fixed number.
    pub fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    /// A handle that stops this server.
    pub fn stopper(&self) -> Stopper {
        Stopper(Arc::clone(&self.stop))
    }

    /// Every response body this server still has open.
    ///
    /// [`Server::run`] closes it the moment the listener stops, which is what
    /// tells an SSE stream to send its last frame and end. A caller that
    /// wants to close it earlier -- or to read how many are open -- takes a
    /// clone of this.
    pub fn streams(&self) -> &StreamGate {
        &self.streams
    }

    /// Shares the gate with whoever else owns one.
    ///
    /// [`bridge::Bridge::serve`](crate::bridge::Bridge::serve) hands over the
    /// application's own
    /// [`App::streams`](brocanth::plugin_app::App::streams), so that a stop
    /// arriving at the listener and a stop arriving at
    /// [`App::shutdown`](brocanth::plugin_app::App::shutdown) close one gate
    /// rather than two halves of one.
    #[must_use]
    pub fn with_streams(mut self, streams: StreamGate) -> Self {
        self.streams = streams;
        self
    }

    /// The routes whose request body this server streams, and not collects.
    ///
    /// The server reads the plans at each request head. For a request whose
    /// method and exact path match a [`BodyPlan`], it collects nothing: the
    /// handler gets an empty [`Request::body`] and the body as a stream from
    /// [`Request::take_stream`] (through the bridge, `RequestBody::take` on
    /// the core request). A `Content-Length` over the plan's limit is 413 at
    /// once. Past that, the stream yields the error, and the handler answers
    /// its status: 413 past the limit, 408 after the plan's idle timeout
    /// (30 s with no byte) or its total timeout (one hour), 400 for a body
    /// that broke off. Both timeouts start at the first poll, so a handler
    /// that waits for a slot before it reads is not cut for the wait.
    ///
    /// Shared: a plan added to the [`BodyPlans`] after this call still
    /// counts. [`bridge::Bridge::serve`](crate::bridge::Bridge::serve)
    /// hands over the application's own
    /// [`App::body_plans`](brocanth::plugin_app::App::body_plans).
    #[must_use]
    pub fn with_body_plans(mut self, plans: BodyPlans) -> Self {
        self.body_plans = plans;
        self
    }

    /// How long to wait, after the gate is closed, for the connections still
    /// in flight.
    ///
    /// [`None`] -- the default, and what this server did before it could
    /// stream -- waits for as long as they take. That is right for a request
    /// that is merely slow and wrong for a body that never ends: a stream
    /// that does not implement [`BodyStream::finish`] holds the deploy open
    /// for ever. With a budget, whatever is still open when it expires is
    /// dropped, and those clients see a truncated response.
    #[must_use]
    pub fn drain_grace(mut self, grace: Duration) -> Self {
        self.drain = Some(grace);
        self
    }

    /// Stops on SIGTERM or SIGINT (Ctrl-C where there are no Unix signals),
    /// `delay` after it arrives.
    ///
    /// Off by default. Turn it on in a binary that serves with
    /// [`Server::run`] and nothing else: a process that is PID 1 in a
    /// container has no default action for SIGTERM, so without a handler it
    /// ignores the stop and is killed at the end of the grace period.
    ///
    /// The stop is the one [`Stopper::stop`] makes. During `delay` the
    /// listener still accepts, so the requests a load balancer sends while
    /// it removes this endpoint are answered. Then it closes, open response
    /// streams are told to end (an SSE stream sends its last frame), and
    /// open requests have [`Server::drain_grace`] to finish. `run` returns
    /// `Ok`, so `main` exits 0. See the crate documentation for the whole
    /// Kubernetes sequence.
    #[must_use]
    pub fn stop_on_signals(mut self, delay: Duration) -> Self {
        self.signals = Some(delay);
        self
    }

    /// Accepts until [`Stopper::stop`], serving each connection as a task.
    ///
    /// `handle` is cloned into every connection, so it is `Fn` rather than
    /// `FnMut`: state shared between requests has to say so in its own type.
    /// Each call returns a future, which is what lets a handler await without
    /// occupying a thread.
    pub async fn run<F, Fut>(self, handle: F) -> Result<(), ServeError>
    where
        F: Fn(Request) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Response> + Send,
    {
        let handle = Arc::new(handle);
        let limits = self.limits;
        let mut builder = auto::Builder::new(TokioExecutor::new());
        // hyper applies a header read timeout only when it has a timer.
        builder
            .http1()
            .timer(TokioTimer::new())
            .header_read_timeout(limits.header_timeout);
        builder.http2().timer(TokioTimer::new());
        let slots = Arc::new(Semaphore::new(limits.max_connections));
        // hyper's own drain: it tells each connection to finish -- a GOAWAY on
        // h2, no further keep-alive on h1 -- and resolves when the last one is
        // done. Counting connections by hand would get the protocol half wrong.
        let graceful = GracefulShutdown::new();
        // Every connection task, so none outlives `run`. Each task holds a
        // clone of `handle`, and the caller may need sole ownership of what
        // that clone holds once `run` is over: a drain that timed out, or a
        // `run` future that was dropped, aborts them all (a `JoinSet`
        // aborts its tasks when it is dropped).
        let mut connections = tokio::task::JoinSet::new();

        // Installed before the first accept, so a client that was answered
        // knows a signal from now on stops the server.
        let signals = match self.signals {
            None => None,
            Some(delay) => {
                let terminated = terminated().map_err(ServeError::Signal)?;
                let stopper = self.stopper();
                Some(tokio::spawn(async move {
                    terminated.await;
                    tokio::time::sleep(delay).await;
                    stopper.stop();
                }))
            }
        };

        loop {
            // A slot first, then the accept: at the cap the server stops
            // taking connections, rather than taking them and holding a
            // task for each.
            let slot = tokio::select! {
                biased;
                () = self.stop.notified() => break,
                slot = Arc::clone(&slots).acquire_owned() => {
                    slot.expect("the semaphore is never closed")
                }
            };
            let accepted = tokio::select! {
                // Biased so a pending stop wins over a connection that arrived
                // in the same tick; a busy listener could otherwise outrun it.
                biased;
                () = self.stop.notified() => break,
                accepted = self.listener.accept() => accepted,
            };

            let (stream, peer) = match accepted {
                Ok(pair) => pair,
                // One failed handshake says nothing about the listener; a
                // listener that is genuinely broken will fail again.
                Err(e) if transient(&e) => continue,
                // Out of file descriptors or memory. The listener is fine;
                // the process is full. Wait for connections to close, then
                // accept again, as hyper's and axum's examples do. Returning
                // would stop a replica that is merely busy.
                Err(e) if exhausted(&e) => {
                    eprintln!(
                        "brocanth-server: cannot accept a connection: {e}; \
                         accepting again in {EXHAUSTED_PAUSE:?}"
                    );
                    tokio::select! {
                        biased;
                        () = self.stop.notified() => break,
                        () = tokio::time::sleep(EXHAUSTED_PAUSE) => continue,
                    }
                }
                Err(e) => return Err(ServeError::Accept(e)),
            };

            // Reap the finished tasks, so the set holds only open ones.
            while connections.try_join_next().is_some() {}

            let handle = Arc::clone(&handle);
            let builder = builder.clone();
            let watcher = graceful.watcher();
            let streams = self.streams.clone();
            let plans = self.body_plans.clone();
            connections.spawn(async move {
                let service = service_fn(move |req: hyper::Request<Incoming>| {
                    let handle = Arc::clone(&handle);
                    let streams = streams.clone();
                    let plans = plans.clone();
                    async move {
                        Ok::<_, Infallible>(
                            exchange(req, peer, handle.as_ref(), &streams, limits, &plans).await,
                        )
                    }
                });
                let conn = builder.serve_connection_with_upgrades(TokioIo::new(stream), service);
                let _ = watcher.watch(conn).await;
                drop(slot);
            });
        }

        // ADR 2 arriving at the wire. The listener is closed; hyper's drain
        // tells each connection to finish, and this tells each open response
        // body to. Without it a subscriber on an SSE endpoint keeps its
        // connection in flight, hyper's drain waits for the connection, and
        // the deploy waits for the subscriber.
        self.streams.close();
        if let Some(signals) = signals {
            signals.abort();
        }

        // hyper's connections first, then the sockets that left hyper after
        // a 101: an upgraded connection is not hyper's to wait for, so it is
        // counted on the gate instead (see `upgrade`).
        let streams = self.streams.clone();
        let drained = async move {
            graceful.shutdown().await;
            streams.drained().await;
        };
        match self.drain {
            None => drained.await,
            Some(grace) => {
                if tokio::time::timeout(grace, drained).await.is_err() {
                    // Abort every connection task and wait until each one
                    // is dropped, with its body and its clone of `handle`.
                    // A client mid-frame sees a truncated response; the
                    // alternative is a deploy that never finishes.
                    connections.shutdown().await;
                    return Ok(());
                }
            }
        }
        Ok(())
    }
}

/// A future that resolves at SIGTERM or SIGINT. The handlers are installed
/// when this returns, not when the future is first polled.
fn terminated() -> std::io::Result<impl Future<Output = ()> + Send> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut term = signal(SignalKind::terminate())?;
        let mut int = signal(SignalKind::interrupt())?;
        Ok(async move {
            tokio::select! {
                _ = term.recv() => {}
                _ = int.recv() => {}
            }
        })
    }
    #[cfg(not(unix))]
    {
        Ok(async {
            let _ = tokio::signal::ctrl_c().await;
        })
    }
}

/// Whether an accept error says the process, not the listener, is out of a
/// resource: file descriptors (`EMFILE`, `ENFILE`), socket buffers
/// (`ENOBUFS`) or memory (`ENOMEM`). Each one passes when connections close.
fn exhausted(e: &std::io::Error) -> bool {
    if e.kind() == std::io::ErrorKind::OutOfMemory {
        return true;
    }
    #[cfg(unix)]
    {
        // The numbers are the same on Linux and the BSDs but for ENOBUFS.
        const ENOMEM: i32 = 12;
        const ENFILE: i32 = 23;
        const EMFILE: i32 = 24;
        const ENOBUFS: i32 = if cfg!(any(target_os = "linux", target_os = "android")) {
            105
        } else {
            55
        };
        matches!(e.raw_os_error(), Some(ENOMEM | ENFILE | EMFILE | ENOBUFS))
    }
    #[cfg(windows)]
    {
        // WSAEMFILE and WSAENOBUFS.
        matches!(e.raw_os_error(), Some(10024 | 10055))
    }
    #[cfg(not(any(unix, windows)))]
    {
        false
    }
}

/// Whether an accept error is worth ignoring.
///
/// These are all "that one client went away", which says nothing about the
/// listener.
fn transient(e: &std::io::Error) -> bool {
    use std::io::ErrorKind::*;
    matches!(
        e.kind(),
        ConnectionAborted | ConnectionReset | Interrupted | WouldBlock | TimedOut
    )
}

/// A body on the way to hyper: one chunk, or a stream of them.
///
/// It exists so that `Full<Bytes>` is not this crate's only answer. hyper
/// asks a body for one `poll_frame`, which is exactly the shape
/// [`BodyStream`] has, so the streaming arm is a forward and nothing else.
pub struct OutBody(Out);

enum Out {
    /// One chunk, or none. `None` after it has been taken.
    Once(Option<Bytes>),
    Stream(Streaming),
}

impl OutBody {
    fn once(bytes: Bytes) -> Self {
        Self(Out::Once(Some(bytes)))
    }

    fn empty() -> Self {
        Self(Out::Once(None))
    }

    fn stream(stream: Streaming) -> Self {
        Self(Out::Stream(stream))
    }
}

impl hyper::body::Body for OutBody {
    type Data = Bytes;
    type Error = StreamError;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        match &mut self.get_mut().0 {
            Out::Once(slot) => Poll::Ready(slot.take().map(|bytes| Ok(Frame::data(bytes)))),
            Out::Stream(stream) => match stream.poll_chunk(cx) {
                Poll::Pending => Poll::Pending,
                Poll::Ready(None) => Poll::Ready(None),
                Poll::Ready(Some(Ok(chunk))) => {
                    Poll::Ready(Some(Ok(Frame::data(Bytes::from(chunk)))))
                }
                // The status and the headers are already on the wire, so
                // there is no clean 500 to be had: hyper stops writing and
                // the client sees a response that ends early. PLAN.md §3
                // buffers by default for exactly this reason.
                Poll::Ready(Some(Err(e))) => Poll::Ready(Some(Err(e))),
            },
        }
    }

    fn is_end_stream(&self) -> bool {
        matches!(&self.0, Out::Once(None))
    }

    /// Exact for a buffered body, so hyper writes a `content-length`.
    /// Unknown for a stream, so hyper writes `transfer-encoding: chunked` and
    /// the first chunk can leave before the last exists.
    fn size_hint(&self) -> SizeHint {
        match &self.0 {
            Out::Once(Some(bytes)) => SizeHint::with_exact(bytes.len() as u64),
            Out::Once(None) => SizeHint::with_exact(0),
            Out::Stream(_) => SizeHint::default(),
        }
    }
}

/// One request, from hyper's types into ours and back.
async fn exchange<F, Fut>(
    mut req: hyper::Request<Incoming>,
    peer: SocketAddr,
    handle: &F,
    streams: &StreamGate,
    limits: Limits,
    plans: &BodyPlans,
) -> hyper::Response<OutBody>
where
    F: Fn(Request) -> Fut,
    Fut: Future<Output = Response>,
{
    // Taken before the request is read into ours, because reading consumes
    // it. Unused unless the page answers 101; then it is the connection.
    let switched = hyper::upgrade::on(&mut req);
    let request = match read(req, peer, limits, plans).await {
        Ok(request) => request,
        // A verb the router has no name for cannot be dispatched, and 404
        // would be a claim about the path, which may be perfectly good.
        Err(Rejected::UnknownVerb) => {
            return render(Response::text(501, "Not Implemented"), false, streams, None)
        }
        // The handler is never called. Handing it the first two megabytes, or
        // an empty body, would let it act on a request nobody sent -- and an
        // empty body is indistinguishable from a legitimate empty POST.
        Err(Rejected::TooLarge) => {
            return render(
                Response::text(413, "Payload Too Large"),
                false,
                streams,
                None,
            )
        }
        // The client stopped sending, or sent a body that does not frame.
        // Not a size problem, so not a 413.
        Err(Rejected::Unreadable) => {
            return render(Response::text(400, "Bad Request"), false, streams, None)
        }
        Err(Rejected::Slow) => {
            return render(
                Response::text(408, "Request Timeout").with_header("connection", "close"),
                false,
                streams,
                None,
            )
        }
    };

    // HEAD is GET without the body, and a handler should not have to know
    // that. A page answers HEAD correctly by answering GET at all.
    let head_only = request.verb == Verb::Head;
    render(handle(request).await, head_only, streams, Some(switched))
}

/// Ours into hyper's.
///
/// `streams` is where an unfinished body is registered, so that a shutdown
/// can reach it. A body that arrives already registered -- every body that
/// came through the bridge, because
/// [`App::finish`](brocanth::plugin_app::App::finish) registers it -- is left
/// alone rather than counted twice.
///
/// `switched` is the connection, for a 101 whose body is an upgrade: the
/// socket's function is spawned on it, under a ticket from `streams`.
fn render(
    response: Response,
    head_only: bool,
    streams: &StreamGate,
    switched: Option<hyper::upgrade::OnUpgrade>,
) -> hyper::Response<OutBody> {
    let length = response.body.len();
    let status = response.status;

    let mut out = hyper::Response::builder().status(response.status);
    for (name, value) in &response.headers {
        // With the bytes in hand, the framing is this server's to state: a
        // handler's own `content-length` would be a second one, or a wrong
        // one. A stream keeps the handler's, because only it knows.
        if length.is_some()
            && (name.eq_ignore_ascii_case("content-length")
                || name.eq_ignore_ascii_case("transfer-encoding"))
        {
            continue;
        }
        out = out.header(name, value);
    }

    let body = match (head_only, response.body) {
        // HEAD on a route that upgrades. GET falls back for HEAD, so the
        // page answered 101 -- but a HEAD switches nothing, and a 101 with
        // no switch leaves the client holding a dead connection.
        (true, Body::Stream(stream)) if stream.is_upgrade() => {
            return hyper::Response::builder()
                .status(405)
                .header("allow", "GET")
                .body(OutBody::once(Bytes::from_static(b"Method Not Allowed")))
                .expect("a response built from literals always builds");
        }
        // A HEAD still advertises the length the body would have had: one
        // advertising zero is worse than one advertising nothing. A stream
        // has no length to advertise, so it says nothing and the stream is
        // dropped unpolled -- which is what HEAD means.
        (true, _) => {
            if let Some(length) = length {
                out = out.header("content-length", length.to_string());
            }
            OutBody::empty()
        }
        (false, Body::Bytes(bytes)) => OutBody::once(bytes),
        (false, Body::Stream(mut stream)) if stream.is_upgrade() => {
            let on_socket = upgrade::taken(&mut stream);
            match (status, on_socket, switched) {
                (101, Some(on_socket), Some(switched)) => {
                    let ticket = streams.ticket();
                    tokio::spawn(async move {
                        // An error here is a client that left between the
                        // 101 and the switch. Nobody is left to tell.
                        if let Ok(io) = switched.await {
                            on_socket(upgrade::Socket::upgraded(io, ticket)).await;
                        }
                    });
                    OutBody::empty()
                }
                // A 101 needs a connection to switch and a function to run
                // on it; another status with an upgrade is a page bug.
                // Either way nothing can be switched, and saying 101 anyway
                // would leave the client holding a dead connection.
                _ => return failed(),
            }
        }
        (false, Body::Stream(mut stream)) => {
            if !stream.is_watched() {
                stream.watch(streams);
            }
            OutBody::stream(stream)
        }
    };

    // Only fails for a header a handler built out of bytes hyper refuses.
    // Losing the headers beats losing the response.
    out.body(body).unwrap_or_else(|_| failed())
}

/// A plain 500, built from literals so that it always builds.
fn failed() -> hyper::Response<OutBody> {
    hyper::Response::builder()
        .status(500)
        .body(OutBody::once(Bytes::from_static(b"Internal Server Error")))
        .expect("a response with no custom headers always builds")
}

/// Why a request never reached the application.
enum Rejected {
    /// A verb the router has no name for.
    UnknownVerb,
    /// A body past [`Server::max_body`].
    TooLarge,
    /// A body that broke off or did not frame: a client that left, or bad
    /// chunking.
    Unreadable,
    /// A body that took longer than [`Server::body_timeout`].
    Slow,
}

/// hyper's types into ours.
async fn read(
    req: hyper::Request<Incoming>,
    peer: SocketAddr,
    limits: Limits,
    plans: &BodyPlans,
) -> Result<Request, Rejected> {
    let verb = Verb::from_http(req.method()).ok_or(Rejected::UnknownVerb)?;

    let (parts, incoming) = req.into_parts();
    let path = parts.uri.path().to_string();
    let query = parts.uri.query().unwrap_or("").to_string();

    let headers = parts
        .headers
        .iter()
        .map(|(name, value)| (name.as_str().to_string(), latin1(value.as_bytes())))
        .collect();

    // A planned route reads its own body, as a stream. Nothing is read
    // here, so hyper sends no `100 Continue` until the handler polls.
    if let Some(plan) = plans.find(verb, &path) {
        let declared = parts
            .headers
            .get(hyper::header::CONTENT_LENGTH)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<u64>().ok());
        if declared.is_some_and(|length| length > plan.max_bytes()) {
            return Err(Rejected::TooLarge);
        }
        return Ok(Request {
            verb,
            path,
            query,
            body: Bytes::new(),
            peer: Some(peer),
            headers,
            stream: Some(Mutex::new(Box::new(Streamed::new(incoming, &plan)))),
        });
    }

    // Capped while reading rather than after: the point is not to hold it in
    // the first place.
    let collected = tokio::time::timeout(
        limits.body_timeout,
        http_body_util::Limited::new(incoming, limits.max_body).collect(),
    )
    .await
    .map_err(|_| Rejected::Slow)?;
    let body = collected
        .map_err(|e| {
            if e.is::<http_body_util::LengthLimitError>() {
                Rejected::TooLarge
            } else {
                Rejected::Unreadable
            }
        })?
        .to_bytes();

    Ok(Request {
        verb,
        path,
        query,
        body,
        peer: Some(peer),
        headers,
        stream: None,
    })
}

/// A timer a [`Streamed`] body holds.
type Timer = Pin<Box<tokio::time::Sleep>>;

/// The body of a planned route, read as the handler polls it.
///
/// It counts the bytes against the plan, and turns each `Bytes` into a
/// `Vec` with `Vec::from`, which copies nothing when the buffer is not
/// shared. The timers start at the first poll and run on the runtime that
/// read the request head, so a handler may poll from a blocking thread.
struct Streamed {
    incoming: Incoming,
    read: u64,
    max_bytes: u64,
    idle: Duration,
    total: Duration,
    runtime: tokio::runtime::Handle,
    /// Started at the first poll: the idle timer and the deadline.
    timers: Option<(Timer, Timer)>,
    done: bool,
}

impl Streamed {
    fn new(incoming: Incoming, plan: &BodyPlan) -> Self {
        Self {
            incoming,
            read: 0,
            max_bytes: plan.max_bytes(),
            idle: plan.idle_timeout(),
            total: plan.total_timeout(),
            runtime: tokio::runtime::Handle::current(),
            timers: None,
            done: false,
        }
    }

    /// Ends the stream with `error`: every later poll is the end.
    fn fail(&mut self, error: BodyError) -> RequestChunk {
        self.done = true;
        Poll::Ready(Some(Err(error)))
    }
}

impl RequestStream for Streamed {
    fn poll_chunk(&mut self, cx: &mut Context<'_>) -> RequestChunk {
        if self.done {
            return Poll::Ready(None);
        }
        let (idle, total) = (self.idle, self.total);
        let runtime = &self.runtime;
        let (_, deadline) = self.timers.get_or_insert_with(|| {
            let _entered = runtime.enter();
            let now = tokio::time::Instant::now();
            (
                Box::pin(tokio::time::sleep_until(now + idle)),
                Box::pin(tokio::time::sleep_until(now + total)),
            )
        });
        if deadline.as_mut().poll(cx).is_ready() {
            return self.fail(BodyError::Slow { after: total });
        }
        loop {
            match Pin::new(&mut self.incoming).poll_frame(cx) {
                Poll::Ready(Some(Ok(frame))) => {
                    // Trailers carry no body bytes.
                    let Ok(data) = frame.into_data() else {
                        continue;
                    };
                    self.read += data.len() as u64;
                    if self.read > self.max_bytes {
                        return self.fail(BodyError::TooLarge {
                            limit: self.max_bytes,
                        });
                    }
                    if let Some((idle_timer, _)) = &mut self.timers {
                        idle_timer
                            .as_mut()
                            .reset(tokio::time::Instant::now() + idle);
                    }
                    if data.is_empty() {
                        continue;
                    }
                    return Poll::Ready(Some(Ok(Vec::from(data))));
                }
                Poll::Ready(Some(Err(e))) => {
                    return self.fail(BodyError::Broken(e.to_string()));
                }
                Poll::Ready(None) => {
                    self.done = true;
                    return Poll::Ready(None);
                }
                Poll::Pending => {
                    let expired = self
                        .timers
                        .as_mut()
                        .is_some_and(|(idle_timer, _)| idle_timer.as_mut().poll(cx).is_ready());
                    if expired {
                        return self.fail(BodyError::Idle { after: idle });
                    }
                    return Poll::Pending;
                }
            }
        }
    }
}

/// A header value as text, every byte kept.
///
/// A value is visible ASCII almost always. The rest is `obs-text`, which
/// RFC 9110 §5.5 reads as ISO-8859-1: each byte is the character with that
/// code. Reading it so keeps every byte, where `to_str` refused the whole
/// value, and one such byte in a sibling application's cookie emptied the
/// `Cookie` header with the session in it. [`latin1_bytes`] gives the
/// bytes back.
fn latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|&byte| char::from(byte)).collect()
}

/// The bytes [`latin1`] read, or `None` for a character past U+00FF, which
/// no header byte is.
#[cfg_attr(not(feature = "bridge"), allow(dead_code))]
pub(crate) fn latin1_bytes(text: &str) -> Option<Vec<u8>> {
    text.chars().map(|c| u8::try_from(c).ok()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_head_on_an_upgrade_route_is_a_405_and_not_a_101() {
        let gate = StreamGate::new();
        let out = render(Response::upgrade("echo", |_| async {}), true, &gate, None);
        assert_eq!(out.status(), 405);
        assert_eq!(gate.open_streams(), 0, "no socket, so no ticket");
    }

    #[test]
    fn a_handler_content_length_is_not_a_second_one() {
        let response = Response::text(200, "0123456789").with_header("content-length", "3");
        let out = render(response, true, &StreamGate::new(), None);
        let lengths: Vec<_> = out.headers().get_all("content-length").iter().collect();
        assert_eq!(lengths, ["10"]);
        let response = Response::text(200, "0123456789").with_header("Content-Length", "10");
        let out = render(response, false, &StreamGate::new(), None);
        assert_eq!(out.headers().get_all("content-length").iter().count(), 0);
    }

    /// A file download streams and states its size: hyper frames the body
    /// by it, and a `HEAD` says it with no body.
    #[test]
    fn a_stream_with_a_length_keeps_it_on_get_and_on_head() {
        struct Empty;
        impl BodyStream for Empty {
            fn poll_chunk(&mut self, _: &mut Context<'_>) -> brocanth::plugin_body::Chunk {
                Poll::Ready(None)
            }
        }
        for head in [false, true] {
            let response = Response::stream(200, "application/octet-stream", Empty)
                .with_header("content-length", "10");
            let out = render(response, head, &StreamGate::new(), None);
            let lengths: Vec<_> = out.headers().get_all("content-length").iter().collect();
            assert_eq!(lengths, ["10"], "head: {head}");
        }
    }

    #[test]
    fn running_out_of_descriptors_is_exhaustion_and_not_a_broken_listener() {
        use std::io::{Error, ErrorKind};
        assert!(exhausted(&Error::from_raw_os_error(24)), "EMFILE");
        assert!(exhausted(&Error::from_raw_os_error(23)), "ENFILE");
        assert!(exhausted(&Error::from(ErrorKind::OutOfMemory)));
        assert!(!exhausted(&Error::new(ErrorKind::AddrNotAvailable, "")));
    }

    #[test]
    fn a_header_byte_past_ascii_survives_the_round_trip() {
        let raw = b"theme=caf\xe9; session=abc";
        let text = latin1(raw);
        assert!(text.ends_with("session=abc"), "{text}");
        assert_eq!(latin1_bytes(&text).as_deref(), Some(&raw[..]));
        assert_eq!(latin1_bytes("\u{20ac}"), None);
    }

    #[test]
    fn every_serve_error_says_what_to_do() {
        let errors = [
            ServeError::Bind {
                addr: "0.0.0.0:3000".into(),
                reason: "address in use".into(),
            },
            ServeError::Accept(std::io::Error::other("too many open files")),
            ServeError::Signal(std::io::Error::other("denied")),
        ];
        for error in errors {
            let text = error.to_string();
            assert!(text.contains("\nhelp: "), "{text}");
        }
    }

    #[test]
    fn a_response_carries_its_content_type() {
        let text = Response::text(200, "hi");
        assert_eq!(text.status, 200);
        assert_eq!(text.headers[0].1, "text/plain; charset=utf-8");
        assert_eq!(text.body.len(), Some(2));
        assert_eq!(Response::json(201, "{}").headers[0].1, "application/json");
        assert_eq!(
            Response::html(200, "<p>").headers[0].1,
            "text/html; charset=utf-8"
        );
    }

    #[test]
    fn a_replaced_header_is_not_a_second_one() {
        // `Response::html` seeds a content type and a page may answer
        // JSON. Appending left both on the wire, and which one applied was
        // the client's choice.
        let out = Response::html(200, "{}")
            .without_header("Content-Type")
            .with_header("content-type", "application/json");
        let types: Vec<&str> = out
            .headers
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case("content-type"))
            .map(|(_, value)| value.as_str())
            .collect();
        assert_eq!(types, ["application/json"]);

        // And a header that is meant to repeat still does.
        let out = Response::html(200, "")
            .with_header("set-cookie", "a=1")
            .with_header("set-cookie", "b=2");
        assert_eq!(
            out.headers
                .iter()
                .filter(|(name, _)| name == "set-cookie")
                .count(),
            2
        );
    }

    #[test]
    fn a_header_lookup_ignores_case() {
        let request = Request {
            verb: Verb::Get,
            path: "/".into(),
            query: String::new(),
            body: Bytes::new(),
            peer: None,
            headers: vec![("content-type".into(), "text/plain".into())],
            stream: None,
        };
        assert_eq!(request.header("Content-Type"), Some("text/plain"));
        assert_eq!(request.header("CONTENT-TYPE"), Some("text/plain"));
        assert_eq!(request.header("missing"), None);
    }

    #[tokio::test]
    async fn a_head_response_keeps_the_length_and_drops_the_body() {
        let out = render(
            Response::text(200, "0123456789"),
            true,
            &StreamGate::new(),
            None,
        );
        assert_eq!(
            out.headers()
                .get("content-length")
                .and_then(|v| v.to_str().ok()),
            Some("10"),
            "a HEAD advertising zero is worse than one advertising nothing"
        );
        let body = out.into_body().collect().await.expect("collect").to_bytes();
        assert!(body.is_empty(), "a HEAD sent {} bytes", body.len());
    }

    #[tokio::test]
    async fn a_get_response_keeps_its_body() {
        let out = render(
            Response::text(200, "0123456789"),
            false,
            &StreamGate::new(),
            None,
        );
        let body = out.into_body().collect().await.expect("collect").to_bytes();
        assert_eq!(&body[..], b"0123456789");
    }

    #[tokio::test]
    async fn an_upgrade_with_nothing_to_switch_is_a_500_and_not_a_101() {
        let gate = StreamGate::new();
        // No connection to switch: an HTTP/2 stream, or a test.
        let out = render(Response::upgrade("echo", |_| async {}), false, &gate, None);
        assert_eq!(out.status(), 500);
        // An upgrade under another status is a page bug, and the same 500.
        let mut wrong = Response::upgrade("echo", |_| async {});
        wrong.status = 200;
        assert_eq!(render(wrong, false, &gate, None).status(), 500);
        assert_eq!(gate.open_streams(), 0, "no socket, so no ticket");
    }

    #[tokio::test]
    async fn port_zero_resolves_to_a_real_port() {
        let server = Server::bind("127.0.0.1:0").await.expect("bind");
        let addr = server.local_addr().expect("local addr");
        assert_ne!(addr.port(), 0, "the bound port should be concrete");
    }

    #[test]
    fn an_aborted_connection_is_transient_and_a_broken_listener_is_not() {
        use std::io::{Error, ErrorKind};
        assert!(transient(&Error::new(ErrorKind::ConnectionAborted, "")));
        assert!(transient(&Error::new(ErrorKind::Interrupted, "")));
        assert!(!transient(&Error::new(ErrorKind::AddrNotAvailable, "")));
    }
}
