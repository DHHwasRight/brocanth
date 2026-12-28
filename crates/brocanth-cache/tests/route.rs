//! The route cache's hooks, driven through a real `App`.
//!
//! These tests are about the hooks: what is looked up, what is stored, what is
//! refused. They run against `Map`, a fake cache below, so they run on every
//! machine. That is the same choice `tests/panel.rs` makes, and the same
//! limit: nothing here proves anything about the SQL. The tag SQL, and the
//! route cache over a real Postgres, are in `tests/tags.rs`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use async_trait::async_trait;
use brocanth::plugin_api::Plugin;
use brocanth::plugin_app::{App, AppBuilder};
use brocanth::plugin_body::{Body, BodyStream, Chunk};
use brocanth::plugin_hooks::{Begin, HookFamilies, Request, RequestState, Response};
use brocanth_cache::route::{RouteCache, RouteCacheConfig, RouteRule, STATUS_HEADER, TAGS_HEADER};
use brocanth_cache::{Cache, CacheError, Key, Namespace, Result, Tag};

// ---------------------------------------------------------------------------
// The fake
// ---------------------------------------------------------------------------

type Entries = HashMap<(String, String), (Vec<u8>, Vec<String>)>;

/// A map with tags, and no expiry. Enough to watch the hooks. The flag
/// makes every read fail, as a cache that is down does.
#[derive(Default)]
struct Map(Mutex<Entries>, AtomicBool);

impl Map {
    fn len(&self) -> usize {
        self.0.lock().unwrap().len()
    }

    fn values(&self) -> Vec<Vec<u8>> {
        self.0
            .lock()
            .unwrap()
            .values()
            .map(|(value, _)| value.clone())
            .collect()
    }

    fn tags(&self) -> Vec<String> {
        let mut all: Vec<String> = self
            .0
            .lock()
            .unwrap()
            .values()
            .flat_map(|(_, tags)| tags.clone())
            .collect();
        all.sort();
        all
    }
}

fn id(key: &Key) -> (String, String) {
    (key.namespace().as_str().into(), key.as_str().into())
}

#[async_trait]
impl Cache for Map {
    fn max_value_bytes(&self) -> usize {
        4096
    }
    async fn migrate(&self) -> Result<()> {
        Ok(())
    }
    async fn get(&self, key: &Key) -> Result<Option<Vec<u8>>> {
        if self.1.load(Ordering::Relaxed) {
            return Err(CacheError::backend(std::io::Error::other("down")));
        }
        Ok(self.0.lock().unwrap().get(&id(key)).map(|(v, _)| v.clone()))
    }
    async fn set(&self, key: &Key, value: &[u8], ttl: Duration) -> Result<()> {
        self.set_tagged(key, value, ttl, &[]).await
    }
    async fn set_tagged(&self, key: &Key, value: &[u8], _: Duration, tags: &[Tag]) -> Result<()> {
        let tags = tags.iter().map(|t| t.as_str().to_owned()).collect();
        self.0
            .lock()
            .unwrap()
            .insert(id(key), (value.to_vec(), tags));
        Ok(())
    }
    async fn invalidate_tags(&self, tags: &[Tag]) -> Result<u64> {
        let mut map = self.0.lock().unwrap();
        let before = map.len();
        map.retain(|_, (_, have)| !tags.iter().any(|t| have.iter().any(|h| h == t.as_str())));
        Ok((before - map.len()) as u64)
    }
    async fn add(&self, _: &Key, _: &[u8], _: Duration) -> Result<bool> {
        unimplemented!("the route cache does not add")
    }
    async fn delete(&self, key: &Key) -> Result<bool> {
        Ok(self.0.lock().unwrap().remove(&id(key)).is_some())
    }
    async fn clear(&self, _: &Namespace) -> Result<u64> {
        unimplemented!("the route cache does not clear")
    }
    async fn lease(&self, _: &Key, _: Duration) -> Result<bool> {
        unimplemented!("the route cache takes no lease")
    }
    async fn release_lease(&self, _: &Key) -> Result<()> {
        unimplemented!("the route cache takes no lease")
    }
    async fn purge_expired(&self, _: u64) -> Result<u64> {
        Ok(0)
    }
}

// ---------------------------------------------------------------------------
// One request through the application
// ---------------------------------------------------------------------------

/// What the handler answers, and how many times it ran.
#[derive(Clone, Default)]
struct Handler {
    runs: Arc<Mutex<u32>>,
}

impl Handler {
    fn runs(&self) -> u32 {
        *self.runs.lock().unwrap()
    }
}

async fn serve<E, H: HookFamilies>(
    app: &App<E, H>,
    request: Request,
    handler: &Handler,
    respond: impl FnOnce() -> Response,
) -> Response {
    let mut request = request;
    let mut state = RequestState::new();
    let outcome = match app.begin_async(&mut request, &mut state).await {
        Begin::Dispatch => {
            *handler.runs.lock().unwrap() += 1;
            Ok(respond())
        }
        Begin::Answered(outcome) => outcome,
    };
    app.finish(&mut request, &mut state, outcome)
}

fn get(uri: &str) -> Request {
    http::Request::builder().uri(uri).body(Vec::new()).unwrap()
}

fn page(body: &str) -> Response {
    let mut response = Response::new(Body::from(body.to_owned()));
    response
        .headers_mut()
        .insert("content-type", "text/html".parse().unwrap());
    response
}

/// Waits for the spawned store to land.
async fn stored(map: &Map, entries: usize) {
    for _ in 0..200 {
        if map.len() >= entries {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("the store did not land: {} entries", map.len());
}

/// Gives a spawned store the time to land, for a test that expects none.
async fn settle() {
    tokio::time::sleep(Duration::from_millis(50)).await;
}

fn status(response: &Response) -> Option<&str> {
    response
        .headers()
        .get(STATUS_HEADER)
        .and_then(|v| v.to_str().ok())
}

fn app_with(
    map: &Arc<Map>,
    rules: impl FnOnce(RouteCacheConfig) -> RouteCacheConfig,
) -> App<impl Sized, impl HookFamilies> {
    let config = rules(RouteCacheConfig::new(map.clone()));
    AppBuilder::new()
        .plugin_hooking(RouteCache::new(config))
        .build()
        .expect("an application")
}

const MINUTE: Duration = Duration::from_secs(60);

// ---------------------------------------------------------------------------
// The tests
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_miss_runs_the_handler_and_a_hit_does_not() {
    let map = Arc::new(Map::default());
    let app = app_with(&map, |c| c.rule(RouteRule::path("/", MINUTE)));
    let handler = Handler::default();

    let first = serve(&app, get("/"), &handler, || page("hello")).await;
    assert_eq!(status(&first), Some("miss"));
    stored(&map, 1).await;

    let second = serve(&app, get("/"), &handler, || page("changed")).await;
    assert_eq!(handler.runs(), 1, "the hit ran the handler");
    assert_eq!(status(&second), Some("hit"));
    assert_eq!(second.headers()["content-type"], "text/html");
    assert_eq!(second.body().buffered(), Some(&b"hello"[..]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_path_outside_every_rule_and_a_post_are_left_alone() {
    let map = Arc::new(Map::default());
    let app = app_with(&map, |c| c.rule(RouteRule::path("/", MINUTE)));
    let handler = Handler::default();

    let other = serve(&app, get("/about"), &handler, || page("about")).await;
    assert_eq!(status(&other), None);

    let post = http::Request::builder()
        .method("POST")
        .uri("/")
        .body(Vec::new())
        .unwrap();
    serve(&app, post, &handler, || page("posted")).await;
    settle().await;
    assert_eq!(map.len(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_error_a_cookie_or_a_private_response_is_not_stored() {
    let map = Arc::new(Map::default());
    let app = app_with(&map, |c| c.rule(RouteRule::prefix("/", MINUTE)));
    let handler = Handler::default();

    serve(&app, get("/missing"), &handler, || {
        let mut r = page("no");
        *r.status_mut() = http::StatusCode::NOT_FOUND;
        r
    })
    .await;
    serve(&app, get("/login"), &handler, || {
        let mut r = page("hi");
        r.headers_mut()
            .insert("set-cookie", "sid=1".parse().unwrap());
        r
    })
    .await;
    serve(&app, get("/me"), &handler, || {
        let mut r = page("me");
        r.headers_mut()
            .insert("cache-control", "private".parse().unwrap());
        r
    })
    .await;
    settle().await;
    assert_eq!(map.len(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_response_that_varies_on_a_header_outside_the_rule_is_not_stored() {
    let map = Arc::new(Map::default());
    let app = app_with(&map, |c| c.rule(RouteRule::path("/", MINUTE)));
    let handler = Handler::default();

    for _ in 0..2 {
        let response = serve(&app, get("/"), &handler, || {
            let mut r = page("bonjour");
            r.headers_mut()
                .insert("vary", "Accept-Language".parse().unwrap());
            r
        })
        .await;
        assert_eq!(status(&response), None);
    }
    settle().await;
    assert_eq!(map.len(), 0);
    assert_eq!(handler.runs(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cache_that_is_down_lets_the_handler_serve_the_page() {
    let map = Arc::new(Map::default());
    map.1.store(true, Ordering::Relaxed);
    let app = app_with(&map, |c| c.rule(RouteRule::path("/", MINUTE)));
    let handler = Handler::default();

    let response = serve(&app, get("/"), &handler, || page("hello")).await;
    assert_eq!(response.status(), http::StatusCode::OK);
    assert_eq!(response.body().buffered(), Some(&b"hello"[..]));
    assert_eq!(
        status(&response),
        None,
        "nothing to store after a failed read"
    );
    settle().await;
    assert_eq!(map.len(), 0);
}

/// A body that ends at once.
struct Empty;

impl BodyStream for Empty {
    fn poll_chunk(&mut self, _cx: &mut Context<'_>) -> Chunk {
        Poll::Ready(None)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stream_is_never_stored() {
    let map = Arc::new(Map::default());
    let app = app_with(&map, |c| c.rule(RouteRule::path("/events", MINUTE)));
    let handler = Handler::default();

    let response = serve(&app, get("/events"), &handler, || {
        Response::new(Body::stream(Empty))
    })
    .await;
    assert!(response.body().is_streaming());
    assert_eq!(status(&response), None);
    settle().await;
    assert_eq!(map.len(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_request_with_credentials_is_not_cached_unless_the_rule_allows_it() {
    let map = Arc::new(Map::default());
    let app = app_with(&map, |c| {
        c.session_cookies(["sid"])
            .rule(RouteRule::path("/private", MINUTE))
            .rule(RouteRule::path("/shared", MINUTE).allow_authenticated())
    });
    let handler = Handler::default();

    let with_session = |uri: &str| {
        http::Request::builder()
            .uri(uri)
            .header("cookie", "sid=abc")
            .body(Vec::new())
            .unwrap()
    };

    serve(&app, with_session("/private"), &handler, || page("mine")).await;
    settle().await;
    assert_eq!(map.len(), 0, "a session's page was stored");

    // An analytics cookie is not a session, once the session is named.
    let tracked = http::Request::builder()
        .uri("/private")
        .header("cookie", "_ga=1")
        .body(Vec::new())
        .unwrap();
    serve(&app, tracked, &handler, || page("public")).await;
    stored(&map, 1).await;

    serve(&app, with_session("/shared"), &handler, || page("same")).await;
    stored(&map, 2).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_rule_tags_the_handler_tags_and_the_path_tag_are_stored() {
    let map = Arc::new(Map::default());
    let app = app_with(&map, |c| {
        c.rule(RouteRule::prefix("/posts/", MINUTE).tags([Tag::table("posts").unwrap()]))
    });
    let handler = Handler::default();

    let response = serve(&app, get("/posts/7"), &handler, || {
        let mut r = page("post 7");
        r.headers_mut()
            .insert(TAGS_HEADER, "posts:7, users:2".parse().unwrap());
        r
    })
    .await;
    assert!(
        !response.headers().contains_key(TAGS_HEADER),
        "the tags header left the server"
    );
    stored(&map, 1).await;
    assert_eq!(
        map.tags(),
        ["posts", "posts:7", "route:/posts/7", "users:2"]
    );

    // Invalidating the row drops the page, and the next request runs the
    // handler again.
    map.invalidate_tag(&Tag::row("posts", 7).unwrap())
        .await
        .unwrap();
    let again = serve(&app, get("/posts/7"), &handler, || page("post 7, edited")).await;
    assert_eq!(status(&again), Some("miss"));
    assert_eq!(handler.runs(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_vary_header_and_the_query_string_split_the_entries() {
    let map = Arc::new(Map::default());
    let app = app_with(&map, |c| {
        c.rule(RouteRule::path("/", MINUTE).vary([http::header::ACCEPT_LANGUAGE]))
    });
    let handler = Handler::default();

    let in_lang = |lang: &str, uri: &str| {
        http::Request::builder()
            .uri(uri)
            .header("accept-language", lang)
            .body(Vec::new())
            .unwrap()
    };

    serve(&app, in_lang("en", "/"), &handler, || page("hello")).await;
    stored(&map, 1).await;
    serve(&app, in_lang("fr", "/"), &handler, || page("bonjour")).await;
    stored(&map, 2).await;
    serve(&app, in_lang("fr", "/?page=2"), &handler, || page("page 2")).await;
    stored(&map, 3).await;

    let fr = serve(&app, in_lang("fr", "/"), &handler, || page("wrong")).await;
    assert_eq!(fr.body().buffered(), Some(&b"bonjour"[..]));
    assert_eq!(handler.runs(), 3);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_body_over_the_cap_is_served_and_not_stored() {
    let map = Arc::new(Map::default());
    let app = app_with(&map, |c| c.rule(RouteRule::path("/big", MINUTE)));
    let handler = Handler::default();

    let big = "x".repeat(map.max_value_bytes() + 1);
    let response = serve(&app, get("/big"), &handler, || page(&big)).await;
    assert_eq!(response.body().len(), Some(big.len()));
    settle().await;
    assert_eq!(map.len(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_cache_plugin_registers_a_readiness_check_that_reads_the_store() {
    let app = AppBuilder::new()
        .plugin(brocanth_cache::CachePlugin::new(
            brocanth_cache::CacheConfig::new(Arc::new(Map::default())),
        ))
        .build()
        .expect("builds");
    let checks = app.readiness().checks();
    assert_eq!(checks.len(), 1);
    assert_eq!(checks[0].name(), "cache");
    assert_eq!(checks[0].probe().check().await, Ok(()));
}

/// `migrating` waits for nothing in the build, so the build finishes on a
/// current-thread runtime, and the first check creates the table.
#[tokio::test]
async fn a_migrating_cache_plugin_builds_on_a_current_thread_runtime() {
    let app = AppBuilder::new()
        .plugin(brocanth_cache::CachePlugin::new(
            brocanth_cache::CacheConfig::new(Arc::new(Map::default())).migrating(),
        ))
        .build()
        .expect("builds");
    assert_eq!(app.readiness().check_all().await, Ok(()));
}

// ---------------------------------------------------------------------------
// Beside conditional GET and compression
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_cache_stores_the_identity_body_and_a_hit_is_tagged_and_compressed() {
    use brocanth_middleware::{
        Compression, CompressionConfig, ConditionalGet, ConditionalGetConfig,
    };
    use std::io::Read as _;

    let map = Arc::new(Map::default());
    // The cache is registered first, so the tie-break alone would run its
    // store last, over a compressed body. The two hooks' own order puts the
    // store first on the way out.
    let app = AppBuilder::new()
        .plugin_hooking(RouteCache::new(
            RouteCacheConfig::new(map.clone()).rule(RouteRule::path("/", MINUTE)),
        ))
        .plugin_hooking(ConditionalGet::new(ConditionalGetConfig::default()))
        .plugin_hooking(Compression::new(CompressionConfig::default()))
        .build()
        .expect("an application");
    let handler = Handler::default();
    let body = "<p>hello</p>".repeat(200);
    let gzip = |uri: &str| {
        let mut request = get(uri);
        request
            .headers_mut()
            .insert("accept-encoding", "gzip".parse().unwrap());
        request
    };

    let first = serve(&app, gzip("/"), &handler, || page(&body)).await;
    assert_eq!(status(&first), Some("miss"));
    assert_eq!(first.headers()["content-encoding"], "gzip");
    let tag = first.headers()["etag"].to_str().unwrap().to_string();
    stored(&map, 1).await;

    // A client with no encoding gets the stored body as it is: the store
    // ran before compression.
    let plain = serve(&app, get("/"), &handler, || page("changed")).await;
    assert_eq!(status(&plain), Some("hit"));
    assert!(plain.headers().get("content-encoding").is_none());
    assert_eq!(plain.body().buffered(), Some(body.as_bytes()));
    assert_eq!(plain.headers()["etag"].to_str().unwrap(), tag);

    // A hit is compressed for the client that asks.
    let hit = serve(&app, gzip("/"), &handler, || page("changed")).await;
    assert_eq!(status(&hit), Some("hit"));
    let mut decoded = String::new();
    flate2::read::GzDecoder::new(hit.body().buffered().unwrap())
        .read_to_string(&mut decoded)
        .unwrap();
    assert_eq!(decoded, body);

    // And a hit is a 304 for the client that has the page.
    let mut again = gzip("/");
    again
        .headers_mut()
        .insert("if-none-match", tag.parse().unwrap());
    let revalidated = serve(&app, again, &handler, || page("changed")).await;
    assert_eq!(revalidated.status(), 304);
    assert_eq!(revalidated.body().buffered(), Some(&b""[..]));
    assert_eq!(handler.runs(), 1, "every hit came from the cache");
}

// ---------------------------------------------------------------------------
// Behind the i18n hook, with a locale segment in the path
// ---------------------------------------------------------------------------

/// Two locales, as a project's catalogs would name them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lang {
    En,
    Fr,
}

impl brocanth_i18n::Locales for Lang {
    const ALL: &'static [Self] = &[Lang::En, Lang::Fr];
    const DEFAULT: Self = Lang::En;
    fn tag(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::Fr => "fr",
        }
    }
    fn parent(self) -> Option<Self> {
        None
    }
}

fn header_values(response: &Response, name: &str) -> Vec<String> {
    response
        .headers()
        .get_all(name)
        .iter()
        .map(|v| v.to_str().unwrap().to_ascii_lowercase())
        .collect()
}

/// The `i18n` hook takes `/fr` off `/fr/about` before the lookup runs, so
/// the page's route is `/about` for both locales. The key is the path the
/// client sent, so the French page is never served for the English URL.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_locales_of_one_page_are_two_entries() {
    use brocanth_i18n::{I18nHook, NegotiatorConfig};

    let map = Arc::new(Map::default());
    let app = AppBuilder::new()
        .plugin_hooking(I18nHook::<Lang>::new(
            NegotiatorConfig::default().with_paths(true),
        ))
        .plugin_hooking(RouteCache::new(
            RouteCacheConfig::new(map.clone()).rule(RouteRule::path("/about", MINUTE)),
        ))
        .build()
        .expect("an application");
    let handler = Handler::default();

    let en = serve(&app, get("/en/about"), &handler, || page("hello")).await;
    assert_eq!(status(&en), Some("miss"));
    stored(&map, 1).await;
    let fr = serve(&app, get("/fr/about"), &handler, || page("bonjour")).await;
    assert_eq!(
        fr.body().buffered(),
        Some(&b"bonjour"[..]),
        "one entry for two URLs"
    );
    assert_eq!(status(&fr), Some("miss"));
    stored(&map, 2).await;

    for (uri, body, lang) in [("/fr/about", "bonjour", "fr"), ("/en/about", "hello", "en")] {
        let hit = serve(&app, get(uri), &handler, || page("wrong")).await;
        assert_eq!(status(&hit), Some("hit"), "{uri}");
        assert_eq!(hit.body().buffered(), Some(body.as_bytes()), "{uri}");
        assert_eq!(hit.headers()["content-language"], lang, "{uri}");
        // The URL alone chose the locale: a shared cache needs no `Vary`.
        assert!(header_values(&hit, "vary").is_empty(), "{uri}");
    }
    assert_eq!(handler.runs(), 2);
    // The route tag is the page's: one invalidation drops every locale.
    assert_eq!(map.tags(), ["route:/about", "route:/about"]);
}

// ---------------------------------------------------------------------------
// Behind the CSRF hook (docs/i18n-urls.md O2)
// ---------------------------------------------------------------------------

/// Like [`serve`], for a handler that reads what the request hooks wrote.
async fn serve_reading<E, H: HookFamilies>(
    app: &App<E, H>,
    request: Request,
    handler: &Handler,
    respond: impl FnOnce(&RequestState) -> Response,
) -> Response {
    let mut request = request;
    let mut state = RequestState::new();
    let outcome = match app.begin_async(&mut request, &mut state).await {
        Begin::Dispatch => {
            *handler.runs.lock().unwrap() += 1;
            Ok(respond(&state))
        }
        Begin::Answered(outcome) => outcome,
    };
    app.finish(&mut request, &mut state, outcome)
}

/// The CSRF cookie the response sets, as `name=value`.
fn csrf_cookie(response: &Response) -> String {
    let set = response
        .headers()
        .get("set-cookie")
        .expect("a first visit is handed a CSRF cookie")
        .to_str()
        .unwrap();
    set.split(';').next().unwrap().to_string()
}

/// The value of the hidden field in a page.
fn csrf_field(response: &Response) -> String {
    let body = std::str::from_utf8(response.body().buffered().unwrap()).unwrap();
    let rest = body
        .split(r#"name="_csrf_token" value=""#)
        .nth(1)
        .expect("the page holds the hidden field");
    rest.split('"').next().unwrap().to_string()
}

fn post_form(cookie: &str, field: &str) -> Request {
    http::Request::builder()
        .method("POST")
        .uri("/form")
        .header("cookie", cookie)
        .header("content-type", "application/x-www-form-urlencoded")
        .body(format!("_csrf_token={field}").into_bytes())
        .unwrap()
}

fn csrf_app(map: &Arc<Map>) -> App<impl Sized, impl HookFamilies> {
    use brocanth_middleware::{Csrf, CsrfConfig};
    AppBuilder::new()
        .plugin_hooking(Csrf::new(CsrfConfig::default()))
        .plugin_hooking(RouteCache::new(
            RouteCacheConfig::new(map.clone())
                .rule(RouteRule::path("/form", MINUTE))
                .rule(RouteRule::path("/", MINUTE)),
        ))
        .build()
        .expect("an application")
}

/// A page with a form, as a generated page writes one.
fn form_page(state: &RequestState) -> Response {
    let field = state
        .get::<brocanth_middleware::CsrfToken>()
        .map(brocanth_middleware::CsrfToken::hidden_field)
        .unwrap_or_default();
    page(&format!(
        r#"<form method="post">{field}<button>Go</button></form>"#
    ))
}

/// Visitor A's page must never reach visitor B: it holds A's token, and B
/// could then forge a post that A's browser sends with A's cookie.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_with_a_csrf_form_is_never_served_to_another_visitor() {
    let map = Arc::new(Map::default());
    let app = csrf_app(&map);
    let handler = Handler::default();

    let a = serve_reading(&app, get("/form"), &handler, form_page).await;
    let a_cookie = csrf_cookie(&a);
    settle().await;
    assert_eq!(
        map.len(),
        0,
        "a page that holds a visitor's token was stored"
    );

    let b = serve_reading(&app, get("/form"), &handler, form_page).await;
    assert_eq!(handler.runs(), 2, "visitor B was served visitor A's page");
    assert_ne!(status(&b), Some("hit"));
    let b_cookie = csrf_cookie(&b);
    assert_ne!(a_cookie, b_cookie);
    let b_field = csrf_field(&b);

    // B's own form posts with B's cookie...
    let ok = serve_reading(&app, post_form(&b_cookie, &b_field), &handler, |_| {
        page("saved")
    })
    .await;
    assert_eq!(ok.status(), http::StatusCode::OK, "B's form does not post");
    // ...and the token on B's page is not A's.
    let forged = serve_reading(&app, post_form(&a_cookie, &b_field), &handler, |_| {
        page("forged")
    })
    .await;
    assert_eq!(
        forged.status(),
        http::StatusCode::FORBIDDEN,
        "B's page carries A's token"
    );

    // A shared cache in front of the application must not keep it either.
    for response in [&a, &b] {
        let cc = header_values(response, "cache-control");
        assert!(cc.iter().any(|v| v.contains("private")), "{cc:?}");
    }
}

/// A page with no form still caches with the CSRF hook on, and the stored
/// copy holds no visitor's cookie: a hit carries the new visitor's own.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_without_a_form_caches_and_a_hit_carries_no_other_visitors_cookie() {
    let map = Arc::new(Map::default());
    let app = csrf_app(&map);
    let handler = Handler::default();

    let a = serve_reading(&app, get("/"), &handler, |_| page("hello")).await;
    let a_cookie = csrf_cookie(&a);
    assert_eq!(status(&a), Some("miss"));
    stored(&map, 1).await;
    for value in map.values() {
        let text = String::from_utf8_lossy(&value).to_ascii_lowercase();
        assert!(
            !text.contains("set-cookie"),
            "the stored copy holds a cookie"
        );
        assert!(!text.contains("csrf"), "the stored copy holds a token");
    }

    let b = serve_reading(&app, get("/"), &handler, |_| page("wrong")).await;
    assert_eq!(status(&b), Some("hit"));
    assert_eq!(b.body().buffered(), Some(&b"hello"[..]));
    let b_cookie = csrf_cookie(&b);
    assert_ne!(a_cookie, b_cookie, "the hit handed B visitor A's cookie");
    assert_eq!(b.headers().get_all("set-cookie").iter().count(), 1);
    assert_eq!(handler.runs(), 1);
}

// ---------------------------------------------------------------------------
// Behind a hook that adds `Vary` after the copy (docs/cache.md C2)
// ---------------------------------------------------------------------------

fn with_headers(uri: &str, headers: &[(&str, &str)]) -> Request {
    let mut request = get(uri);
    for (name, value) in headers {
        request.headers_mut().insert(
            http::HeaderName::from_bytes(name.as_bytes()).unwrap(),
            value.parse().unwrap(),
        );
    }
    request
}

/// What a dp-swap page answers: the whole document to a browser, the
/// section alone to dp-swap when it holds the layout.
fn dp_page(state: &RequestState) -> Response {
    match state.get::<brocanth_middleware::DpRequest>() {
        Some(dp) if dp.partial > 0 => page(&format!("<section>part {}</section>", dp.partial)),
        _ => page("<html><body><section>part</section></body></html>"),
    }
}

const DP: &[(&str, &str)] = &[("dp-request", "true"), ("dp-partial", "1")];

/// `DpSwap` says `Vary: DP-Request, DP-Partial` in `Identify`, after the
/// copy. The partial and the whole page are two entries, whichever comes
/// first, and a hit answers each request with its own.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dp_swap_partial_and_the_whole_page_are_two_entries() {
    use brocanth_middleware::DpSwap;

    let map = Arc::new(Map::default());
    let app = AppBuilder::new()
        .plugin_hooking(DpSwap::new(()))
        .plugin_hooking(RouteCache::new(
            RouteCacheConfig::new(map.clone()).rule(RouteRule::prefix("/", MINUTE)),
        ))
        .build()
        .expect("an application");
    let handler = Handler::default();
    let whole = "<html><body><section>part</section></body></html>";
    let part = "<section>part 1</section>";

    // The whole page first, then the partial; on `/b` the other way round.
    let a = serve_reading(&app, get("/a"), &handler, dp_page).await;
    assert_eq!(a.body().buffered(), Some(whole.as_bytes()));
    stored(&map, 1).await;
    let a_dp = serve_reading(&app, with_headers("/a", DP), &handler, dp_page).await;
    assert_eq!(
        a_dp.body().buffered(),
        Some(part.as_bytes()),
        "dp-swap got the whole page from the cache"
    );
    stored(&map, 2).await;

    let b_dp = serve_reading(&app, with_headers("/b", DP), &handler, dp_page).await;
    assert_eq!(b_dp.body().buffered(), Some(part.as_bytes()));
    stored(&map, 3).await;
    let b = serve_reading(&app, get("/b"), &handler, dp_page).await;
    assert_eq!(
        b.body().buffered(),
        Some(whole.as_bytes()),
        "a browser got the partial from the cache"
    );
    stored(&map, 4).await;

    // Each variant is stored, and a hit answers with its own.
    for (request, body) in [
        (get("/a"), whole),
        (with_headers("/a", DP), part),
        (get("/b"), whole),
        (with_headers("/b", DP), part),
    ] {
        let hit = serve_reading(&app, request, &handler, |_| page("wrong")).await;
        assert_eq!(status(&hit), Some("hit"));
        assert_eq!(hit.body().buffered(), Some(body.as_bytes()));
        assert_eq!(header_values(&hit, "vary"), ["dp-request, dp-partial"]);
    }
    assert_eq!(handler.runs(), 4);
}

/// A page that draws the `DP-Target` it was handed, as a handler that
/// trusts `DpRequest::target` would.
fn dp_target_page(state: &RequestState) -> Response {
    let target = state
        .get::<brocanth_middleware::DpRequest>()
        .and_then(|dp| dp.target.clone())
        .unwrap_or_default();
    page(&format!("<section>target [{target}]</section>"))
}

/// `DP-Target` is in neither the key nor `Vary`. dp-swap sends it only on
/// a mutating verb, which is never stored, so `DpSwap` drops it from a GET
/// (`docs/cache.md`, decision C3): a crafted one cannot reach the copy
/// that the next visitor gets.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_crafted_dp_target_on_a_get_cannot_poison_the_cache() {
    use brocanth_middleware::DpSwap;

    let map = Arc::new(Map::default());
    let app = AppBuilder::new()
        .plugin_hooking(DpSwap::new(()))
        .plugin_hooking(RouteCache::new(
            RouteCacheConfig::new(map.clone()).rule(RouteRule::prefix("/", MINUTE)),
        ))
        .build()
        .expect("an application");
    let handler = Handler::default();
    let clean = "<section>target []</section>";

    let crafted = [
        ("dp-request", "true"),
        ("dp-partial", "1"),
        ("dp-target", "\"><script>alert(1)</script>"),
    ];
    let attacker = serve_reading(&app, with_headers("/", &crafted), &handler, dp_target_page).await;
    assert_eq!(
        attacker.body().buffered(),
        Some(clean.as_bytes()),
        "the handler saw the target of a GET"
    );
    stored(&map, 1).await;

    // The next dp-swap visitor gets the clean copy.
    let visitor = serve_reading(&app, with_headers("/", DP), &handler, |_| page("wrong")).await;
    assert_eq!(status(&visitor), Some("hit"));
    assert_eq!(visitor.body().buffered(), Some(clean.as_bytes()));
    assert_eq!(handler.runs(), 1);
}

/// A localized page with no locale segment: the i18n hook chooses from
/// `Accept-Language` and says `Vary` in `Identify`, after the copy. Two
/// locales are two entries; two ways to ask for one locale share one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_without_a_locale_segment_is_one_entry_per_locale() {
    use brocanth_i18n::{I18nHook, Negotiated, NegotiatorConfig};

    let map = Arc::new(Map::default());
    let app = AppBuilder::new()
        .plugin_hooking(I18nHook::<Lang>::new(NegotiatorConfig::default()))
        .plugin_hooking(RouteCache::new(
            RouteCacheConfig::new(map.clone()).rule(RouteRule::path("/about", MINUTE)),
        ))
        .build()
        .expect("an application");
    let handler = Handler::default();
    let localized = |state: &RequestState| match state.get::<Negotiated<Lang>>() {
        Some(n) if n.locale == Lang::Fr => page("bonjour"),
        _ => page("hello"),
    };
    let asking = |lang: &str| with_headers("/about", &[("accept-language", lang)]);

    let en = serve_reading(&app, asking("en"), &handler, localized).await;
    assert_eq!(en.body().buffered(), Some(&b"hello"[..]));
    stored(&map, 1).await;
    let fr = serve_reading(&app, asking("fr"), &handler, localized).await;
    assert_eq!(
        fr.body().buffered(),
        Some(&b"bonjour"[..]),
        "the French visitor got the English page from the cache"
    );
    assert_eq!(fr.headers()["content-language"], "fr");
    stored(&map, 2).await;

    for (lang, body) in [
        ("en", "hello"),
        ("fr", "bonjour"),
        ("fr-CH, fr;q=0.9", "bonjour"),
        ("de, en;q=0.5", "hello"),
    ] {
        let hit = serve_reading(&app, asking(lang), &handler, |_| page("wrong")).await;
        assert_eq!(status(&hit), Some("hit"), "{lang}");
        assert_eq!(hit.body().buffered(), Some(body.as_bytes()), "{lang}");
        assert_eq!(hit.headers()["content-language"], body_lang(body), "{lang}");
    }
    assert_eq!(handler.runs(), 2, "one entry per locale, not per header");
    assert_eq!(map.len(), 2);
}

fn body_lang(body: &str) -> &'static str {
    if body == "bonjour" {
        "fr"
    } else {
        "en"
    }
}

/// A hook that says `Vary` on the way out, as a hook outside brocanth
/// might, and declares nothing.
struct LateVary;

impl Plugin for LateVary {
    type Config = ();
    type Provides = brocanth::plugin_context::NoContext;
    const NAME: &'static str = "late-vary";
    const INSTALLS_HOOKS: bool = true;
    fn new(_: ()) -> Self {
        LateVary
    }
}

impl brocanth::plugin_hooks::HookSource for LateVary {
    type Families = brocanth::plugin_hooks::OnResponse;
    fn install_hooks(
        &self,
        registrar: &mut brocanth::plugin_hooks::HookRegistrar<'_>,
    ) -> std::result::Result<(), brocanth::plugin_api::PluginError> {
        registrar.response(
            "vary",
            brocanth::plugin_order::Phase::Identify,
            brocanth::plugin_order::Order::new(),
            LateVary,
        );
        Ok(())
    }
}

impl brocanth::plugin_hooks::ResponseHook for LateVary {
    fn on_headers(
        &self,
        _: &Request,
        head: &mut brocanth::plugin_hooks::ResponseHead,
        _: brocanth::plugin_hooks::BodyShape<'_>,
        _: &mut RequestState,
    ) -> std::result::Result<(), brocanth::plugin_api::PluginError> {
        head.headers.append("vary", "X-Theme".parse().unwrap());
        Ok(())
    }
}

/// The cache cannot tell whether the handler's page differs by a header
/// that a later hook names and nobody declared, so it does not store it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_late_vary_that_no_hook_declared_is_not_stored() {
    let map = Arc::new(Map::default());
    let app = AppBuilder::new()
        .plugin_hooking(LateVary)
        .plugin_hooking(RouteCache::new(
            RouteCacheConfig::new(map.clone()).rule(RouteRule::path("/", MINUTE)),
        ))
        .build()
        .expect("an application");
    let handler = Handler::default();

    for theme in ["dark", "light"] {
        let request = with_headers("/", &[("x-theme", theme)]);
        let r = serve(&app, request, &handler, || page(theme)).await;
        assert_eq!(r.body().buffered(), Some(theme.as_bytes()));
    }
    settle().await;
    assert_eq!(map.len(), 0, "a page that varies on X-Theme was stored");
    assert_eq!(handler.runs(), 2);
}

/// A partial deeper than any layout is served and not stored: a key per
/// number a client can send would let it fill the cache.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_partial_deeper_than_the_keyed_depth_is_not_stored() {
    use brocanth_middleware::DpSwap;

    let map = Arc::new(Map::default());
    let app = AppBuilder::new()
        .plugin_hooking(DpSwap::new(()))
        .plugin_hooking(RouteCache::new(
            RouteCacheConfig::new(map.clone()).rule(RouteRule::path("/", MINUTE)),
        ))
        .build()
        .expect("an application");
    let handler = Handler::default();
    let deep = [("dp-request", "true"), ("dp-partial", "4000000")];
    for _ in 0..2 {
        let r = serve_reading(&app, with_headers("/", &deep), &handler, dp_page).await;
        assert_eq!(status(&r), None);
        assert_eq!(
            r.body().buffered(),
            Some(&b"<section>part 4000000</section>"[..])
        );
    }
    settle().await;
    assert_eq!(map.len(), 0);
    assert_eq!(handler.runs(), 2);
}

/// The locale cookie is an input as well: with the session cookie named, a
/// visitor who chose French by cookie and one whose browser asks for it
/// share the French entry, and an English cookie wins over a French
/// browser.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_locale_chosen_by_cookie_keys_on_the_locale() {
    use brocanth_i18n::{I18nHook, Negotiated, NegotiatorConfig};

    let map = Arc::new(Map::default());
    let app = AppBuilder::new()
        .plugin_hooking(I18nHook::<Lang>::new(NegotiatorConfig::default()))
        .plugin_hooking(RouteCache::new(
            RouteCacheConfig::new(map.clone())
                .session_cookies(["sid"])
                .rule(RouteRule::path("/", MINUTE)),
        ))
        .build()
        .expect("an application");
    let handler = Handler::default();
    let localized = |state: &RequestState| match state.get::<Negotiated<Lang>>() {
        Some(n) if n.locale == Lang::Fr => page("bonjour"),
        _ => page("hello"),
    };

    let fr = serve_reading(
        &app,
        with_headers("/", &[("cookie", "locale=fr")]),
        &handler,
        localized,
    )
    .await;
    assert_eq!(fr.body().buffered(), Some(&b"bonjour"[..]));
    stored(&map, 1).await;
    let browser = with_headers("/", &[("accept-language", "fr")]);
    let hit = serve_reading(&app, browser, &handler, localized).await;
    assert_eq!(status(&hit), Some("hit"));
    assert_eq!(hit.body().buffered(), Some(&b"bonjour"[..]));

    let en = with_headers("/", &[("cookie", "locale=en"), ("accept-language", "fr")]);
    let en = serve_reading(&app, en, &handler, localized).await;
    assert_eq!(en.body().buffered(), Some(&b"hello"[..]));
    assert_eq!(handler.runs(), 2);
}

/// Every brocanth hook that says `Vary` on the way out, at once. The hooks
/// that rewrite the response on each hit (compression, CORS, CSRF, flash)
/// do not stop the store; the hooks that hand the handler an input (dp-swap,
/// i18n) split the entries. Each request gets its own variant from the
/// cache.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rewriting_hooks_still_cache_and_input_hooks_split_the_entries() {
    use brocanth_i18n::{I18nHook, Negotiated, NegotiatorConfig};
    use brocanth_middleware::{
        Compression, CompressionConfig, Cors, CorsConfig, Csrf, CsrfConfig, DpSwap, FlashConfig,
        FlashPlugin,
    };

    let map = Arc::new(Map::default());
    let app = AppBuilder::new()
        .plugin_hooking(I18nHook::<Lang>::new(NegotiatorConfig::default()))
        .plugin_hooking(DpSwap::new(()))
        .plugin_hooking(FlashPlugin::new(FlashConfig::default()))
        .plugin_hooking(Csrf::new(CsrfConfig::default()))
        .plugin_hooking(Cors::new(CorsConfig::from(["https://a.example"])))
        .plugin_hooking(RouteCache::new(
            RouteCacheConfig::new(map.clone()).rule(RouteRule::path("/", MINUTE)),
        ))
        .plugin_hooking(Compression::new(CompressionConfig::default()))
        .build()
        .expect("an application");
    let handler = Handler::default();
    let render = |state: &RequestState| {
        let fr = state
            .get::<Negotiated<Lang>>()
            .is_some_and(|n| n.locale == Lang::Fr);
        let words = if fr { "bonjour " } else { "hello " }.repeat(400);
        match state.get::<brocanth_middleware::DpRequest>() {
            Some(dp) if dp.partial > 0 => page(&format!("<section>{words}</section>")),
            _ => page(&format!(
                "<html><body><section>{words}</section></body></html>"
            )),
        }
    };
    let ask = |lang: &'static str, dp: bool| {
        let mut headers = vec![
            ("accept-language", lang),
            ("origin", "https://a.example"),
            ("accept-encoding", "identity"),
        ];
        if dp {
            headers.extend_from_slice(DP);
        }
        with_headers("/", &headers)
    };

    let variants = [("en", false), ("fr", false), ("en", true), ("fr", true)];
    for (lang, dp) in variants {
        let r = serve_reading(&app, ask(lang, dp), &handler, render).await;
        assert_eq!(status(&r), Some("miss"), "{lang} {dp}");
        let vary = header_values(&r, "vary").join(", ");
        for name in [
            "accept-encoding",
            "origin",
            "cookie",
            "dp-partial",
            "accept-language",
        ] {
            assert!(vary.contains(name), "{vary}");
        }
    }
    stored(&map, 4).await;
    for (lang, dp) in variants {
        let hit = serve_reading(&app, ask(lang, dp), &handler, |_| page("wrong")).await;
        assert_eq!(status(&hit), Some("hit"), "{lang} {dp}");
        let body = std::str::from_utf8(hit.body().buffered().unwrap()).unwrap();
        assert_eq!(body.starts_with("<html>"), !dp, "{lang} {dp}: {body}");
        assert_eq!(body.contains("bonjour"), lang == "fr", "{lang} {dp}");
        assert_eq!(
            hit.headers()["access-control-allow-origin"],
            "https://a.example"
        );
    }
    assert_eq!(handler.runs(), 4);
}

// ---------------------------------------------------------------------------
// Single flight (docs/cache.md C4)
// ---------------------------------------------------------------------------

/// How many misses arrive at once in the single-flight tests.
const CROWD: usize = 8;

/// How long the first run of the handler takes, so the rest of the crowd
/// arrives while it runs.
const LEAD: Duration = Duration::from_millis(500);

/// Like [`serve_reading`], for a handler that takes time: the first run
/// waits `lead` before it answers. `respond` gets the run's number, from 1.
async fn serve_slow<E, H: HookFamilies>(
    app: &App<E, H>,
    request: Request,
    handler: &Handler,
    lead: Duration,
    respond: impl FnOnce(u32, &RequestState) -> Response,
) -> Response {
    let mut request = request;
    let mut state = RequestState::new();
    let outcome = match app.begin_async(&mut request, &mut state).await {
        Begin::Dispatch => {
            let run = {
                let mut runs = handler.runs.lock().unwrap();
                *runs += 1;
                *runs
            };
            if run == 1 {
                tokio::time::sleep(lead).await;
            }
            Ok(respond(run, &state))
        }
        Begin::Answered(outcome) => outcome,
    };
    app.finish(&mut request, &mut state, outcome)
}

/// Sends [`CROWD`] requests at once, each from its own task, and answers
/// what each task returned: a response, or `None` for a task that panicked.
async fn crowd<A>(
    app: &Arc<A>,
    handler: &Handler,
    go: impl Fn(Arc<A>, Handler) -> tokio::task::JoinHandle<Response>,
) -> Vec<Option<Response>> {
    let tasks: Vec<_> = (0..CROWD)
        .map(|_| go(app.clone(), handler.clone()))
        .collect();
    let mut out = Vec::new();
    for task in tasks {
        out.push(task.await.ok());
    }
    out
}

fn body(response: &Response) -> &str {
    std::str::from_utf8(response.body().buffered().unwrap()).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_misses_on_one_key_run_the_handler_once() {
    let map = Arc::new(Map::default());
    let app = Arc::new(app_with(&map, |c| c.rule(RouteRule::path("/", MINUTE))));
    let handler = Handler::default();

    let responses = crowd(&app, &handler, |app, handler| {
        tokio::spawn(async move {
            serve_slow(&*app, get("/"), &handler, LEAD, |run, _| {
                page(&format!("run {run}"))
            })
            .await
        })
    })
    .await;

    assert_eq!(handler.runs(), 1, "a waiter ran the handler");
    let mut misses = 0;
    for response in responses.iter().map(|r| r.as_ref().expect("no panic")) {
        assert_eq!(response.status(), http::StatusCode::OK);
        assert_eq!(body(response), "run 1");
        assert_eq!(response.headers()["content-type"], "text/html");
        match status(response) {
            Some("miss") => misses += 1,
            other => assert_eq!(other, Some("hit")),
        }
    }
    assert_eq!(misses, 1, "one leader; the rest got its copy");
    stored(&map, 1).await;
}

/// Each visitor's form page holds that visitor's token. The leader's page
/// says `private`, so it is never handed to a waiter: each waiter runs the
/// handler and gets its own token.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_private_page_is_never_shared_between_waiters() {
    let map = Arc::new(Map::default());
    let app = Arc::new(csrf_app(&map));
    let handler = Handler::default();

    let responses = crowd(&app, &handler, |app, handler| {
        tokio::spawn(async move {
            serve_slow(&*app, get("/form"), &handler, LEAD, |_, state| {
                form_page(state)
            })
            .await
        })
    })
    .await;

    assert_eq!(
        handler.runs() as usize,
        CROWD,
        "a waiter got the leader's page"
    );
    let mut cookies = Vec::new();
    let mut fields = Vec::new();
    for response in responses.iter().map(|r| r.as_ref().expect("no panic")) {
        assert_ne!(status(response), Some("hit"));
        cookies.push(csrf_cookie(response));
        fields.push(csrf_field(response));
    }
    cookies.sort();
    cookies.dedup();
    fields.sort();
    fields.dedup();
    assert_eq!(cookies.len(), CROWD, "two visitors share a CSRF cookie");
    assert_eq!(fields.len(), CROWD, "two visitors share a token");
    settle().await;
    assert_eq!(map.len(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_leader_that_panics_releases_its_waiters() {
    let map = Arc::new(Map::default());
    let app = Arc::new(app_with(&map, |c| c.rule(RouteRule::path("/", MINUTE))));
    let handler = Handler::default();

    let started = std::time::Instant::now();
    let responses = crowd(&app, &handler, |app, handler| {
        tokio::spawn(async move {
            serve_slow(&*app, get("/"), &handler, LEAD, |run, _| {
                assert_ne!(run, 1, "the leader fails");
                page("waiter")
            })
            .await
        })
    })
    .await;

    // The waiters did not sit out the five-second wait.
    let took = started.elapsed();
    assert!(took < Duration::from_secs(3), "{took:?}");
    assert_eq!(responses.iter().filter(|r| r.is_none()).count(), 1);
    assert!(handler.runs() >= 2, "no waiter ran the handler");
    for response in responses.iter().flatten() {
        assert_eq!(response.status(), http::StatusCode::OK);
        assert_eq!(body(response), "waiter");
    }

    // No flight is left behind: the waiters' page is stored, and a later
    // request is a hit.
    stored(&map, 1).await;
    let after = serve(&*app, get("/"), &handler, || page("later")).await;
    assert_eq!(status(&after), Some("hit"));
    assert_eq!(body(&after), "waiter");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_waiter_that_runs_out_of_time_runs_the_handler() {
    let map = Arc::new(Map::default());
    let app = Arc::new(app_with(&map, |c| {
        c.rule(RouteRule::path("/", MINUTE))
            .single_flight_wait(Duration::from_millis(50))
    }));
    let handler = Handler::default();

    let responses = crowd(&app, &handler, |app, handler| {
        tokio::spawn(async move {
            serve_slow(&*app, get("/"), &handler, LEAD, |run, _| {
                page(if run == 1 { "slow" } else { "waiter" })
            })
            .await
        })
    })
    .await;

    assert!(handler.runs() >= 2, "no waiter gave up");
    let bodies: Vec<&str> = responses
        .iter()
        .map(|r| body(r.as_ref().expect("no panic")))
        .collect();
    assert_eq!(bodies.iter().filter(|b| **b == "slow").count(), 1);
    assert_eq!(bodies.iter().filter(|b| **b == "waiter").count(), CROWD - 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_zero_wait_turns_single_flight_off() {
    let map = Arc::new(Map::default());
    let app = Arc::new(app_with(&map, |c| {
        c.rule(RouteRule::path("/", MINUTE))
            .single_flight_wait(Duration::ZERO)
    }));
    let handler = Handler::default();

    let responses = crowd(&app, &handler, |app, handler| {
        tokio::spawn(async move {
            serve_slow(&*app, get("/"), &handler, LEAD, |run, _| {
                page(&format!("run {run}"))
            })
            .await
        })
    })
    .await;
    assert!(handler.runs() >= 2, "a miss waited for the first one");
    let first = responses
        .iter()
        .filter(|r| r.as_ref().is_some_and(|r| body(r) == "run 1"))
        .count();
    assert_eq!(first, 1, "the first run's page was shared");
}

// ---------------------------------------------------------------------------
// dp-query: a write drops the stored page, then names its keys (T12)
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dp_invalidate_drops_the_stored_page_before_it_names_the_keys() {
    let map = Arc::new(Map::default());
    let app = app_with(&map, |c| {
        c.rule(RouteRule::prefix("/posts/", MINUTE).tags([Tag::table("posts").unwrap()]))
    });
    let handler = Handler::default();
    let tagged = || {
        let mut r = page("post 7");
        r.headers_mut()
            .insert(TAGS_HEADER, "posts:7".parse().unwrap());
        r
    };
    let first = serve(&app, get("/posts/7"), &handler, tagged).await;
    assert_eq!(status(&first), Some("miss"));
    stored(&map, 1).await;

    // The write. The helper awaits the drop, so when it returns the page
    // is gone: there is no spawned task to wait for.
    let tags = [Tag::row("posts", 7).unwrap()];
    let directive = brocanth_cache::dp::invalidate(map.as_ref(), tags)
        .await
        .expect("the tag is a key");
    assert_eq!(map.len(), 0, "dropped before the directive came back");
    let post = http::Request::builder()
        .method("POST")
        .uri("/posts/7")
        .body(Vec::new())
        .unwrap();
    let answered = serve(&app, post, &handler, || {
        let mut r = page("");
        directive.apply(r.headers_mut()).expect("valid values");
        r
    })
    .await;
    assert_eq!(answered.headers()["dp-invalidate"], "posts:7");

    // The browser's refetch, sent at once, reads the new page.
    let again = serve(&app, get("/posts/7"), &handler, || page("post 7, edited")).await;
    assert_eq!(status(&again), Some("miss"));
    assert_eq!(body(&again), "post 7, edited");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tag_that_cannot_be_a_key_drops_nothing() {
    let map = Arc::new(Map::default());
    let app = app_with(&map, |c| c.rule(RouteRule::path("/", MINUTE)));
    let handler = Handler::default();
    serve(&app, get("/"), &handler, || page("home")).await;
    stored(&map, 1).await;

    let tags = [Tag::new("route:/").unwrap(), Tag::new("two words").unwrap()];
    let refused = brocanth_cache::dp::invalidate(map.as_ref(), tags)
        .await
        .expect_err("a space");
    assert!(
        matches!(refused, CacheError::InvalidTag { .. }),
        "{refused}"
    );
    assert_eq!(map.len(), 1, "the cache is as it was");
}
