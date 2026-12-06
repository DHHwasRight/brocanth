//! The two plugins in an application: the context value a handler reads, and
//! the hook that stamps the response.

#[allow(dead_code)]
mod i18n {
    include!("golden/i18n.rs");
}

use brocanth::plugin_api::Plugin;
use brocanth::plugin_app::{App, AppBuilder};
use brocanth::plugin_context::{After, Base, Context, Has};
use brocanth::plugin_hooks::{
    Both, ClientUri, HookSource, NoHooks, Request, RequestState, Response,
};
use brocanth_i18n::{
    Asked, Current, I18n, I18nHook, Locales, Negotiated, Negotiator, NegotiatorConfig, PathLocale,
    Source,
};
use i18n::{t, Locale};

/// What a generated project writes in `src/plugins/mod.rs`: the provider
/// list, spelled out.
type Installed = After<I18n<Locale>, Base>;

/// A handler as a generated project writes one. `Ctx::provided` is
/// `Context::try_get` behind the same `Has` bound, so this is the same check.
fn handler<E, I>(cx: &Context<E>, accept_language: Option<&str>, query: &str) -> String
where
    E: Has<Negotiator<Locale>, I>,
{
    let negotiator: &Negotiator<Locale> = cx.get();
    let locale = negotiator
        .negotiate(Asked {
            query,
            cookie: None,
            accept_language,
        })
        .locale;
    t::cart_items(locale, 2)
}

#[test]
fn a_handler_reads_the_negotiator_from_the_context() {
    let app: App<Installed> = AppBuilder::new()
        .plugin(I18n::<Locale>::new(NegotiatorConfig::default()))
        .build()
        .expect("an application");
    let cx = app.context();
    assert_eq!(handler(&cx, Some("fr-CH, en;q=0.5"), ""), "2 articles");
    assert_eq!(handler(&cx, Some("fr"), "locale=en"), "2 items");
    assert_eq!(handler(&cx, None, ""), "2 items");
}

#[test]
fn a_cookie_name_nothing_can_send_stops_the_application() {
    let built = AppBuilder::new()
        .plugin(I18n::<Locale>::new(NegotiatorConfig {
            query: Some("locale".into()),
            cookie: Some("my locale".into()),
            ..NegotiatorConfig::default()
        }))
        .build();
    assert!(built.is_err(), "a cookie name with a space was accepted");
}

type Hooks = Both<<I18nHook<Locale> as HookSource>::Families, NoHooks>;

/// The hook provides the negotiated locale, so it is on the provider list.
type Hooked = After<I18nHook<Locale>, Base>;

fn hooked() -> App<Hooked, Hooks> {
    AppBuilder::new()
        .plugin_hooking(I18nHook::<Locale>::new(NegotiatorConfig::default()))
        .build()
        .expect("an application")
}

fn get(uri: &str, headers: &[(&str, &str)]) -> Request {
    let mut b = http::Request::builder().uri(uri);
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    b.body(Vec::new()).expect("a request")
}

/// Runs one request; the handler answers with what the hook negotiated.
fn run(app: &App<Hooked, Hooks>, mut request: Request) -> Response {
    let mut state = RequestState::new();
    app.run(&mut request, &mut state, |request, _state| {
        let negotiated = request
            .extensions()
            .get::<Negotiated<Locale>>()
            .copied()
            .expect("the hook ran first");
        Ok(http::Response::new(t::title(negotiated.locale).into()))
    })
}

fn body(response: Response) -> String {
    let bytes = response.into_body().into_buffered().expect("buffered");
    String::from_utf8(bytes).expect("utf-8")
}

#[test]
fn the_hook_negotiates_before_the_handler_and_says_so_on_the_response() {
    let app = hooked();
    let response = run(&app, get("/cart", &[("accept-language", "fr-CA,fr;q=0.8")]));
    assert_eq!(response.headers()["content-language"], "fr-CA");
    let vary: Vec<_> = response
        .headers()
        .get_all("vary")
        .iter()
        .map(|v| v.to_str().expect("ascii"))
        .collect();
    assert_eq!(vary, ["accept-language", "cookie"]);
    assert_eq!(body(response), "Votre panier d’achats");
}

#[test]
fn the_query_beats_the_cookie_which_beats_the_browser() {
    let app = hooked();
    let r = run(
        &app,
        get(
            "/cart?locale=fr",
            &[("cookie", "locale=en"), ("accept-language", "en")],
        ),
    );
    assert_eq!(body(r), "Votre panier");
    let r = run(
        &app,
        get(
            "/cart",
            &[("cookie", "a=1; locale=fr"), ("accept-language", "en")],
        ),
    );
    assert_eq!(body(r), "Votre panier");
}

#[test]
fn a_handlers_own_content_language_is_kept() {
    let app = hooked();
    let mut request = get("/legal", &[("accept-language", "fr")]);
    let mut state = RequestState::new();
    let response = app.run(&mut request, &mut state, |_, state| {
        let n = state.get::<Negotiated<Locale>>().expect("in the state too");
        assert_eq!((n.locale, n.source), (Locale::Fr, Source::AcceptLanguage));
        let mut r = http::Response::new("English only".into());
        r.headers_mut()
            .insert("content-language", http::HeaderValue::from_static("en"));
        r.headers_mut()
            .insert("vary", http::HeaderValue::from_static("Accept-Language"));
        Ok(r)
    });
    assert_eq!(response.headers()["content-language"], "en");
    let vary: Vec<_> = response.headers().get_all("vary").iter().collect();
    assert_eq!(vary, ["Accept-Language", "cookie"]);
}

#[test]
fn a_choice_made_by_link_is_remembered_in_the_cookie() {
    let app = hooked();
    let r = run(&app, get("/cart?locale=fr", &[("accept-language", "en")]));
    let cookie = r.headers()["set-cookie"].to_str().expect("ascii");
    assert!(cookie.starts_with("locale=fr; Path=/;"), "{cookie}");
    // A cookie or a browser setting is not a new choice: nothing to write.
    let r = run(&app, get("/cart", &[("cookie", "locale=fr")]));
    assert!(r.headers().get("set-cookie").is_none());
    let r = run(&app, get("/cart", &[("accept-language", "fr")]));
    assert!(r.headers().get("set-cookie").is_none());
}

#[test]
fn a_hook_that_cannot_name_the_locale_type_reads_current() {
    let app = hooked();
    let mut request = get("/", &[("accept-language", "fr-CA")]);
    let mut state = RequestState::new();
    app.run(&mut request, &mut state, |_, state| {
        let current = state.get::<Current>().copied().expect("the hook wrote it");
        assert_eq!(current.tag(), "fr-CA");
        assert_eq!(current.source(), Source::AcceptLanguage);
        // `fr-CA` has its own title; `nav.home` falls back to `fr`.
        assert_eq!(
            current.text("title").as_deref(),
            Some("Votre panier d’achats")
        );
        assert_eq!(current.text("nav.home").as_deref(), Some("Accueil"));
        // A key with an argument is a function only.
        assert_eq!(current.text("greeting"), None);
        assert_eq!(current.text("missing"), None);
        Ok(http::Response::new(Vec::new().into()))
    });
}

fn routed() -> App<Hooked, Hooks> {
    AppBuilder::new()
        .plugin_hooking(I18nHook::<Locale>::new(
            NegotiatorConfig::default().with_paths(true),
        ))
        .build()
        .expect("an application")
}

/// Runs one request; the handler answers with the path it was given and
/// the locale the hook chose.
fn run_routed(app: &App<Hooked, Hooks>, mut request: Request) -> Response {
    let mut state = RequestState::new();
    app.run(&mut request, &mut state, |request, state| {
        let negotiated = state.get::<Negotiated<Locale>>().copied().expect("ran");
        let href = state
            .get::<PathLocale>()
            .map_or_else(|| "-".to_string(), |p| p.href("/x"));
        let answer = format!(
            "{} {} {:?} {href}",
            request.uri(),
            negotiated.locale.tag(),
            negotiated.source
        );
        Ok(http::Response::new(answer.into()))
    })
}

#[test]
fn a_locale_segment_names_the_locale_and_comes_off_the_path() {
    let app = routed();
    let r = run_routed(&app, get("/fr/cart?page=2", &[("accept-language", "en")]));
    assert_eq!(r.headers()["content-language"], "fr");
    assert_eq!(body(r), "/cart?page=2 fr Path /fr/x");
    let r = run_routed(&app, get("/fr-CA", &[]));
    assert_eq!(body(r), "/ fr-CA Path /fr-CA/x");
}

#[test]
fn a_get_with_no_segment_is_sent_to_the_negotiated_locale() {
    let app = routed();
    let r = run_routed(&app, get("/cart?page=2", &[("accept-language", "fr")]));
    assert_eq!(r.status(), 307);
    assert_eq!(r.headers()["location"], "/fr/cart?page=2");
    let r = run_routed(&app, get("/", &[]));
    assert_eq!(r.headers()["location"], "/en");
}

#[test]
fn a_file_a_kept_prefix_and_a_post_are_not_redirected() {
    // The admin's path, kept as a generated project keeps it.
    let app = routed_with(NegotiatorConfig::default().keep_unprefixed("/admin"));
    for uri in ["/robots.txt", "/admin", "/admin/users", "/api/posts"] {
        let r = run_routed(&app, get(uri, &[]));
        assert_eq!(r.status(), 200, "{uri}");
        assert!(body(r).ends_with("Default -"), "{uri}");
    }
    let mut post = get("/cart", &[("cookie", "locale=fr")]);
    *post.method_mut() = http::Method::POST;
    let r = run_routed(&app, post);
    assert_eq!(body(r), "/cart fr Cookie -");
    // `/administration` is not under `/admin`.
    assert_eq!(run_routed(&app, get("/administration", &[])).status(), 307);
}

#[test]
fn a_locale_from_the_path_is_remembered_once() {
    let app = routed();
    let r = run_routed(&app, get("/fr/cart", &[("cookie", "locale=en")]));
    let cookie = r.headers()["set-cookie"].to_str().expect("ascii");
    assert!(cookie.starts_with("locale=fr;"), "{cookie}");
    let r = run_routed(&app, get("/fr/cart", &[("cookie", "locale=fr")]));
    assert!(r.headers().get("set-cookie").is_none());
}

#[test]
fn a_kept_prefix_that_is_not_a_path_stops_the_application() {
    let config = NegotiatorConfig {
        unprefixed: vec!["admin".into()],
        ..NegotiatorConfig::default()
    };
    let why = config.check().expect_err("refused");
    assert!(why.contains("help:") && why.contains("\"/admin\""), "{why}");
}

fn routed_with(config: NegotiatorConfig) -> App<Hooked, Hooks> {
    AppBuilder::new()
        .plugin_hooking(I18nHook::<Locale>::new(config.with_paths(true)))
        .build()
        .expect("an application")
}

fn with_method(mut request: Request, method: http::Method) -> Request {
    *request.method_mut() = method;
    request
}

#[test]
fn a_segment_that_names_no_offered_locale_is_part_of_the_path() {
    let app = routed();
    // `de` has no catalog, and `french` is not a tag: both are a page path,
    // so the GET is sent under the negotiated locale.
    for (uri, location) in [
        ("/de/about", "/en/de/about"),
        ("/french", "/en/french"),
        ("/fr-CH/about", "/en/fr-CH/about"),
        ("/frx", "/en/frx"),
    ] {
        let r = run_routed(&app, get(uri, &[]));
        assert_eq!(r.status(), 307, "{uri}");
        assert_eq!(r.headers()["location"], location, "{uri}");
    }
    // A catalog left out of `available` names no locale either.
    let app = routed_with(NegotiatorConfig {
        available: vec!["en".into(), "fr".into()],
        ..NegotiatorConfig::default()
    });
    let r = run_routed(&app, get("/fr-CA/about", &[("accept-language", "fr")]));
    assert_eq!(r.headers()["location"], "/fr/fr-CA/about");
}

#[test]
fn a_segment_in_another_case_names_the_locale_and_links_use_the_tag() {
    let app = routed();
    let r = run_routed(&app, get("/FR/cart", &[]));
    assert_eq!(r.headers()["content-language"], "fr");
    assert_eq!(body(r), "/cart fr Path /fr/x");
    let r = run_routed(&app, get("/Fr-ca/cart", &[]));
    assert_eq!(body(r), "/cart fr-CA Path /fr-CA/x");
}

#[test]
fn the_path_beats_the_query_the_cookie_and_the_browser() {
    let app = routed();
    let r = run_routed(
        &app,
        get(
            "/fr/cart?locale=en",
            &[("cookie", "locale=en"), ("accept-language", "en")],
        ),
    );
    assert_eq!(body(r), "/cart?locale=en fr Path /fr/x");
}

#[test]
fn the_root_and_a_trailing_slash_of_a_locale_are_the_home_page() {
    let app = routed();
    assert_eq!(body(run_routed(&app, get("/fr", &[]))), "/ fr Path /fr/x");
    assert_eq!(body(run_routed(&app, get("/fr/", &[]))), "/ fr Path /fr/x");
    let r = run_routed(&app, get("/fr?q=1", &[]));
    assert_eq!(body(r), "/?q=1 fr Path /fr/x");
}

#[test]
fn a_redirect_keeps_the_query_and_the_choice_the_query_made() {
    let app = routed();
    let r = run_routed(&app, get("/search?q=a%20b&locale=fr&page=2", &[]));
    assert_eq!(r.status(), 307);
    // The parameter that chose the locale is dropped: the cookie keeps the
    // choice, and the page keeps one URL.
    assert_eq!(r.headers()["location"], "/fr/search?q=a%20b&page=2");
    let cookie = r.headers()["set-cookie"].to_str().expect("ascii");
    assert!(cookie.starts_with("locale=fr;"), "{cookie}");
    let r = run_routed(&app, get("/about?locale=fr", &[]));
    assert_eq!(r.headers()["location"], "/fr/about");
    // A parameter named otherwise is kept.
    let app = routed_with(NegotiatorConfig {
        query: Some("lang".into()),
        ..NegotiatorConfig::default()
    });
    let r = run_routed(&app, get("/about?lang=fr&locale=x", &[]));
    assert_eq!(r.headers()["location"], "/fr/about?locale=x");
    let r = run_routed(&app, get("/", &[("cookie", "locale=fr-CA")]));
    assert_eq!(r.headers()["location"].to_str().expect("ascii"), "/fr-CA");
}

#[test]
fn a_redirect_varies_on_what_chose_the_locale() {
    // A shared cache must not hand the French redirect to an English
    // browser.
    let app = routed();
    let r = run_routed(&app, get("/about", &[("accept-language", "fr")]));
    assert_eq!(r.status(), 307);
    let vary: Vec<_> = r
        .headers()
        .get_all("vary")
        .iter()
        .map(|v| v.to_str().expect("ascii").to_ascii_lowercase())
        .collect();
    assert!(
        vary.iter().any(|v| v.contains("accept-language")),
        "{vary:?}"
    );
    assert!(vary.iter().any(|v| v.contains("cookie")), "{vary:?}");
}

#[test]
fn a_page_under_a_locale_does_not_vary_on_the_cookie_or_the_browser() {
    // The URL alone chose the locale, so a shared cache keys on the URL.
    let app = routed();
    let r = run_routed(
        &app,
        get(
            "/fr/about",
            &[("cookie", "locale=en"), ("accept-language", "en")],
        ),
    );
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["content-language"], "fr");
    assert!(r.headers().get("vary").is_none(), "{:?}", r.headers());
    // A handler's own `Vary` stays.
    let mut request = get("/fr/about", &[]);
    let mut state = RequestState::new();
    let r = app.run(&mut request, &mut state, |_, _| {
        Ok(http::Response::builder()
            .header("vary", "Cookie")
            .body(Vec::new().into())
            .expect("a response"))
    });
    assert_eq!(r.headers()["vary"], "Cookie");
    // A page with no segment (a kept prefix, a POST) still varies.
    let mut post = get("/about", &[("cookie", "locale=fr")]);
    *post.method_mut() = http::Method::POST;
    let r = run_routed(&app, post);
    let vary: Vec<_> = r.headers().get_all("vary").iter().collect();
    assert_eq!(vary, ["accept-language", "cookie"]);
}

#[test]
fn the_hook_keeps_the_uri_the_client_sent_for_a_cache() {
    let app = routed();
    let mut request = get("/fr/about?page=2", &[]);
    let mut state = RequestState::new();
    app.run(&mut request, &mut state, |request, state| {
        assert_eq!(request.uri(), "/about?page=2");
        assert_eq!(ClientUri::of(request, state), "/fr/about?page=2");
        Ok(http::Response::new(Vec::new().into()))
    });
    // Nothing rewrote a path with no segment, so nothing is recorded.
    let mut request = get("/api/posts", &[]);
    let mut state = RequestState::new();
    app.run(&mut request, &mut state, |_, state| {
        assert!(state.get::<ClientUri>().is_none());
        Ok(http::Response::new(Vec::new().into()))
    });
}

#[test]
fn a_redirect_never_leaves_the_site() {
    let app = routed();
    for uri in ["//evil.example/x", "/%2F%2Fevil.example", "/\\evil.example"] {
        let Ok(request) = http::Request::builder().uri(uri).body(Vec::new()) else {
            continue;
        };
        let r = run_routed(&app, request);
        if r.status() != 307 {
            continue;
        }
        let location = r.headers()["location"].to_str().expect("ascii");
        assert!(location.starts_with("/en/"), "{uri} -> {location}");
        assert!(!location.starts_with("//"), "{uri} -> {location}");
    }
}

#[test]
fn only_a_get_or_a_head_is_redirected() {
    let app = routed();
    let r = run_routed(&app, with_method(get("/about", &[]), http::Method::HEAD));
    assert_eq!(r.status(), 307);
    assert_eq!(r.headers()["location"], "/en/about");
    for method in [
        http::Method::POST,
        http::Method::PUT,
        http::Method::PATCH,
        http::Method::DELETE,
        http::Method::OPTIONS,
    ] {
        let r = run_routed(
            &app,
            with_method(get("/about", &[("accept-language", "fr")]), method.clone()),
        );
        assert_eq!(r.status(), 200, "{method}");
        assert_eq!(body(r), "/about fr AcceptLanguage -", "{method}");
    }
    // A form posted under a segment answers in its locale, off the path.
    let r = run_routed(&app, with_method(get("/fr/cart", &[]), http::Method::POST));
    assert_eq!(body(r), "/cart fr Path /fr/x");
}

#[test]
fn a_file_keeps_no_segment_but_a_dotted_directory_does() {
    let app = routed();
    for uri in ["/favicon.ico", "/assets/app.css", "/sitemap.xml?x=1"] {
        assert_eq!(run_routed(&app, get(uri, &[])).status(), 200, "{uri}");
    }
    let r = run_routed(&app, get("/v1.2/docs", &[]));
    assert_eq!(r.headers()["location"], "/en/v1.2/docs");
    // Under a segment a file still answers in that locale.
    let r = run_routed(&app, get("/fr/robots.txt", &[]));
    assert_eq!(body(r), "/robots.txt fr Path /fr/x");
}

#[test]
fn the_unprefixed_setting_replaces_the_default_prefixes() {
    let app = routed_with(NegotiatorConfig {
        unprefixed: vec!["/docs/".into(), "/health".into()],
        ..NegotiatorConfig::default()
    });
    for uri in ["/docs", "/docs/intro", "/health"] {
        assert_eq!(run_routed(&app, get(uri, &[])).status(), 200, "{uri}");
    }
    for uri in ["/admin", "/api/posts", "/documents", "/healthz"] {
        assert_eq!(run_routed(&app, get(uri, &[])).status(), 307, "{uri}");
    }
    // `/` keeps every path: nothing is redirected.
    let app = routed_with(NegotiatorConfig {
        unprefixed: vec!["/".into()],
        ..NegotiatorConfig::default()
    });
    assert_eq!(run_routed(&app, get("/about", &[])).status(), 200);
    // Empty: even `/admin` gets a segment.
    let app = routed_with(NegotiatorConfig {
        unprefixed: Vec::new(),
        ..NegotiatorConfig::default()
    });
    assert_eq!(run_routed(&app, get("/admin", &[])).status(), 307);
}

#[test]
fn without_paths_a_segment_is_only_a_path() {
    let app = hooked();
    let mut request = get("/fr/about", &[]);
    let mut state = RequestState::new();
    let r = app.run(&mut request, &mut state, |request, state| {
        assert!(state.get::<PathLocale>().is_none());
        let n = state.get::<Negotiated<Locale>>().copied().expect("ran");
        Ok(http::Response::new(
            format!("{} {:?}", request.uri(), n.source).into(),
        ))
    });
    assert_eq!(r.status(), 200);
    assert_eq!(body(r), "/fr/about Default");
}

#[test]
fn with_remember_off_a_path_writes_no_cookie() {
    let app = routed_with(NegotiatorConfig {
        remember: false,
        ..NegotiatorConfig::default()
    });
    let r = run_routed(&app, get("/fr/cart", &[("cookie", "locale=en")]));
    assert!(r.headers().get("set-cookie").is_none());
    // With no cookie configured, nothing to remember either.
    let app = routed_with(NegotiatorConfig {
        cookie: None,
        ..NegotiatorConfig::default()
    });
    let r = run_routed(&app, get("/fr/cart", &[]));
    assert!(r.headers().get("set-cookie").is_none());
}

#[test]
fn a_page_is_told_every_offered_locale_for_its_alternates() {
    let app = routed_with(NegotiatorConfig {
        available: vec!["en".into(), "fr".into()],
        ..NegotiatorConfig::default()
    });
    let mut request = get("/fr/about", &[]);
    let mut state = RequestState::new();
    app.run(&mut request, &mut state, |_, state| {
        let locale = state.get::<PathLocale>().expect("the hook wrote it");
        assert_eq!(locale.tag(), "fr");
        assert_eq!(locale.offered(), ["en", "fr"]);
        assert_eq!(
            locale.alternates("/about"),
            [
                ("en", "/en/about".to_string()),
                ("fr", "/fr/about".to_string()),
                ("x-default", "/about".to_string()),
            ]
        );
        Ok(http::Response::new(Vec::new().into()))
    });
}

#[test]
fn href_keeps_the_query_and_takes_a_relative_path_from_the_root() {
    let fr = PathLocale::new("fr", &["en", "fr"]);
    assert_eq!(fr.href("/about?tab=2#team"), "/fr/about?tab=2#team");
    assert_eq!(fr.href("about"), "/fr/about");
    assert_eq!(fr.href(""), "/fr");
    assert_eq!(fr.href("/"), "/fr");
    assert_eq!(
        fr.alternates("/").last(),
        Some(&("x-default", "/".to_string()))
    );
    assert_eq!(fr.alternates("/").len(), 3, "every locale, then x-default");
}

/// Runs one request whose handler answers `status` with `location`.
fn redirected(
    app: &App<Hooked, Hooks>,
    mut request: Request,
    status: u16,
    location: &str,
) -> String {
    let mut state = RequestState::new();
    let response = app.run(&mut request, &mut state, |_, _| {
        Ok(http::Response::builder()
            .status(status)
            .header("location", location)
            .body(Vec::new().into())
            .expect("a response"))
    });
    response.headers()["location"]
        .to_str()
        .expect("ascii")
        .to_string()
}

#[test]
fn a_handlers_redirect_to_a_bare_path_keeps_the_locale_with_no_extra_hop() {
    let app = routed_with(NegotiatorConfig::default().keep_unprefixed("/admin"));
    let post =
        |uri: &str, headers: &[(&str, &str)]| with_method(get(uri, headers), http::Method::POST);
    // A form posted under a segment: the 303 lands in the same locale.
    assert_eq!(
        redirected(&app, post("/fr/users", &[]), 303, "/users/7"),
        "/fr/users/7"
    );
    assert_eq!(
        redirected(&app, post("/fr/users", &[]), 303, "/?saved=1"),
        "/fr?saved=1"
    );
    // A form posted to the bare path: the locale the redirect would pick.
    let r = redirected(
        &app,
        post("/users", &[("cookie", "locale=fr")]),
        302,
        "/users/7#top",
    );
    assert_eq!(r, "/fr/users/7#top");
    let r = redirected(
        &app,
        get("/en/account", &[]),
        307,
        "/account/signin?next=%2Fen%2Fx",
    );
    assert_eq!(r, "/en/account/signin?next=%2Fen%2Fx");
    // What keeps no segment stays as it is.
    for kept in [
        "/admin/users",
        "/api/posts",
        "/files/report.pdf",
        "/en/about",
        "https://example.com/about",
        "//example.com/about",
        "edit",
    ] {
        assert_eq!(
            redirected(&app, post("/fr/users", &[]), 303, kept),
            kept,
            "{kept}"
        );
    }
    // Only a redirect: a `201 Created` names a resource, not a page.
    assert_eq!(
        redirected(&app, post("/fr/users", &[]), 201, "/users/7"),
        "/users/7"
    );
    // Without `paths`, a bare path is the page.
    let app = hooked();
    assert_eq!(
        redirected(&app, post("/users", &[]), 303, "/users/7"),
        "/users/7"
    );
}

#[test]
fn href_leaves_alone_a_path_that_keeps_no_segment() {
    // The admin's path, kept as a generated project keeps it, beside the
    // default `/api`.
    let app = routed_with(NegotiatorConfig::default().keep_unprefixed("/admin"));
    let mut request = get("/fr/about", &[]);
    let mut state = RequestState::new();
    app.run(&mut request, &mut state, |_, state| {
        let fr = state.get::<PathLocale>().expect("the hook wrote it");
        for kept in [
            "/admin",
            "/admin/users?page=2",
            "/api/posts",
            "/robots.txt",
            "/assets/app.css?v=3",
            "/en/about",
            "/FR/about",
            "https://example.com/about",
            "mailto:team@example.com",
            "//cdn.example.com/x",
            "#team",
            "?page=2",
        ] {
            assert_eq!(fr.href(kept), kept, "{kept}");
        }
        assert_eq!(fr.href("/administration"), "/fr/administration");
        assert_eq!(fr.href("/about?tab=2#team"), "/fr/about?tab=2#team");
        assert_eq!(fr.href("/?page=2"), "/fr?page=2");
        assert_eq!(fr.href("/v1.2/docs"), "/fr/v1.2/docs");
        assert_eq!(fr.href("/docs/a:b"), "/fr/docs/a:b");
        Ok(http::Response::new(Vec::new().into()))
    });
}

#[test]
fn a_kept_prefix_with_a_slash_and_the_default_are_accepted() {
    let config = NegotiatorConfig {
        unprefixed: vec!["/".into(), "/admin/".into()],
        ..NegotiatorConfig::default()
    };
    assert!(config.check().is_ok());
    assert_eq!(NegotiatorConfig::default().unprefixed, ["/api"]);
    assert!(!NegotiatorConfig::default().paths, "off by default");
    let built = AppBuilder::new()
        .plugin_hooking(I18nHook::<Locale>::new(
            NegotiatorConfig {
                unprefixed: vec!["api".into()],
                ..NegotiatorConfig::default()
            }
            .with_paths(true),
        ))
        .build();
    assert!(built.is_err(), "a prefix with no `/` was accepted");
}

/// The templates `pages!("src/pages", localized)` emits as
/// `LOCALIZED_TEMPLATES`, for a tree with a page under `/api`.
const LOCALIZED_TEMPLATES: &[&str] = &["/", "/about", "/api/docs/{*rest}"];

fn start_error(config: NegotiatorConfig) -> Option<String> {
    match AppBuilder::new()
        .plugin_hooking(I18nHook::<Locale>::new(config))
        .build()
    {
        Ok(_) => None,
        Err(error) => Some(error.to_string()),
    }
}

#[test]
fn a_kept_prefix_that_covers_a_localized_page_stops_the_start_with_help() {
    // The default `unprefixed` is `/api`, and a localized page lives there.
    let refused = start_error(
        NegotiatorConfig::default()
            .with_paths(true)
            .with_localized(LOCALIZED_TEMPLATES),
    )
    .expect("the contradiction was accepted");
    assert!(refused.contains(r#"unprefixed names "/api""#), "{refused}");
    assert!(refused.contains("`/api/docs/{*rest}`"), "{refused}");
    assert!(
        refused.contains("\nhelp: add `pub const LOCALIZED: bool = false;`"),
        "{refused}"
    );

    // A prefix from code, as a module mount adds it, counts the same.
    let refused = start_error(
        NegotiatorConfig {
            unprefixed: Vec::new(),
            ..NegotiatorConfig::default()
        }
        .with_paths(true)
        .with_localized(LOCALIZED_TEMPLATES)
        .keep_unprefixed("/about"),
    )
    .expect("a mount over a page was accepted");
    assert!(refused.contains("`/about`"), "{refused}");
}

#[test]
fn a_kept_prefix_beside_the_localized_pages_starts() {
    let config = NegotiatorConfig {
        unprefixed: vec!["/api".into(), "/abo".into(), "/about-us".into()],
        ..NegotiatorConfig::default()
    }
    .with_paths(true)
    .with_localized(&["/", "/about", "/apis"])
    .with_localized(&["/about"]);
    assert_eq!(config.localized, ["/", "/about", "/apis"], "no duplicate");
    assert_eq!(start_error(config), None);
}

#[test]
fn a_kept_prefix_inside_a_parameter_covers_that_page() {
    // `/users/7` keeps no segment, and `/users/{id}` answers it.
    let config = NegotiatorConfig {
        unprefixed: vec!["/users/7".into()],
        ..NegotiatorConfig::default()
    }
    .with_paths(true)
    .with_localized(&["/users/{id}"]);
    let refused = config.check().expect_err("a covered page");
    assert!(refused.contains("`/users/{id}`"), "{refused}");
    // `/` keeps every path out of the segment.
    let config = NegotiatorConfig {
        unprefixed: vec!["/".into()],
        ..NegotiatorConfig::default()
    }
    .with_paths(true)
    .with_localized(&["/"]);
    assert!(config.check().is_err());
}

#[test]
fn a_page_that_opted_out_keeps_its_one_url_with_no_redirect() {
    // As `pages!("src/pages", localized)` emits them: `healthz.rs` and
    // `users/me.rs` say `LOCALIZED = false`, `users/[id].rs` does not.
    let app = routed_with(
        NegotiatorConfig::default()
            .with_localized(&["/", "/about", "/users/{id}", "/docs/{*rest}"])
            .with_unlocalized(&["/healthz", "/users/me", "/status/{code}"]),
    );
    for kept in ["/healthz", "/users/me", "/status/503", "/healthz/"] {
        let r = run_routed(&app, get(kept, &[]));
        assert_eq!(r.status(), 200, "{kept} was redirected");
    }
    // The localized routes beside them still redirect, the more specific
    // route winning as it does in the router.
    for localized in ["/about", "/users/7", "/healthz/more", "/docs/a/b"] {
        let r = run_routed(&app, get(localized, &[]));
        assert_eq!(r.status(), 307, "{localized} was not redirected");
    }
    // `href` gives the opted-out page its one URL too.
    let mut request = get("/fr/about", &[]);
    let mut state = RequestState::new();
    app.run(&mut request, &mut state, |_request, state| {
        let fr = state.get::<PathLocale>().expect("a path locale");
        assert_eq!(fr.href("/healthz"), "/healthz");
        assert_eq!(fr.href("/users/me"), "/users/me");
        assert_eq!(fr.href("/users/7"), "/fr/users/7");
        Ok(http::Response::new(Vec::new().into()))
    });
}

#[test]
fn a_specific_localized_page_wins_over_an_opted_out_pattern() {
    let app = routed_with(
        NegotiatorConfig::default()
            .with_localized(&["/users/me"])
            .with_unlocalized(&["/users/{id}"]),
    );
    assert_eq!(run_routed(&app, get("/users/me", &[])).status(), 307);
    assert_eq!(run_routed(&app, get("/users/7", &[])).status(), 200);
}

#[test]
fn localized_routes_without_paths_stop_the_start() {
    let refused = start_error(NegotiatorConfig::default().with_localized(&["/about"]))
        .expect("helpers with a segment nothing answers");
    assert!(refused.contains("paths is off"), "{refused}");
    assert!(refused.contains("\nhelp: set `paths = true`"), "{refused}");
    // Without the word, nothing changes: no list, no check.
    assert_eq!(start_error(NegotiatorConfig::default()), None);
}

#[test]
fn a_kept_prefix_from_code_survives_a_setting_that_names_none() {
    // As a generated project registers it: the file's list, then the routes
    // other modules own, read from their module files.
    let app = routed_with(
        NegotiatorConfig {
            unprefixed: Vec::new(),
            ..NegotiatorConfig::default()
        }
        .keep_unprefixed("/uploads")
        .keep_unprefixed("/uploads"),
    );
    let r = run_routed(&app, get("/uploads/abc?token=x", &[]));
    assert_eq!(r.status(), 200);
    assert_eq!(body(r), "/uploads/abc?token=x en Default -");
    assert_eq!(run_routed(&app, get("/about", &[])).status(), 307);
    let config = NegotiatorConfig::default()
        .keep_unprefixed("/admin")
        .keep_unprefixed("/api");
    assert_eq!(config.unprefixed, ["/api", "/admin"], "no duplicate");
}

#[test]
fn a_socket_or_a_stream_is_never_redirected_wherever_it_is() {
    let app = routed();
    for headers in [
        &[("upgrade", "websocket"), ("connection", "upgrade")][..],
        &[("accept", "text/event-stream")][..],
        &[("accept", "text/html, Text/Event-Stream;q=0.9")][..],
    ] {
        let r = run_routed(&app, get("/live/feed?topics=a/*", headers));
        assert_eq!(r.status(), 200, "{headers:?}");
        assert_eq!(body(r), "/live/feed?topics=a/* en Default -");
    }
    // A plain GET to the same path still gets its segment.
    let r = run_routed(&app, get("/live/feed", &[("accept", "text/html")]));
    assert_eq!(r.headers()["location"], "/en/live/feed");
}

#[test]
fn a_page_reads_the_negotiated_locale_from_the_context() {
    let app: App<Hooked, Hooks> = AppBuilder::new()
        .plugin_hooking(I18nHook::<Locale>::new(NegotiatorConfig::default()))
        .build()
        .expect("an application");
    // No request: the default locale.
    let cx = app.context();
    let negotiated: &Negotiated<Locale> = cx.get();
    assert_eq!(negotiated.locale, Locale::En);
    assert_eq!(negotiated.source, Source::Default);

    // A request: what the hook chose, as `src/app.rs` builds the context.
    let mut request = get("/cart", &[("accept-language", "fr")]);
    let mut state = RequestState::new();
    let mut seen = None;
    app.run(&mut request, &mut state, |request, state| {
        let cx = app.context_for(request, state);
        let negotiated: &Negotiated<Locale> = cx.get();
        seen = Some(*negotiated);
        Ok(http::Response::new(Vec::new().into()))
    });
    let seen = seen.expect("the handler ran");
    assert_eq!(seen.locale, Locale::Fr);
    assert_eq!(seen.source, Source::AcceptLanguage);

    // With the hook off, the provider negotiates itself.
    let cx = app.context_for(&get("/", &[("cookie", "locale=fr")]), &RequestState::new());
    let negotiated: &Negotiated<Locale> = cx.get();
    assert_eq!(negotiated.source, Source::Cookie);
}
