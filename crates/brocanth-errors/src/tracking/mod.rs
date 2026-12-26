//! Error tracking: every 5xx and every panic, sent to Sentry or GlitchTip.
//!
//! [`Tracker`] is a [`Reporter`]. It hears a failure on the request's
//! thread, copies the few fields it sends into an event, and puts the event
//! on a bounded queue. A task posts each event as a Sentry envelope, off the
//! request path. A full queue drops the event and counts it.
//!
//! [`ErrorTracking`] is the plugin: it reads `[error_tracking]`, adds the
//! tracker to the `errors` plugin's [`Reporters`] in `after_config`, starts
//! the task in `start`, and sends what is queued in `shutdown`, inside the
//! grace period. With no DSN it does nothing.
//!
//! What an event holds: the status, where the failure came from, the
//! message and its causes, the method, the route pattern, the request id,
//! the release and the environment. What it never holds: the path (it holds
//! ids), the query, any header (a cookie, an `authorization`), the body and
//! the client address.

mod dsn;
mod envelope;
#[cfg(feature = "testing")]
mod fake;

use std::collections::HashMap;
use std::marker::PhantomData;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use brocanth::plugin_api::{Lifecycle, Plugin, PluginError};
use brocanth::plugin_context::NoContext;
use brocanth::plugin_shutdown::ShutdownCx;
use tokio::sync::{mpsc, oneshot};

pub use dsn::Dsn;
#[cfg(feature = "testing")]
pub use fake::{FakeSentry, Received};

use crate::{Report, Reporter, Reporters};
use envelope::Event;

/// The `[error_tracking]` section.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "config",
    derive(serde::Serialize, serde::Deserialize),
    serde(default, deny_unknown_fields)
)]
pub struct TrackingConfig {
    /// The Sentry or GlitchTip DSN. Empty: nothing is sent, and the plugin
    /// does nothing.
    pub dsn: String,
    /// The environment the events are filed under.
    pub environment: String,
    /// The release the events are filed under. Empty: what the binary says
    /// about itself ([`Release`]).
    pub release: String,
    /// How many events wait for the sender. A full queue drops an event and
    /// counts it.
    pub queue: usize,
    /// Seconds one post may take.
    pub timeout_secs: u64,
    /// How many events of one failure a minute sends. One failure is the
    /// same status, origin, method, route and message. The rest are counted.
    pub repeats_per_minute: u32,
    /// Seconds a stop waits to send what is queued, inside the grace period.
    pub flush_secs: u64,
}

impl Default for TrackingConfig {
    fn default() -> Self {
        Self {
            dsn: String::new(),
            environment: "production".to_string(),
            release: String::new(),
            queue: 64,
            timeout_secs: 5,
            repeats_per_minute: 1,
            flush_secs: 2,
        }
    }
}

/// What the binary says its release is, when `[error_tracking] release` is
/// empty.
///
/// The library cannot read the application's name and version, so the
/// application says them. The generated `src/plugins/error_tracking/mod.rs`
/// implements it with `env!("CARGO_PKG_NAME")` and `env!("CARGO_PKG_VERSION")`.
pub trait Release: Send + Sync + 'static {
    /// `my-blog@0.1.0`, or with a commit: `my-blog@0.1.0+1a2b3c4`.
    fn release() -> String;
}

/// No release: the events carry none unless the setting names one.
pub struct NoRelease;

impl Release for NoRelease {
    fn release() -> String {
        String::new()
    }
}

/// What the tracker did, counted since it was made.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// Events put on the queue.
    pub queued: u64,
    /// Events the server took (a 2xx).
    pub sent: u64,
    /// Events dropped because the queue was full, or still queued when a
    /// stop ran out of time.
    pub dropped: u64,
    /// Events left out because the same failure was sent this minute.
    pub repeated: u64,
    /// Events left out because the server asked for a pause (a 429 and its
    /// `retry-after`).
    pub rate_limited: u64,
    /// Posts that failed: a timeout, a refused connection, another status.
    pub failed: u64,
}

#[derive(Default)]
struct Counters {
    queued: AtomicU64,
    sent: AtomicU64,
    dropped: AtomicU64,
    repeated: AtomicU64,
    rate_limited: AtomicU64,
    failed: AtomicU64,
}

fn bump(counter: &AtomicU64) {
    counter.fetch_add(1, Ordering::Relaxed);
}

enum Message {
    Event(Box<Event>),
    /// Answered when every event queued before it is posted.
    Flush(oneshot::Sender<()>),
}

/// How many distinct failures the dedupe remembers before it forgets the
/// ones older than a minute.
const REMEMBERED: usize = 1024;
/// The longest pause a server can ask for.
const MAX_PAUSE: Duration = Duration::from_secs(3600);
/// The pause after a 429 that does not say how long.
const DEFAULT_PAUSE: Duration = Duration::from_secs(60);

struct Inner {
    dsn: Dsn,
    environment: String,
    release: String,
    repeats_per_minute: u32,
    client: reqwest::Client,
    tx: mpsc::Sender<Message>,
    rx: Mutex<Option<mpsc::Receiver<Message>>>,
    worker: Mutex<Option<tokio::task::JoinHandle<()>>>,
    started: AtomicBool,
    /// Per failure: when its minute began, and how many were sent in it.
    seen: Mutex<HashMap<u64, (Instant, u32)>>,
    /// No event leaves before this: the server said 429.
    paused_until: Mutex<Option<Instant>>,
    counters: Counters,
}

/// The reporter that sends each 5xx and panic to Sentry or GlitchTip.
///
/// Cheap to clone: the clones share the queue, the task and the counts.
///
/// ```no_run
/// use std::time::Duration;
/// use brocanth_errors::tracking::{Tracker, TrackingConfig};
///
/// # async fn demo(reporters: brocanth_errors::Reporters) -> Result<(), String> {
/// let config = TrackingConfig {
///     dsn: "https://key@o1.ingest.sentry.io/42".into(),
///     ..TrackingConfig::default()
/// };
/// let tracker = Tracker::new(&config, "my-blog@0.1.0")?;
/// tracker.start();
/// reporters.add(tracker.clone());
/// // .. requests ..
/// tracker.flush(Duration::from_secs(2)).await;
/// # Ok(()) }
/// ```
#[derive(Clone)]
pub struct Tracker {
    inner: Arc<Inner>,
}

impl Tracker {
    /// A tracker for `config`, whose events carry `release` unless
    /// `config.release` names one. Nothing is sent before [`Tracker::start`].
    ///
    /// An empty or wrong DSN is an error with a `help:` line.
    pub fn new(config: &TrackingConfig, release: &str) -> Result<Self, String> {
        let dsn = Dsn::parse(&config.dsn)?;
        let timeout = Duration::from_secs(config.timeout_secs.max(1));
        let client = reqwest::Client::builder()
            .timeout(timeout)
            .connect_timeout(timeout)
            .user_agent(concat!("brocanth-errors/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| {
                format!(
                    "[error_tracking] the HTTP client: {e}\n\
                     help: this is a TLS setup failure; report it with the line above"
                )
            })?;
        let (tx, rx) = mpsc::channel(config.queue.max(1));
        let release = if config.release.is_empty() {
            release.to_string()
        } else {
            config.release.clone()
        };
        Ok(Self {
            inner: Arc::new(Inner {
                dsn,
                environment: config.environment.clone(),
                release,
                repeats_per_minute: config.repeats_per_minute,
                client,
                tx,
                rx: Mutex::new(Some(rx)),
                worker: Mutex::new(None),
                started: AtomicBool::new(false),
                seen: Mutex::new(HashMap::new()),
                paused_until: Mutex::new(None),
                counters: Counters::default(),
            }),
        })
    }

    /// Starts the task that posts the events, on the current Tokio runtime.
    /// Returns `false`, and starts nothing, outside a runtime or when it
    /// already runs.
    pub fn start(&self) -> bool {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return false;
        };
        let Some(rx) = self.inner.rx.lock().ok().and_then(|mut rx| rx.take()) else {
            return false;
        };
        let inner = Arc::clone(&self.inner);
        let task = runtime.spawn(run(inner, rx));
        if let Ok(mut worker) = self.inner.worker.lock() {
            *worker = Some(task);
        }
        self.inner.started.store(true, Ordering::Release);
        true
    }

    /// Waits until every event queued so far is posted, for at most
    /// `within`. `true` when they all were (sent, refused or failed).
    pub async fn flush(&self, within: Duration) -> bool {
        if !self.inner.started.load(Ordering::Acquire) {
            return self.pending() == 0;
        }
        let deadline = tokio::time::Instant::now() + within;
        let (done, answered) = oneshot::channel();
        let queued = tokio::time::timeout_at(deadline, self.inner.tx.send(Message::Flush(done)));
        if !matches!(queued.await, Ok(Ok(()))) {
            return false;
        }
        matches!(
            tokio::time::timeout_at(deadline, answered).await,
            Ok(Ok(()))
        )
    }

    /// Stops the task, and counts what is still queued as dropped.
    pub fn stop(&self) {
        let pending = self.pending() as u64;
        self.inner
            .counters
            .dropped
            .fetch_add(pending, Ordering::Relaxed);
        if let Some(task) = self.inner.worker.lock().ok().and_then(|mut w| w.take()) {
            task.abort();
        }
    }

    /// How many messages wait on the queue.
    pub fn pending(&self) -> usize {
        self.inner.tx.max_capacity() - self.inner.tx.capacity()
    }

    /// What the tracker did so far.
    pub fn stats(&self) -> Stats {
        let c = &self.inner.counters;
        let read = |counter: &AtomicU64| counter.load(Ordering::Relaxed);
        Stats {
            queued: read(&c.queued),
            sent: read(&c.sent),
            dropped: read(&c.dropped),
            repeated: read(&c.repeated),
            rate_limited: read(&c.rate_limited),
            failed: read(&c.failed),
        }
    }

    /// The release the events carry.
    pub fn release(&self) -> &str {
        &self.inner.release
    }
}

impl std::fmt::Debug for Tracker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tracker")
            .field("dsn", &self.inner.dsn)
            .field("stats", &self.stats())
            .finish()
    }
}

impl Reporter for Tracker {
    /// On the request's thread: a lock, a hash, a copy and a `try_send`. It
    /// never waits.
    fn report(&self, report: &Report<'_>) {
        // A 4xx is the client's mistake, not a failure to track. The
        // `errors` plugin reports only a 5xx; this holds for any caller.
        if report.status < 500 {
            return;
        }
        let inner = &self.inner;
        if inner.paused() {
            bump(&inner.counters.rate_limited);
            return;
        }
        if !inner.first_this_minute(Event::fingerprint(report)) {
            bump(&inner.counters.repeated);
            return;
        }
        let event = Box::new(Event::from_report(report));
        match inner.tx.try_send(Message::Event(event)) {
            Ok(()) => bump(&inner.counters.queued),
            Err(_) => bump(&inner.counters.dropped),
        }
    }
}

impl Inner {
    fn paused(&self) -> bool {
        let Ok(mut until) = self.paused_until.lock() else {
            return false;
        };
        match *until {
            Some(at) if Instant::now() < at => true,
            Some(_) => {
                *until = None;
                false
            }
            None => false,
        }
    }

    fn pause(&self, pause: Duration) {
        if let Ok(mut until) = self.paused_until.lock() {
            *until = Some(Instant::now() + pause.min(MAX_PAUSE));
        }
    }

    /// Whether this failure may be sent: fewer than `repeats_per_minute`
    /// of it were sent in its current minute.
    fn first_this_minute(&self, fingerprint: u64) -> bool {
        let Ok(mut seen) = self.seen.lock() else {
            return true;
        };
        let now = Instant::now();
        let minute = Duration::from_secs(60);
        if seen.len() >= REMEMBERED {
            seen.retain(|_, (began, _)| now.duration_since(*began) < minute);
            if seen.len() >= REMEMBERED {
                seen.clear();
            }
        }
        let entry = seen.entry(fingerprint).or_insert((now, 0));
        if now.duration_since(entry.0) >= minute {
            *entry = (now, 0);
        }
        if entry.1 >= self.repeats_per_minute {
            return false;
        }
        entry.1 += 1;
        true
    }

    /// Posts one event. Never retried: a lost event is counted.
    async fn post(&self, event: &Event) {
        if self.paused() {
            bump(&self.counters.rate_limited);
            return;
        }
        let id = envelope::event_id();
        let json = event.json(&id, &self.environment, &self.release);
        let body = envelope::envelope(&json, &id);
        let sent = self
            .client
            .post(self.dsn.envelope_url())
            .header("content-type", "application/x-sentry-envelope")
            .header("x-sentry-auth", self.dsn.auth())
            .body(body)
            .send()
            .await;
        match sent {
            Ok(response) if response.status().is_success() => bump(&self.counters.sent),
            Ok(response) if response.status() == reqwest::StatusCode::TOO_MANY_REQUESTS => {
                self.pause(pause_of(response.headers()));
                bump(&self.counters.rate_limited);
            }
            Ok(_) | Err(_) => bump(&self.counters.failed),
        }
    }
}

/// How long a 429 asks to wait: `retry-after` in seconds, else the longest
/// pause in `x-sentry-rate-limits`, else a minute.
fn pause_of(headers: &reqwest::header::HeaderMap) -> Duration {
    let text = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    if let Some(secs) = text("retry-after").and_then(|v| v.trim().parse::<u64>().ok()) {
        return Duration::from_secs(secs);
    }
    // `60:error:org, 2700:transaction:project`: seconds first in each.
    let longest = text("x-sentry-rate-limits").and_then(|limits| {
        limits
            .split(',')
            .filter_map(|limit| limit.trim().split(':').next()?.parse::<u64>().ok())
            .max()
    });
    longest.map_or(DEFAULT_PAUSE, Duration::from_secs)
}

/// The task: one post at a time, in the order they were heard.
async fn run(inner: Arc<Inner>, mut rx: mpsc::Receiver<Message>) {
    while let Some(message) = rx.recv().await {
        match message {
            Message::Event(event) => inner.post(&event).await,
            Message::Flush(done) => {
                let _ = done.send(());
            }
        }
    }
}

/// The plugin: a [`Tracker`] on the `errors` reporters, while a DSN is set.
///
/// `R` names the release when the setting does not. The generated project
/// gives its own name and version; [`NoRelease`] gives none.
pub struct ErrorTracking<R: Release = NoRelease> {
    config: TrackingConfig,
    tracker: Option<Tracker>,
    release: PhantomData<fn() -> R>,
}

impl<R: Release> ErrorTracking<R> {
    /// The tracker, once `configure` made one: `None` without a DSN.
    pub fn tracker(&self) -> Option<&Tracker> {
        self.tracker.as_ref()
    }
}

impl<R: Release> Plugin for ErrorTracking<R> {
    type Config = TrackingConfig;
    type Provides = NoContext;
    /// Also the configuration section and the flag prefix:
    /// `--error_tracking.dsn=https://..`.
    const NAME: &'static str = "error_tracking";

    fn new(config: TrackingConfig) -> Self {
        Self {
            config,
            tracker: None,
            release: PhantomData,
        }
    }

    fn configure(&mut self, _lc: &mut Lifecycle<'_>) -> Result<(), PluginError> {
        if self.config.dsn.trim().is_empty() {
            return Ok(());
        }
        let tracker = Tracker::new(&self.config, &R::release()).map_err(PluginError::new)?;
        self.tracker = Some(tracker);
        Ok(())
    }

    fn register(&mut self, lc: &mut Lifecycle<'_>) -> Result<(), PluginError> {
        if let Some(tracker) = &self.tracker {
            lc.services_mut().insert(tracker.clone());
        }
        Ok(())
    }

    fn after_config(&mut self, lc: &mut Lifecycle<'_>) -> Result<(), PluginError> {
        let Some(tracker) = &self.tracker else {
            return Ok(());
        };
        let reporters = lc.services().get::<Reporters>().ok_or_else(|| {
            PluginError::new(
                "[error_tracking] no reporters to listen to\n\
                 help: register `brocanth_errors::Errors` too: `brocanth add errors`",
            )
        })?;
        reporters.add(tracker.clone());
        Ok(())
    }

    fn start(&mut self, _lc: &mut Lifecycle<'_>) -> Result<(), PluginError> {
        if let Some(tracker) = &self.tracker {
            tracker.start();
        }
        Ok(())
    }

    fn shutdown(&mut self, sd: &mut ShutdownCx<'_>) -> Result<(), PluginError> {
        let Some(tracker) = self.tracker.clone() else {
            return Ok(());
        };
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            tracker.stop();
            return Ok(());
        };
        let mut within = Duration::from_secs(self.config.flush_secs);
        if let Some(left) = sd.remaining() {
            within = within.min(left);
        }
        let last = async move {
            tracker.flush(within).await;
            tracker.stop();
        };
        // The same two shapes as the `analytics` plugin's last flush: on a
        // current-thread runtime this thread drives the I/O, so the flush
        // is a task that sends what it can while the runtime still runs. On
        // a multi-thread one, a scoped thread waits for it.
        if runtime.runtime_flavor() == tokio::runtime::RuntimeFlavor::CurrentThread {
            runtime.spawn(last);
            return Ok(());
        }
        std::thread::scope(|scope| {
            scope.spawn(|| runtime.block_on(last)).join().map_err(|_| {
                PluginError::new(
                    "[error_tracking] the last flush panicked\n\
                     help: read the panic message above; it names the cause",
                )
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Origin;

    fn config(dsn: &str) -> TrackingConfig {
        TrackingConfig {
            dsn: dsn.to_string(),
            ..TrackingConfig::default()
        }
    }

    #[test]
    fn the_same_failure_is_sent_once_a_minute_and_another_is_not_held_back() {
        let tracker = Tracker::new(&config("http://k@127.0.0.1:9/1"), "").expect("a tracker");
        let report = Report::new(500, "boom", Origin::Page).route("/a");
        for _ in 0..5 {
            tracker.report(&report);
        }
        tracker.report(&Report::new(500, "boom", Origin::Page).route("/b"));
        let stats = tracker.stats();
        assert_eq!((stats.queued, stats.repeated), (2, 4), "{stats:?}");
    }

    #[test]
    fn a_full_queue_drops_and_counts() {
        let tracker = Tracker::new(
            &TrackingConfig {
                queue: 2,
                repeats_per_minute: 100,
                ..config("http://k@127.0.0.1:9/1")
            },
            "",
        )
        .expect("a tracker");
        for n in 0..5 {
            let message = format!("boom {n}");
            tracker.report(&Report::new(500, &message, Origin::Page));
        }
        let stats = tracker.stats();
        assert_eq!((stats.queued, stats.dropped), (2, 3), "{stats:?}");
        assert_eq!(tracker.pending(), 2);
        // A stop counts what never left.
        tracker.stop();
        assert_eq!(tracker.stats().dropped, 5);
    }

    #[test]
    fn a_pause_holds_every_event_back_until_it_ends() {
        let tracker = Tracker::new(&config("http://k@127.0.0.1:9/1"), "").expect("a tracker");
        tracker.inner.pause(Duration::from_secs(30));
        tracker.report(&Report::new(500, "boom", Origin::Page));
        assert_eq!(tracker.stats().rate_limited, 1);
        assert_eq!(tracker.pending(), 0);
        *tracker.inner.paused_until.lock().expect("lock") = Some(Instant::now());
        tracker.report(&Report::new(500, "boom", Origin::Page));
        assert_eq!(tracker.stats().queued, 1);
    }

    #[test]
    fn a_429_says_how_long_to_wait() {
        use reqwest::header::{HeaderMap, HeaderValue};
        let mut headers = HeaderMap::new();
        assert_eq!(pause_of(&headers), DEFAULT_PAUSE);
        headers.insert(
            "x-sentry-rate-limits",
            HeaderValue::from_static("60:error:org, 2700:transaction:project"),
        );
        assert_eq!(pause_of(&headers), Duration::from_secs(2700));
        headers.insert("retry-after", HeaderValue::from_static("7"));
        assert_eq!(pause_of(&headers), Duration::from_secs(7));
    }

    #[test]
    fn the_setting_names_the_release_before_the_binary_does() {
        let tracker = Tracker::new(&config("http://k@h/1"), "app@1").expect("a tracker");
        assert_eq!(tracker.release(), "app@1");
        let named = TrackingConfig {
            release: "app@2+abc".into(),
            ..config("http://k@h/1")
        };
        assert_eq!(
            Tracker::new(&named, "app@1").expect("a tracker").release(),
            "app@2+abc"
        );
    }

    #[cfg(feature = "config")]
    #[test]
    fn the_section_reads_its_keys_and_refuses_an_unknown_one() {
        use serde::de::value::{Error, MapDeserializer};
        use serde::Deserialize;

        let read = |pairs: Vec<(&'static str, &'static str)>| {
            TrackingConfig::deserialize(MapDeserializer::<_, Error>::new(pairs.into_iter()))
        };
        let read_ok =
            read(vec![("dsn", "https://k@h/1"), ("environment", "staging")]).expect("a section");
        assert_eq!(read_ok.dsn, "https://k@h/1");
        assert_eq!(read_ok.environment, "staging");
        assert_eq!(read_ok.queue, 64, "the default");
        assert!(read(vec![("dns", "x")]).is_err(), "a typo is refused");
    }
}
