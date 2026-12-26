//! A form on a page, filled in and sent through the application: the
//! action, the hidden fields, the defaults and the button come from the
//! page, and the handler sees what a browser would have sent.
//!
//! The CSRF check and the method override are the middleware's, and their
//! tests with this form are in `brocanth-middleware/tests/form.rs`.

use std::panic::{catch_unwind, AssertUnwindSafe};

use brocanth::plugin_app::AppBuilder;
use brocanth::plugin_body::Body;
use brocanth::plugin_context::Base;
use brocanth::plugin_hooks::{HookFamilies, Response};
use brocanth::plugin_routes::{Handler, RouteCx};
use brocanth::routing::{Router, Verb};
use brocanth_test::{Form, Html, TestClient};

const EDIT: &str = r#"<!DOCTYPE html><html><body>
<form method="get" action="/search" role="search"><input name="q"><button>Search</button></form>
<form id="post" method="post" action="/posts/7">
  <input type="hidden" name="id" value="7">
  <label>Title <input name="title" value="Old &amp; tired"></label>
  <textarea name="body">
First line</textarea>
  <input type="checkbox" name="published" checked>
  <input type="checkbox" name="pinned" value="yes">
  <input type="radio" name="tone" value="plain">
  <input type="radio" name="tone" value="warm" checked>
  <select name="lang"><option value="en">English</option><option value="fr" selected>French</option></select>
  <select name="size"><option disabled>Pick one</option><option>Small</option><option>Large</option></select>
  <select name="tags" multiple><option value="a" selected>A</option><option value="b">B</option></select>
  <input name="slug" value="old-and-tired" readonly>
  <input name="locked" value="no" disabled>
  <button type="reset">Reset</button>
  <button name="then" value="save">Save</button>
  <button name="then" value="draft">Save as draft</button>
  <button name="then" value="gone" disabled>Archive</button>
</form>
<form method="post" action="/upload" enctype="multipart/form-data">
  <input type="hidden" name="folder" value="docs">
  <input type="file" name="file">
  <button>Upload</button>
</form>
<form method="post" action="/create"><input name="title"><button>Create</button></form>
<form method="post" action="/move"><input name="title"><button>Move</button></form>
</body></html>"#;

fn html(status: u16, body: String) -> Response {
    http::Response::builder()
        .status(status)
        .header("content-type", "text/html; charset=utf-8")
        .header("set-cookie", "visit=v1; Path=/")
        .body(Body::from(body.into_bytes()))
        .expect("a response")
}

fn page() -> Handler<Base> {
    Box::new(|_cx: &mut RouteCx<'_, Base>| Ok(html(200, EDIT.to_string())))
}

/// What arrived: the verb, the path and query, the content type, the
/// cookies and the body, one per line.
fn echo() -> Handler<Base> {
    Box::new(|cx: &mut RouteCx<'_, Base>| {
        let request = cx.request();
        let header = |name: &str| {
            request
                .headers()
                .get(name)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("-")
                .to_string()
        };
        let text = format!(
            "{} {}\n{}\n{}\n{}",
            request.method(),
            request.uri(),
            header("content-type"),
            header("cookie"),
            String::from_utf8_lossy(request.body())
        );
        Ok(http::Response::builder()
            .status(200)
            .header("content-type", "text/plain")
            .body(Body::from(text.into_bytes()))
            .expect("a response"))
    })
}

fn redirect(status: u16, to: &'static str) -> Handler<Base> {
    Box::new(move |_cx: &mut RouteCx<'_, Base>| {
        Ok(http::Response::builder()
            .status(status)
            .header("location", to)
            .body(Body::from(Vec::new()))
            .expect("a response"))
    })
}

fn client() -> TestClient<Base, impl HookFamilies, Handler<Base>> {
    let app = AppBuilder::new().build().expect("an application");
    let mut table = Router::builder();
    table
        .route("/posts/7/edit", Verb::Get, page())
        .expect("a route");
    table
        .route("/posts/7", Verb::Post, echo())
        .expect("a route");
    table.route("/search", Verb::Get, echo()).expect("a route");
    table.route("/upload", Verb::Post, echo()).expect("a route");
    table.route("/echo", Verb::Get, echo()).expect("a route");
    table.route("/echo", Verb::Post, echo()).expect("a route");
    table
        .route("/create", Verb::Post, redirect(303, "/echo"))
        .expect("a route");
    table
        .route("/move", Verb::Post, redirect(307, "/echo"))
        .expect("a route");
    TestClient::serving(app, table.build().expect("a table"))
}

/// The lines [`echo`] wrote.
fn arrived(text: &str) -> Vec<&str> {
    text.splitn(4, '\n').collect()
}

/// What a panic said.
fn panic_of(f: impl FnOnce()) -> String {
    let caught = catch_unwind(AssertUnwindSafe(f)).expect_err("it panics");
    caught
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| caught.downcast_ref::<&str>().map(|s| (*s).to_string()))
        .unwrap_or_default()
}

#[test]
fn the_defaults_the_page_drew_are_what_the_form_sends() {
    let form = client().get("/posts/7/edit").form("post");
    assert_eq!(form.action(), "/posts/7");
    assert_eq!(form.method(), Verb::Post);
    assert_eq!(form.enctype(), "application/x-www-form-urlencoded");
    let sent: Vec<(String, String)> = form.values();
    let sent: Vec<(&str, &str)> = sent.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    assert_eq!(
        sent,
        [
            ("id", "7"),
            ("title", "Old & tired"),
            ("body", "First line"),
            // A checked box with no value sends `on`; the unchecked one
            // sends nothing.
            ("published", "on"),
            ("tone", "warm"),
            ("lang", "fr"),
            // No option marked, so the first one that is not disabled; an
            // option with no value sends its text.
            ("size", "Small"),
            ("tags", "a"),
            ("slug", "old-and-tired"),
            // `locked` is disabled, and a browser does not send it.
        ]
    );
}

#[test]
fn a_filled_in_form_reaches_the_handler_urlencoded_with_the_default_button() {
    let client = client();
    let request = client
        .get("/posts/7/edit")
        .form("post")
        .fill("title", "New & shiny")
        .uncheck("published")
        .check("pinned")
        .select("tone", "plain")
        .select("lang", "English")
        .select("tags", "b")
        .unselect("tags", "a")
        .submit();
    let answer = client.send(request);
    answer.assert_ok();
    let lines = arrived(answer.text());
    assert_eq!(lines[0], "POST /posts/7");
    assert_eq!(lines[1], "application/x-www-form-urlencoded");
    assert_eq!(
        lines[3],
        "id=7&title=New+%26+shiny&body=First+line&pinned=yes&tone=plain&lang=en\
         &size=Small&tags=b&slug=old-and-tired&then=save"
    );
}

#[test]
fn the_button_pressed_sends_its_own_name_and_value() {
    let client = client();
    let form = client.get("/posts/7/edit").form("Save as draft");
    let answer = client.send(form.submit_with("Save as draft"));
    assert!(answer.text().ends_with("&then=draft"), "{}", answer.text());
    // A button with no name sends nothing of its own.
    let searched = client.send(
        client
            .get("/posts/7/edit")
            .form("Search")
            .fill("q", "a b")
            .submit(),
    );
    assert_eq!(arrived(searched.text())[0], "GET /search?q=a+b");
}

#[test]
fn a_file_goes_up_as_multipart_with_its_name_type_and_bytes() {
    let client = client();
    let request = client
        .get("/posts/7/edit")
        .form("/upload")
        .attach(
            "file",
            "notes.txt",
            b"hello\r\nworld".to_vec(),
            "text/plain",
        )
        .submit();
    let answer = client.send(request);
    let lines = arrived(answer.text());
    let boundary = lines[1]
        .strip_prefix("multipart/form-data; boundary=")
        .expect("a multipart content type");
    assert_eq!(
        lines[3],
        format!(
            "--{boundary}\r\n\
             Content-Disposition: form-data; name=\"folder\"\r\n\r\n\
             docs\r\n\
             --{boundary}\r\n\
             Content-Disposition: form-data; name=\"file\"; filename=\"notes.txt\"\r\n\
             Content-Type: text/plain\r\n\r\n\
             hello\r\nworld\r\n\
             --{boundary}--\r\n"
        )
    );
}

#[test]
fn the_form_sends_back_the_cookies_its_page_set() {
    let client = client();
    let answer = client.send(client.get("/posts/7/edit").form("post").submit());
    assert_eq!(arrived(answer.text())[2], "visit=v1");
}

#[test]
fn a_303_after_a_post_is_followed_with_a_get_and_a_307_keeps_the_post() {
    let client = client();
    let page = client.get("/posts/7/edit");

    let created = client.send(page.form("Create").fill("title", "Hi").submit().following());
    created.assert_ok();
    assert_eq!(created.redirect_chain(), ["/echo"]);
    assert_eq!(created.url(), "/echo");
    let lines = arrived(created.text());
    assert_eq!(lines[0], "GET /echo");
    assert_eq!(lines[3], "", "a 303 drops the body");

    let moved = client.send(page.form("Move").fill("title", "Hi").submit().following());
    let lines = arrived(moved.text());
    assert_eq!(lines[0], "POST /echo");
    assert_eq!(lines[3], "title=Hi", "a 307 keeps the verb and the body");
}

#[test]
fn an_unknown_field_is_an_error_that_lists_the_fields() {
    let form = client().get("/posts/7/edit").form("post");
    let said = panic_of(|| {
        let _ = form.fill("titel", "x");
    });
    assert!(said.contains("no field `titel`"), "{said}");
    assert!(said.contains("title (text)"), "{said}");
    assert!(said.contains("locked (text, disabled)"), "{said}");
    assert!(said.contains("\nhelp: "), "{said}");
}

#[test]
fn a_field_a_person_cannot_type_into_is_refused_with_what_to_call() {
    let form = client().get("/posts/7/edit").form("post");
    for (name, says) in [
        ("locked", "is disabled"),
        ("slug", "is read-only"),
        ("id", "set_hidden"),
        ("published", "check(name)"),
        ("lang", "select(name, option)"),
    ] {
        let said = panic_of(|| {
            let _ = form.clone().fill(name, "x");
        });
        assert!(said.contains(says), "{name}: {said}");
        assert!(said.contains("help: "), "{name}: {said}");
    }
    let said = panic_of(|| {
        let _ = form.submit_with("Archive");
    });
    assert!(said.contains("is disabled"), "{said}");
    // A hidden field can be forged, on purpose.
    let forged = form.set_hidden("id", "8");
    assert_eq!(forged.value("id").as_deref(), Some("8"));
}

#[test]
fn a_missing_or_ambiguous_form_lists_the_forms_that_are_there() {
    let page = Html::new(EDIT);
    let missing = Form::try_from_page(&page, "/posts/7/edit", "Delete").expect_err("no such form");
    let said = missing.to_string();
    assert!(said.contains("POST /posts/7  id=\"post\""), "{said}");
    assert!(said.contains("\"Save as draft\""), "{said}");
    assert!(said.contains("\nhelp: "), "{said}");

    let twice = Html::new(
        r#"<form method="post" action="/a"><button>Delete</button></form>
           <form method="post" action="/b"><button>Delete</button></form>"#,
    );
    let said = Form::try_from_page(&twice, "/", "Delete")
        .expect_err("two forms")
        .to_string();
    assert!(
        said.contains("2 forms on `/` match `Delete` by button"),
        "{said}"
    );
    // The action tells them apart.
    assert_eq!(Form::from_page(&twice, "/", "/b").action(), "/b");
}
