//! The standalone backoffice binary's door (docs/backoffice.md §8.9), on a
//! real socket.
//!
//! The application's half is a `WireServer` over the admin's in-memory
//! fixture, on a runtime and a thread of its own, started when the test
//! says. The door stands where the binary puts it: in front of a handler
//! that plays the admin.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use brocanth::routing::Verb;
use brocanth_admin::{AdminConfig, Fixture};
use brocanth_backoffice::standalone::{self, Door, HELLO_EVERY, LIVE_PATH, READY_PATH};
use brocanth_backoffice::wire::{cookies, Resolved, ServiceSecret, SignIn, WireClient, WireServer};
use brocanth_backoffice::StaffCard;
use brocanth_config::Loader;
use brocanth_server::{Request, Response, Server, Stopper};

const SECRET: &str = "a-service-secret-of-thirty-two-bytes-or-more";
const COOKIE: &str = "session";
const MOUNT: &str = "/admin";

/// The application's half, on its own runtime and thread.
struct Serving {
    stopper: Stopper,
}

impl Drop for Serving {
    fn drop(&mut self) {
        self.stopper.stop();
    }
}

/// How many times the application resolved a session.
type Asked = Arc<AtomicUsize>;

/// The application at `addr`: one member of staff, `editor`, and a cache of
/// no time, so each `Staff` the backoffice sends is counted.
fn application(addr: String, asked: &Asked) -> Serving {
    let asked = Arc::clone(asked);
    let server = WireServer::new(
        Arc::new(Fixture::blog()),
        ServiceSecret::parse(SECRET).expect("long enough"),
    )
    .principals(Arc::new(move |session: &str| {
        asked.fetch_add(1, Ordering::SeqCst);
        (session == "editor").then(|| {
            Resolved::of_card(StaffCard {
                account: "2".into(),
                superuser: true,
                ..StaffCard::default()
            })
        })
    }))
    .rows(
        AdminConfig::new()
            .unscoped_rows_unsafe_for_development()
            .into_row_check(),
    )
    .sign_in(SignIn {
        cookie: COOKIE.to_string(),
        ..SignIn::default()
    })
    .staff_ttl(Duration::ZERO);
    let (sent, got) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("a runtime");
        runtime.block_on(async move {
            let listening = Server::bind(&addr).await.expect("the port is free");
            sent.send(listening.stopper()).expect("the test waits");
            listening
                .run(move |request| {
                    let server = server.clone();
                    async move { server.handle(request).await }
                })
                .await
                .expect("it serves");
        });
    });
    Serving {
        stopper: got.recv().expect("the server started"),
    }
}

/// A free address on this host, for an application that starts later.
fn free_addr() -> String {
    let free = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
    free.local_addr().expect("an address").to_string()
}

/// The door of a backoffice over the application at `addr`.
fn door(addr: &str) -> Door {
    let client = WireClient::lazy(&format!("http://{addr}"), Some(SECRET));
    Door::new(client, MOUNT)
}

/// What the admin answers in this test: 200, the card's account, and the
/// session the wire calls of this request would carry.
async fn admin(_request: Request, card: StaffCard) -> Response {
    let seen = cookies().unwrap_or_default();
    Response::text(200, format!("admin for {}; cookies: {seen}", card.account))
}

async fn get(door: &Door, path: &str, cookie: Option<&str>) -> Response {
    let mut request = Request::new(Verb::Get, path);
    if let Some(cookie) = cookie {
        request = request.with_header("cookie", cookie);
    }
    door.answer(request, admin).await
}

fn body(response: &Response) -> String {
    String::from_utf8_lossy(response.body.bytes().expect("a whole body")).into_owned()
}

/// `/up` answers at once, with no application. `/readyz` and the mount
/// answer 503 while the application is down, and 200 within one `Hello`
/// period after it starts. Stopped again, the door is not ready again.
#[tokio::test(flavor = "multi_thread")]
async fn the_door_is_ready_only_while_the_application_answers() {
    let addr = free_addr();
    let door = door(&addr);
    let watching = door.watch(HELLO_EVERY, |_| {});

    assert_eq!(get(&door, LIVE_PATH, None).await.status, 200);
    assert_eq!(get(&door, READY_PATH, None).await.status, 503);
    let mount = get(&door, MOUNT, Some("session=editor")).await;
    assert_eq!(mount.status, 503);
    assert!(body(&mount).contains("help:"), "{}", body(&mount));
    assert_eq!(get(&door, "/", None).await.status, 404);

    let asked = Asked::default();
    let serving = application(addr.clone(), &asked);
    let started = Instant::now();
    while get(&door, READY_PATH, None).await.status != 200 {
        assert!(
            started.elapsed() < HELLO_EVERY + Duration::from_secs(2),
            "not ready within one Hello period"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(get(&door, MOUNT, Some("session=editor")).await.status, 200);

    drop(serving);
    let stopped = Instant::now();
    while get(&door, READY_PATH, None).await.status != 503 {
        assert!(
            stopped.elapsed() < HELLO_EVERY + Duration::from_secs(5),
            "still ready after the application stopped"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(get(&door, LIVE_PATH, None).await.status, 200);
    watching.abort();
}

/// With no member of staff behind the cookie, the door answers its own
/// 403 page with a link to the application's sign-in page and `next`. With
/// one, the admin runs with the request's cookies on its wire calls, and
/// the card is asked once per `staff_ttl_secs`.
#[tokio::test(flavor = "multi_thread")]
async fn nobody_gets_the_sign_in_link_and_staff_get_the_admin() {
    let addr = free_addr();
    let asked = Asked::default();
    let _serving = application(addr.clone(), &asked);
    let door = door(&addr);
    door.hello().await.expect("the application answers");

    let nobody = get(&door, "/admin/post", None).await;
    assert_eq!(nobody.status, 403);
    let page = body(&nobody);
    assert!(
        page.contains("href=\"/account/signin?next=/admin/post\""),
        "{page}"
    );
    assert_eq!(asked.load(Ordering::SeqCst), 0, "no cookie asks nobody");

    let stranger = get(&door, MOUNT, Some("session=stranger")).await;
    assert_eq!(stranger.status, 403);

    let before = asked.load(Ordering::SeqCst);
    let first = get(&door, MOUNT, Some("theme=dark; session=editor")).await;
    assert_eq!(first.status, 200);
    assert!(
        body(&first).contains("admin for 2; cookies: theme=dark; session=editor"),
        "{}",
        body(&first)
    );
    let second = get(&door, "/admin/post", Some("session=editor")).await;
    assert_eq!(second.status, 200);
    assert_eq!(
        asked.load(Ordering::SeqCst),
        before + 1,
        "one ask per staff_ttl_secs"
    );
}

/// With `[backoffice] app_url`, the 403 page links to the application's
/// sign-in page at that origin: in development the application listens on
/// another port. `next` stays a path, which the application accepts only
/// on its own host (S11): the application's return path, with the page
/// asked for as `to`, so the browser comes back here after the sign-in. A
/// URL that is not an origin stops the start.
#[tokio::test(flavor = "multi_thread")]
async fn the_sign_in_link_reaches_the_application_at_its_url() {
    let addr = free_addr();
    let asked = Asked::default();
    let _serving = application(addr.clone(), &asked);
    let elsewhere = door(&addr)
        .app_url("http://127.0.0.1:3000/")
        .expect("an origin");
    elsewhere.hello().await.expect("the application answers");

    let page = body(&get(&elsewhere, "/admin/post", None).await);
    assert!(
        page.contains(
            "href=\"http://127.0.0.1:3000/account/signin?next=/admin/_return%3Fto%3D/admin/post\""
        ),
        "{page}"
    );

    for wrong in [
        "127.0.0.1:3000",
        "ftp://127.0.0.1",
        "http://",
        "http://127.0.0.1:3000/account",
        "http://127.0.0.1:3000?next=x",
        "http://127.0.0.1:3000#x",
        "http://me@127.0.0.1:3000",
    ] {
        let refused = door(&addr)
            .app_url(wrong)
            .expect_err(&format!("{wrong} is not an origin"));
        assert!(refused.contains("help:"), "{refused}");
    }
    let same_host = door(&addr).app_url("").expect("empty is the same host");
    same_host.hello().await.expect("the application answers");
    let page = body(&get(&same_host, "/admin", None).await);
    assert!(
        page.contains("href=\"/account/signin?next=/admin\""),
        "{page}"
    );
}

/// "Log out" (answer 6 of §8.9.10): a POST to the door's log-out path
/// drops the card it keeps for the session, and sends the browser on to the
/// application's `logout_path` with a 307, so the browser posts the same
/// form, CSRF token and all, there. The next request asks the application
/// again.
#[tokio::test(flavor = "multi_thread")]
async fn log_out_drops_the_card_and_posts_on_to_the_application() {
    let addr = free_addr();
    let asked = Asked::default();
    let _serving = application(addr.clone(), &asked);
    let door = door(&addr);
    door.hello().await.expect("the application answers");
    let path = standalone::log_out_path(MOUNT);
    assert_eq!(path, "/admin/_logout");

    assert_eq!(get(&door, MOUNT, Some("session=editor")).await.status, 200);
    let before = asked.load(Ordering::SeqCst);
    assert_eq!(get(&door, MOUNT, Some("session=editor")).await.status, 200);
    assert_eq!(asked.load(Ordering::SeqCst), before, "the card is kept");

    let post = Request::new(Verb::Post, &path)
        .with_header("cookie", "session=editor")
        .with_header("content-type", "application/x-www-form-urlencoded");
    let out = door.answer(post, admin).await;
    assert_eq!(out.status, 307);
    assert_eq!(out.header("location"), Some("/account/signout"));
    assert_eq!(out.header("cache-control"), Some("no-store"));

    assert_eq!(get(&door, MOUNT, Some("session=editor")).await.status, 200);
    assert_eq!(
        asked.load(Ordering::SeqCst),
        before + 1,
        "the card was dropped"
    );

    // At `app_url`, on the application's origin.
    let elsewhere = door
        .clone()
        .app_url("http://127.0.0.1:3000")
        .expect("an origin");
    let post = Request::new(Verb::Post, &path).with_header("cookie", "session=editor");
    let out = elsewhere.answer(post, admin).await;
    assert_eq!(
        out.header("location"),
        Some("http://127.0.0.1:3000/account/signout")
    );
}

/// A loader with no file and no variable of the process.
fn loader() -> Loader {
    Loader::new("my-app")
        .root("/nonexistent")
        .cwd("/nonexistent")
        .env_lookup(|_| None)
        .env_vars(Vec::new)
}

/// The settings of a project with `db` and `backoffice`, as the generated
/// `plugins::SETTINGS` declares them: the path, and whether it is a secret.
const SETTINGS: &[(&str, bool)] = &[
    ("db.url", true),
    ("db.max_connections", false),
    ("backoffice.data_url", false),
    ("backoffice.service_secret", true),
];

/// A flag or a variable of `[db]` stops the start, and so does a `[db]`
/// secret from any layer; a plain `[db]` value from the code passes, and so
/// does the binary's own secret (docs/backoffice.md §8.9.4, 3a).
#[test]
fn a_setting_of_another_section_stops_the_start() {
    let flagged = loader()
        .flag(
            "db.url",
            "db.url_file=/run/secrets/db",
            "postgres://x",
            true,
        )
        .load()
        .expect("it loads");
    let error =
        standalone::refuse_foreign(&flagged, SETTINGS.iter().copied()).expect_err("a [db] flag");
    assert!(error.contains("--db.url_file"), "{error}");
    assert!(error.contains("help:"), "{error}");

    let variable = loader()
        .env_vars(|| vec![("MY_APP_DB__MAX_CONNECTIONS".into(), "3".into())])
        .load()
        .expect("it loads");
    let error = standalone::refuse_foreign(&variable, SETTINGS.iter().copied())
        .expect_err("a [db] variable");
    assert!(error.contains("$MY_APP_DB__MAX_CONNECTIONS"), "{error}");
    assert!(error.contains("help:"), "{error}");

    let secret = loader()
        .code("db.url", "src/modules/db.rs", "postgres://x", true)
        .load()
        .expect("it loads");
    let error =
        standalone::refuse_foreign(&secret, SETTINGS.iter().copied()).expect_err("a [db] secret");
    assert!(error.contains("secret `db.url`"), "{error}");

    let fine = loader()
        .code("db.max_connections", "src/modules/db.rs", "3", false)
        .flag(
            "backoffice.service_secret",
            "backoffice.service_secret_file=/run/secrets/backoffice",
            SECRET,
            true,
        )
        .flag(
            "backoffice.data_url",
            "backoffice.data_url",
            "http://127.0.0.1:3002",
            true,
        )
        .load()
        .expect("it loads");
    standalone::refuse_foreign(&fine, SETTINGS.iter().copied()).expect("its own settings pass");
}
