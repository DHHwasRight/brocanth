//! Live reload beside the security headers: the default policy runs the
//! script and lets it open the stream, with no nonce and no hash.

use brocanth::plugin_api::Plugin;
use brocanth::plugin_app::{App, AppBuilder};
use brocanth::plugin_body::Body;
use brocanth::plugin_context::Base;
use brocanth::plugin_hooks::{HandlerError, HookFamilies, Request, RequestState, Response};
use brocanth_debug::{LiveReload, ReloadConfig, SCRIPT_PATH};
use brocanth_middleware::{SecurityHeaders, SecurityHeadersConfig};

fn page(_rq: &mut Request, _st: &mut RequestState) -> Result<Response, HandlerError> {
    let mut response = Response::new(Body::from(
        "<!doctype html><title>t</title><body><p>hi</p></body>",
    ));
    response.headers_mut().insert(
        http::header::CONTENT_TYPE,
        http::HeaderValue::from_static("text/html; charset=utf-8"),
    );
    Ok(response)
}

/// An application with the security headers and live reload. A macro,
/// because the application's type names its hook families.
macro_rules! app {
    ($environment:expr) => {
        AppBuilder::new()
            .plugin_hooking(SecurityHeaders::new(SecurityHeadersConfig::default()))
            .plugin_hooking(LiveReload::new(
                ReloadConfig::default().environment($environment),
            ))
            .build()
            .expect("an application")
    };
}

fn get<H: HookFamilies>(app: &App<Base, H>, path: &str) -> Response {
    let mut request = http::Request::builder()
        .uri(path)
        .body(Vec::new())
        .expect("a request");
    app.run(&mut request, &mut RequestState::new(), page)
}

/// The directive `name` of the enforced policy, split into its sources.
fn sources(response: &Response, name: &str) -> Vec<String> {
    let csp = response.headers()["content-security-policy"]
        .to_str()
        .expect("ascii");
    csp.split(';')
        .map(str::trim)
        .find_map(|d| d.strip_prefix(name).map(str::to_string))
        .unwrap_or_else(|| panic!("no {name} in {csp}"))
        .split_whitespace()
        .map(str::to_string)
        .collect()
}

#[test]
fn development_adds_one_same_origin_script_that_the_default_policy_runs() {
    let app = app!("development");
    let response = get(&app, "/");
    let script_src = sources(&response, "script-src");
    let connect_src = sources(&response, "connect-src");
    assert!(script_src.contains(&"'self'".to_string()), "{script_src:?}");
    assert!(!script_src.contains(&"'unsafe-inline'".to_string()));
    assert_eq!(connect_src, ["'self'"]);
    let body =
        String::from_utf8(response.into_body().into_buffered().expect("bytes")).expect("utf-8");
    assert_eq!(body.matches("<script").count(), 1, "{body}");
    assert!(
        body.contains(&format!("<script src=\"{SCRIPT_PATH}\" data-boot=")),
        "a file, not inline code: {body}"
    );
    // The file itself goes out as JavaScript, so `nosniff` lets it run.
    let script = get(&app, SCRIPT_PATH);
    assert_eq!(script.status(), 200);
    assert_eq!(
        script.headers()[http::header::CONTENT_TYPE],
        "text/javascript; charset=utf-8"
    );
}

#[test]
fn production_adds_no_script_and_answers_no_reload_path() {
    let app = app!("production");
    let body = String::from_utf8(get(&app, "/").into_body().into_buffered().expect("bytes"))
        .expect("utf-8");
    assert!(!body.contains("<script"), "{body}");
    assert!(app
        .pipeline()
        .hook_names()
        .request
        .iter()
        .all(|name| !name.starts_with("debug_reload")));
}
