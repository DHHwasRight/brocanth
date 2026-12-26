//! `assert_links_resolve` and `alternates`, through a served table.
//!
//! The table stands in for a project with per-language URLs: `/en` and
//! `/en/about` are pages, and `/about` answers what the i18n hook answers
//! for a path with no locale, a 307 to `/en/about`.

use brocanth::plugin_app::AppBuilder;
use brocanth::plugin_body::Body;
use brocanth::plugin_context::Base;
use brocanth::plugin_hooks::{HookFamilies, Response};
use brocanth::plugin_routes::{Handler, RouteCx};
use brocanth::routing::{Router, Verb};
use brocanth_test::TestClient;

fn page(body: &'static str) -> Handler<Base> {
    Box::new(move |_cx: &mut RouteCx<'_, Base>| {
        Ok(http::Response::builder()
            .header("content-type", "text/html; charset=utf-8")
            .body(Body::from(body.as_bytes().to_vec()))
            .expect("a response"))
    })
}

fn redirect(location: &'static str) -> Handler<Base> {
    Box::new(move |_cx: &mut RouteCx<'_, Base>| {
        let mut response = Response::new(Body::empty());
        *response.status_mut() = http::StatusCode::TEMPORARY_REDIRECT;
        response
            .headers_mut()
            .insert("location", http::HeaderValue::from_static(location));
        Ok(response)
    })
}

const HEAD: &str = r#"<html lang="en"><head>
<link rel="alternate" hreflang="en" href="/en/about">
<link rel="alternate" hreflang="fr" href="/fr/about">
<link rel="alternate" type="application/atom+xml" href="/feed.xml">
<link rel="alternate" hreflang="x-default" href="/about">
</head><body>"#;

fn client(home: &'static str) -> TestClient<Base, impl HookFamilies, Handler<Base>> {
    let mut routes = Router::<Handler<Base>>::builder();
    routes.route("/en", Verb::Get, page(home)).expect("a route");
    routes
        .route("/en/about", Verb::Get, page(HEAD))
        .expect("a route");
    routes
        .route("/fr/about", Verb::Get, page(HEAD))
        .expect("a route");
    routes
        .route("/feed.xml", Verb::Get, page("<feed/>"))
        .expect("a route");
    routes
        .route("/about", Verb::Get, redirect("/en/about"))
        .expect("a route");
    let app = AppBuilder::new().build().expect("an application");
    TestClient::serving(app, routes.build().expect("a table"))
}

#[test]
fn links_that_carry_the_locale_land_in_one_request() {
    client(
        r#"<a href="/en/about">About</a> <a href="/fr/about" hreflang="fr">fr</a>
        <link rel="alternate" type="application/atom+xml" href="/feed.xml">
        <link rel="alternate" hreflang="x-default" href="/about">
        <form method="post" action="/about"></form>"#,
    )
    .assert_links_resolve(&["/en"]);
}

#[test]
#[should_panic(expected = "`/en` links to `/about` (a href), which answers 307 to `/en/about`")]
fn a_bare_link_is_caught_because_it_costs_a_redirect() {
    client(r#"<a href="/en/about">About</a> <a href="/about">About again</a>"#)
        .assert_links_resolve(&["/en"]);
}

#[test]
#[should_panic(expected = "`/en` links to `/en/contact` (a href), which answers 404")]
fn a_link_to_nothing_is_caught() {
    client(r#"<a href="/en/contact">Contact</a>"#).assert_links_resolve(&["/en"]);
}

#[test]
fn the_alternates_are_the_hreflang_links_in_document_order() {
    let page = client("").get("/en/about");
    assert_eq!(
        page.alternates(),
        [
            ("en".to_string(), "/en/about".to_string()),
            ("fr".to_string(), "/fr/about".to_string()),
            ("x-default".to_string(), "/about".to_string()),
        ]
    );
}
