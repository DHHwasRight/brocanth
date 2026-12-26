//! `ErrorTracking` against a fake Sentry endpoint on the loopback: what an
//! envelope holds, what it never holds, the queue, the 429 and the stop.

use std::time::Duration;

use brocanth::plugin_api::Plugin as _;
use brocanth::plugin_app::{App, AppBuilder};
use brocanth::plugin_context::{After, Base};
use brocanth::plugin_hooks::{Both, HandlerError, HookSource, NoHooks, RequestState};
use brocanth::plugin_shutdown::ShutdownReason;
use brocanth_errors::tracking::{FakeSentry, Tracker};
use brocanth_errors::{
    ErrorTracking, Errors, ErrorsConfig, Origin, Report, Reporter, Reporters, TrackingConfig,
};

type Installed = After<ErrorTracking, After<Errors, Base>>;
type Hooks = Both<<Errors as HookSource>::Families, NoHooks>;

const WAIT: Duration = Duration::from_secs(10);

fn app(dsn: &str) -> App<Installed, Hooks> {
    AppBuilder::new()
        .plugin_hooking(Errors::new(ErrorsConfig::default()))
        .plugin(<ErrorTracking>::new(TrackingConfig {
            dsn: dsn.to_string(),
            environment: "test".to_string(),
            release: "my-blog@0.1.0".to_string(),
            ..TrackingConfig::default()
        }))
        .build()
        .expect("an application")
}

#[derive(Debug)]
struct Refused;

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("connection refused")
    }
}

impl std::error::Error for Refused {}

#[derive(Debug)]
struct PoolDown(Refused);

impl std::fmt::Display for PoolDown {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the pool is down")
    }
}

impl std::error::Error for PoolDown {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}

/// A request with every secret a browser or a client can send.
fn secret_request() -> http::Request<Vec<u8>> {
    http::Request::builder()
        .method("POST")
        .uri("/orders/7?token=query-secret")
        .header("cookie", "session=cookie-secret")
        .header("authorization", "Bearer auth-secret")
        .header("x-request-id", "req-42")
        .body(b"card=body-secret".to_vec())
        .expect("a request")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_5xx_reaches_the_endpoint_as_an_envelope_with_no_secret() {
    let sentry = FakeSentry::start();
    let mut app = app(&sentry.dsn());
    app.start().expect("started");

    let mut request = secret_request();
    let mut state = RequestState::new();
    let response = app.run(&mut request, &mut state, |_, _| {
        Err(HandlerError::new(PoolDown(Refused)))
    });
    assert_eq!(response.status(), 500);

    let tracker = app
        .plugin::<ErrorTracking>()
        .and_then(ErrorTracking::tracker)
        .expect("a DSN makes a tracker")
        .clone();
    assert!(tracker.flush(WAIT).await, "the queue drained");
    let received = sentry.wait_for(1, WAIT);
    assert_eq!(received.len(), 1);
    let post = &received[0];
    assert_eq!(post.path, "/api/1/envelope/");
    assert_eq!(
        post.header("content-type"),
        Some("application/x-sentry-envelope")
    );
    let auth = post.header("x-sentry-auth").expect("the auth header");
    assert!(auth.contains("sentry_key=public"), "{auth}");

    let event = post.event();
    assert_eq!(event["level"], "error");
    assert_eq!(event["environment"], "test");
    assert_eq!(event["release"], "my-blog@0.1.0");
    assert_eq!(event["request"]["method"], "POST");
    assert_eq!(event["tags"]["request_id"], "req-42");
    assert_eq!(event["tags"]["origin"], "hook");
    assert_eq!(event["tags"]["status"], "500");
    let values = event["exception"]["values"].as_array().expect("values");
    let chain: Vec<&str> = values.iter().filter_map(|v| v["value"].as_str()).collect();
    assert_eq!(chain, ["connection refused", "the pool is down"]);

    let text = post.text();
    for secret in [
        "query-secret",
        "cookie-secret",
        "auth-secret",
        "body-secret",
        "/orders/7",
    ] {
        assert!(!text.contains(secret), "`{secret}` was sent:\n{text}");
    }
    assert_eq!(tracker.stats().sent, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_route_reaches_the_endpoint_and_a_4xx_does_not() {
    let sentry = FakeSentry::start();
    let mut app = app(&sentry.dsn());
    app.start().expect("started");
    let reporters = app.context().get::<Reporters, _>().clone();

    reporters.report(&Report::new(404, "no user 7", Origin::Page).path("/users/7"));
    reporters.report(
        &Report::new(500, "the page broke", Origin::Panic)
            .method("GET")
            .path("/users/7")
            .route("/users/{id}"),
    );
    let tracker = app
        .plugin::<ErrorTracking>()
        .and_then(ErrorTracking::tracker)
        .expect("a tracker")
        .clone();
    assert!(tracker.flush(WAIT).await);
    let received = sentry.wait_for(1, WAIT);
    assert_eq!(received.len(), 1, "the 404 is not sent");
    let event = received[0].event();
    assert_eq!(event["level"], "fatal");
    assert_eq!(event["transaction"], "GET /users/{id}");
    assert_eq!(event["tags"]["route"], "/users/{id}");
    assert!(!received[0].text().contains("/users/7"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_429_pauses_the_tracker_for_its_retry_after() {
    let sentry = FakeSentry::start();
    sentry.answer(429, &[("retry-after", "30")]);
    let tracker = Tracker::new(
        &TrackingConfig {
            dsn: sentry.dsn(),
            ..TrackingConfig::default()
        },
        "",
    )
    .expect("a tracker");
    assert!(tracker.start());
    tracker.report(&Report::new(500, "first", Origin::Page));
    assert!(tracker.flush(WAIT).await);
    assert_eq!(sentry.wait_for(1, WAIT).len(), 1);
    // Paused: the next one never leaves.
    tracker.report(&Report::new(500, "second", Origin::Page));
    assert!(tracker.flush(WAIT).await);
    let stats = tracker.stats();
    assert_eq!((stats.sent, stats.rate_limited), (0, 2), "{stats:?}");
    assert_eq!(sentry.received().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_sends_what_is_queued_within_the_grace_period() {
    let sentry = FakeSentry::start();
    let mut app = app(&sentry.dsn());
    app.start().expect("started");
    let reporters = app.context().get::<Reporters, _>().clone();
    for n in 0..3 {
        let message = format!("failure {n}");
        reporters.report(&Report::new(500, &message, Origin::Page));
    }
    let tracker = app
        .plugin::<ErrorTracking>()
        .and_then(ErrorTracking::tracker)
        .expect("a tracker")
        .clone();
    let report = app.shutdown(ShutdownReason::Signal, Some(Duration::from_secs(10)));
    assert!(report.is_clean(), "{report}");
    assert_eq!(sentry.received().len(), 3, "the stop waited for the posts");
    let stats = tracker.stats();
    assert_eq!((stats.sent, stats.dropped), (3, 0), "{stats:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_with_no_time_left_drops_and_counts() {
    // Nothing listens on this port: every post would fail, slowly.
    let tracker_app = app("http://public@127.0.0.1:9/1");
    let mut app = tracker_app;
    // Not started: the events stay on the queue.
    let reporters = app.context().get::<Reporters, _>().clone();
    reporters.report(&Report::new(500, "a", Origin::Page));
    reporters.report(&Report::new(500, "b", Origin::Page));
    let tracker = app
        .plugin::<ErrorTracking>()
        .and_then(ErrorTracking::tracker)
        .expect("a tracker")
        .clone();
    let report = app.shutdown(ShutdownReason::Signal, Some(Duration::ZERO));
    assert!(report.is_clean(), "{report}");
    assert_eq!(tracker.stats().dropped, 2);
}

#[test]
fn no_dsn_is_no_tracker_and_no_reporter() {
    let app = app("");
    assert!(app
        .plugin::<ErrorTracking>()
        .and_then(ErrorTracking::tracker)
        .is_none());
    assert!(app.context().get::<Reporters, _>().is_empty());
}

#[test]
fn a_wrong_dsn_stops_the_build_with_a_help_line() {
    let built = AppBuilder::new()
        .plugin_hooking(Errors::new(ErrorsConfig::default()))
        .plugin(<ErrorTracking>::new(TrackingConfig {
            dsn: "https://sentry.example/1".to_string(),
            ..TrackingConfig::default()
        }))
        .build();
    let Err(error) = built else { panic!("refused") };
    let error = error.to_string();
    assert!(error.contains("[error_tracking] dsn"), "{error}");
    assert!(error.contains("help: "), "{error}");
}

#[test]
fn without_the_errors_plugin_the_build_says_what_to_add() {
    let built = AppBuilder::new()
        .plugin(<ErrorTracking>::new(TrackingConfig {
            dsn: "https://k@sentry.example/1".to_string(),
            ..TrackingConfig::default()
        }))
        .build();
    let Err(error) = built else { panic!("refused") };
    let error = error.to_string();
    assert!(error.contains("brocanth add errors"), "{error}");
}

/// The reporter never waits: a report on a full queue returns at once.
#[test]
fn a_report_on_a_full_queue_returns_at_once() {
    let tracker = Tracker::new(
        &TrackingConfig {
            dsn: "http://k@127.0.0.1:9/1".to_string(),
            queue: 1,
            repeats_per_minute: 1000,
            ..TrackingConfig::default()
        },
        "",
    )
    .expect("a tracker");
    let started = std::time::Instant::now();
    for n in 0..1000 {
        let message = n.to_string();
        tracker.report(&Report::new(500, &message, Origin::Page));
    }
    assert!(started.elapsed() < Duration::from_secs(1));
    let stats = tracker.stats();
    assert_eq!((stats.queued, stats.dropped), (1, 999), "{stats:?}");
}
