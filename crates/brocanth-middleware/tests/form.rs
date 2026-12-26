//! A form that a page draws, filled in with `brocanth_test::Form` and sent
//! through the CSRF check and the method override: the token comes from
//! the page and its cookie, as a browser sends them, and nobody types it.

use brocanth::plugin_api::Plugin;
use brocanth::plugin_app::AppBuilder;
use brocanth::plugin_body::Body;
use brocanth::plugin_context::Base;
use brocanth::plugin_hooks::{HookFamilies, Response};
use brocanth::plugin_routes::{Handler, RouteCx};
use brocanth::routing::{Router, Verb};
use brocanth_middleware::{Csrf, CsrfConfig, CsrfToken, MethodOverride, MethodOverrideConfig};
use brocanth_test::TestClient;

fn page() -> Handler<Base> {
    Box::new(|cx: &mut RouteCx<'_, Base>| {
        let field = cx
            .state()
            .get::<CsrfToken>()
            .expect("the CSRF hook ran")
            .hidden_field();
        let html = format!(
            r#"<form method="post" action="/posts/7">{field}
                 <input type="hidden" name="_method" value="delete">
                 <button>Delete</button>
               </form>
               <form method="post" action="/posts">{field}
                 <input name="title"><button>Create</button>
               </form>"#
        );
        Ok(answer(200, "text/html; charset=utf-8", html))
    })
}

fn said(what: &'static str) -> Handler<Base> {
    Box::new(move |cx: &mut RouteCx<'_, Base>| {
        let body = String::from_utf8_lossy(cx.request().body()).into_owned();
        Ok(answer(200, "text/plain", format!("{what}\n{body}")))
    })
}

fn answer(status: u16, kind: &str, body: String) -> Response {
    http::Response::builder()
        .status(status)
        .header("content-type", kind)
        .body(Body::from(body.into_bytes()))
        .expect("a response")
}

fn client() -> TestClient<Base, impl HookFamilies, Handler<Base>> {
    let app = AppBuilder::new()
        .plugin_hooking(MethodOverride::new(MethodOverrideConfig::default()))
        .plugin_hooking(Csrf::new(CsrfConfig::default().insecure()))
        .build()
        .expect("an application");
    let mut table = Router::builder();
    table.route("/", Verb::Get, page()).expect("a route");
    table
        .route("/posts", Verb::Post, said("created"))
        .expect("a route");
    table
        .route("/posts/7", Verb::Delete, said("deleted"))
        .expect("a route");
    TestClient::serving(app, table.build().expect("a table"))
}

#[test]
fn a_form_read_from_the_page_passes_the_csrf_check() {
    let client = client();
    let page = client.get("/");
    page.assert_ok();
    let created = client.send(page.form("Create").fill("title", "Hello").submit());
    created.assert_ok();
    assert!(
        created.text().starts_with("created\n_csrf_token="),
        "{}",
        created.text()
    );
}

#[test]
fn a_forged_token_or_a_lost_cookie_is_still_refused() {
    let client = client();
    let page = client.get("/");
    let forged = page.form("Create").set_hidden("_csrf_token", "00").submit();
    client.send(forged).assert_status(403);

    // The same form read from markup alone carries no cookie.
    let bare = brocanth_test::Form::from_page(&page.html(), "/", "Create").submit();
    client.send(bare).assert_status(403);
}

#[test]
fn a_method_field_turns_the_post_into_the_verb_it_names() {
    let client = client();
    let form = client.get("/").form("Delete");
    assert_eq!(form.method(), Verb::Post);
    assert_eq!(form.method_override(), Some("delete"));
    client
        .send(form.submit())
        .assert_ok()
        .assert_contains("deleted");
}
