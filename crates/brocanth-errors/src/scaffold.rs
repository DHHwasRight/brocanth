//! `errors`, as a choice on the `brocanth create` menu.
//!
//! What a project gets:
//!
//! - `src/plugins/errors/mod.rs`: `catching` and `caught`, which turn a
//!   page's failure into the nearest error page, and the tests.
//! - `src/pages/not-found.rsx` and `src/pages/error.rsx`, with `rsx`.
//! - [`Errors`](crate::Errors), registered with its setting. It publishes
//!   the reporters and reports a hook's failure.
//! - The `errors` word in `pages!("src/pages", errors)` and the 404 arm of
//!   `dispatch` in `src/app.rs`. The generator writes both, because both
//!   files are its own (`crates/brocanth-cli/src/commands/create.rs`).
//!
//! Compiled only under the `scaffold` feature.

use brocanth_scaffold::snippet::{configurable_hooking, Hooking};
use brocanth_scaffold::{
    AgentsSection, Category, Contribution, Dep, Hook, Manifest, Module, Project, Scaffold, Setting,
    Slot, Upgrade,
};

/// HTML error pages, a development page with the cause, and reporters.
pub struct ErrorPages;

impl Module for ErrorPages {
    fn manifest(&self) -> Manifest {
        Manifest::new(
            "errors",
            "HTML 404 and 500 pages in your layouts, the cause in a debug build, a reporter hook",
        )
        // 2: a report carries the route pattern, the request id and, for a
        // panic, the method; it is built with `Report::new`.
        // 3: with `i18n-routing`, the error pages link home through the
        // route helper, in the request's locale (docs/i18n-urls.md, phase 4).
        .revision(3)
        // No manual step: an unedited `src/plugins/errors/mod.rs` is
        // rewritten by `brocanth upgrade`, and an edited one gets its diff.
        // Code of the project's own that builds a `Report` literal is a
        // compile error (`Report` is `#[non_exhaustive]`): an API change,
        // which docs/module-versions.md leaves to the changelog.
        .upgrade(Upgrade::to(
            2,
            "a report carries the route pattern and the request id, and a panic's report the method",
        ))
        .upgrade(Upgrade::to(
            3,
            "with `i18n-routing`, the error pages take `locale` and link home with `routes::root::path(locale)`",
        ))
        .contributes::<AgentsSection>(
            Contribution::new("errors", "how an error page is shown and reported"),
            true,
        )
        .category(Category::Renderer)
        .category(Category::Middleware)
        .adapts_to(
            "rsx",
            "writes `not-found.rsx` and `error.rsx`, rendered inside the layouts",
        )
        .adapts_to(
            "i18n-routing",
            "its tests ask for paths under the `/en` segment, which the redirect leaves alone, \
             and the error pages link home in the request's locale",
        )
        // The name the plugin registers its error hook under. On: a hook's
        // failure is a 5xx a reporter must hear about.
        .hook(
            "report",
            "tell the reporters about a hook's failure",
            Hook::on(),
        )
        // The 404 arm needs the page table; `rsx` writes the layouts the
        // error pages sit in.
        .after("rsx")
        .asked_in("pages", "HTML pages for a missing page and a failure")
        .krate(Dep::brocanth("brocanth-errors").feature_with("config", "config"))
        .absent(
            "errors",
            "a missing page answers a plain `Not Found`, a failure a plain `Internal Server Error`",
        )
    }

    fn contribute(&self, project: &Project, s: &mut Scaffold) {
        s.file("src/plugins/errors/mod.rs", plugin_rs(project));
        s.at(Slot::PluginsMod).once("pub mod errors;");
        // The names `pages!(.., errors)` expands to, from the one place a
        // page imports everything else.
        // `Caught` only with `rsx`: only an `.rsx` error page names it.
        let caught = if project.has("rsx") { ", Caught" } else { "" };
        s.at(Slot::PagesItems)
            .block(PAGES_ITEMS.replace("@CAUGHT@", caught));
        if project.has("rsx") {
            s.file(
                "src/pages/not-found.rsx",
                localized_home(project, NOT_FOUND_RSX),
            );
            s.file("src/pages/error.rsx", localized_home(project, ERROR_RSX));
        }

        // A flag works in every project; a config file is one more place.
        let turn = "with `--errors.details=false`";
        configurable_hooking(
            s,
            project,
            Hooking {
                key: "errors",
                section: "errors",
                ty: "brocanth_errors::Errors",
                config_ty: "brocanth_errors::ErrorsConfig",
                prelude: PRELUDE.replace("@TURN@", turn),
                adjust: None,
            },
            vec![Setting::bool(
                "details",
                true,
                "Show the cause of a 500 in a debug build. A release build never shows it.",
            )
            .note("Turn it off to see error.rsx while you design it.")],
        );

        let mut agents = AGENTS.to_string();
        if project.has("rsx") {
            agents.push_str(AGENTS_RSX);
        }
        s.at(Slot::AgentsSections).block(agents);
    }
}

fn plugin_rs(project: &Project) -> String {
    // The starter's `/users/{id}` page parses its parameter, so `/users/x`
    // is a real 500 to test with. With `rsx` the 404 is the layout's page.
    let marker = if project.has("rsx") {
        "Page not found"
    } else {
        "<h1>Not Found</h1>"
    };
    // With `i18n-routing` a path without a locale segment is a redirect,
    // so the tests ask under one.
    let under = if project.has("i18n-routing") {
        "/en"
    } else {
        ""
    };
    PLUGIN_RS
        .replace("@NOT_FOUND@", marker)
        .replace("@UNDER@", under)
}

const PAGES_ITEMS: &str = "/// What `pages!(\"src/pages\", errors)` expands to: every page goes \
through\n/// `catching`, and a failure through `caught`. See `src/plugins/errors/mod.rs`.\n\
pub use crate::plugins::errors::{catching, caught, caught_panic@CAUGHT@, ErrorPage};\n";

const PLUGIN_RS: &str = r#"//! Written by `brocanth`. What a failure becomes.
//!
//! `pages!("src/pages", errors)` wraps every page in [`catching`]. A page
//! that returns an error reaches [`caught`] with the error pages nearest its
//! file: `not-found.rsx` for a 404, `error.rsx` for the rest, each inside
//! the layouts above it. A path no route matched reaches it too, through
//! `pages::not_found`, which `src/app.rs` calls.
//!
//! A 5xx is logged and told to every reporter. A debug build shows the
//! cause on a page of its own; a release build never does.
//!
//! A panic reaches [`caught_panic`] through `pages::panicked`, which
//! `src/app.rs` calls with a context from [`panic_context`]: no request
//! state, because the panic may have left it half-written.
//!
//! A reporter hears the method, the path, the route pattern and the
//! request id. Never the query, a cookie or another header.

use std::sync::{Arc, OnceLock};

use brocanth::plugin_context::Context;
use brocanth::plugin_hooks::Request;
use brocanth::routing::{Params, Verb};
use brocanth_errors::{Origin, Report, Reporters};

use crate::pages::{Ctx, Error, Handler, Response};

pub use brocanth_errors::Caught;

/// An error page: `not-found.rsx` or `error.rsx`, inside its layouts.
/// `pages!` writes one function per file.
pub type ErrorPage = fn(&mut Ctx, &Caught) -> Result<Response, Error>;

/// A page whose failure goes to [`caught`], with the error pages nearest
/// its file. `pages!` wraps every page in it.
pub fn catching(
    handler: Handler,
    not_found: Option<ErrorPage>,
    failed: Option<ErrorPage>,
) -> Handler {
    // Shared, because the future a request gets must not borrow the table.
    let handler = Arc::new(handler);
    Box::new(move |ctx| {
        let handler = Arc::clone(&handler);
        Box::pin(async move {
            let answered = (handler.as_ref())(&mut *ctx).await;
            match answered {
                Ok(response) => Ok(response),
                Err(error) => caught(ctx, error, not_found, failed),
            }
        })
    })
}

/// What a failure becomes.
///
/// An error that names its own `content-type` is for a program, and so is
/// a client that does not read HTML: both keep the plain answer, which
/// `Err` hands back to `src/app.rs`. Every other failure answers a page
/// with the error's status and headers.
pub fn caught(
    ctx: &mut Ctx,
    error: Error,
    not_found: Option<ErrorPage>,
    failed: Option<ErrorPage>,
) -> Result<Response, Error> {
    if error.status >= 500 {
        report(ctx, error.status, &error.message, Origin::Page);
    }
    if plain(ctx, &error) {
        return Err(error);
    }
    if error.status >= 500 {
        let (status, message) = (error.status, &error.message);
        crate::plugins::say!(error, "error {status}: {message}"; status, %message);
    }
    Ok(shown(ctx, error, not_found, failed))
}

/// The context the page for a panic gets: the verb, the path, the
/// `accept` and `x-request-id` headers of the request, and the providers
/// of the application.
///
/// Not the request state, and not a provider built from it. A panic can
/// stop a hook halfway through a write, and a page that read that state
/// would read something no hook finished (PLAN.md ADR 8).
pub fn panic_context(request: &Request, plugins: Context<crate::plugins::Installed>) -> Ctx {
    let verb = Verb::from_http(request.method()).unwrap_or(Verb::Get);
    let kept = ["accept", brocanth_errors::REQUEST_ID_HEADER]
        .into_iter()
        .filter_map(|name| {
            let value = request.headers().get(name)?.to_str().ok()?;
            Some((name.to_string(), value.to_string()))
        })
        .collect();
    Ctx::new(verb, request.uri().path(), Params::empty())
        .with_plugins(plugins)
        .sent("", Vec::new(), kept)
}

/// What a panic becomes: the nearest `error.rsx` with a 500.
///
/// The reporters hear the panic message with `Origin::Panic`, and what
/// the request line said. A client that does not read HTML gets the plain
/// 500. `src/app.rs` has logged the panic already.
pub fn caught_panic(ctx: &mut Ctx, message: &str, failed: Option<ErrorPage>) -> Response {
    report(ctx, 500, message, Origin::Panic);
    let error = Error::new(500, message);
    if plain(ctx, &error) {
        return Response::new(500, "Internal Server Error");
    }
    shown(ctx, error, None, failed)
}

/// Tells every reporter about a 5xx: the method, the path, the route
/// pattern and the request id, and no other part of the request.
fn report(ctx: &Ctx, status: u16, message: &str, origin: Origin) {
    if let Some(reporters) = ctx.provided::<Reporters, _>() {
        let method = ctx.verb.to_string();
        let request_id = ctx.header(brocanth_errors::REQUEST_ID_HEADER).unwrap_or("");
        reporters.report(
            &Report::new(status, message, origin)
                .method(&method)
                .path(&ctx.path)
                .route(route(&ctx.path))
                .request_id(request_id),
        );
    }
}

/// The route pattern of the page table that `path` matches: `/users/{id}`
/// for `/users/7`. Empty when none does. A tracker groups by it and sends
/// it in place of the path, which holds ids. The table is built once, at
/// the first failure.
fn route(path: &str) -> &'static str {
    static TABLE: OnceLock<Option<brocanth::routing::Router<Handler>>> = OnceLock::new();
    TABLE
        .get_or_init(|| crate::pages::router().ok())
        .as_ref()
        .and_then(|table| table.at(path))
        .map_or("", |found| found.template())
}

/// Whether the failure keeps the plain answer: an error that names its own
/// `content-type` is for a program, and so is a client that does not read
/// HTML.
fn plain(ctx: &Ctx, error: &Error) -> bool {
    let typed = error
        .headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("content-type"));
    typed || !brocanth_errors::accepts_html(ctx.header("accept"))
}

/// The page for a failure: the development page for a 5xx in a debug
/// build, else the nearest error page, else the plain page.
fn shown(
    ctx: &mut Ctx,
    error: Error,
    not_found: Option<ErrorPage>,
    failed: Option<ErrorPage>,
) -> Response {
    let caught = Caught::new(error.status, &error.message, &ctx.path);
    if error.status >= 500 {
        let reporters = ctx.provided::<Reporters, _>();
        // A release binary never shows the cause, whatever the setting.
        if cfg!(debug_assertions) && reporters.is_some_and(Reporters::details) {
            let method = ctx.verb.to_string();
            let page =
                brocanth_errors::development_page(&caught, &error.message, &method, ctx.headers());
            return answer(page, error);
        }
    }

    let page = if caught.is_not_found() {
        not_found
    } else {
        failed
    };
    let body = match page.map(|page| page(ctx, &caught)) {
        Some(Ok(rendered)) => rendered.body,
        Some(Err(broken)) => {
            // The error page failed too. The plain page cannot.
            let message = broken.message;
            crate::plugins::say!(error, "the error page failed: {message}"; %message);
            brocanth_errors::plain_page(&caught)
        }
        None => brocanth_errors::plain_page(&caught),
    };
    answer(body, error)
}

/// A page with the error's status, and the headers it carried: a
/// `www-authenticate` for a 401, a `retry-after` for a 429.
fn answer(body: String, error: Error) -> Response {
    let mut response = Response::new(error.status, body);
    response.headers = error.headers;
    response
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use brocanth::plugin_routes::BoxFuture;
    use brocanth::routing::{Router, Verb};
    use brocanth_errors::{Report, Reporter, Reporters};
    use brocanth_server::{Request, Response};

    use crate::pages::{Ctx, Error, Handler};

    /// A path no route answers, one whose page fails with a 500, and one
    /// whose page panics.
    const MISSING: &str = "@UNDER@/nowhere";
    const BROKEN: &str = "@UNDER@/users/x";
    const PANICS: &str = "@UNDER@/boom";

    fn body(response: &Response) -> String {
        let bytes = response.body.bytes().expect("a whole body");
        String::from_utf8(bytes.to_vec()).expect("utf-8")
    }

    #[tokio::test]
    async fn a_path_no_route_matches_answers_an_html_404() {
        let app = crate::app::build().expect("the application builds");
        let request = Request::new(Verb::Get, MISSING).with_header("accept", "text/html");
        let response = crate::app::handle(&app, request).await;
        assert_eq!(response.status, 404);
        let body = body(&response);
        assert!(body.contains("@NOT_FOUND@"), "{body}");
    }

    #[tokio::test]
    async fn a_client_that_reads_json_keeps_the_plain_answer() {
        let app = crate::app::build().expect("the application builds");
        let request = Request::new(Verb::Get, MISSING).with_header("accept", "application/json");
        let response = crate::app::handle(&app, request).await;
        assert_eq!(response.status, 404);
        assert_eq!(body(&response), "Not Found");
    }

    struct Heard(Arc<Mutex<Vec<String>>>);

    impl Reporter for Heard {
        fn report(&self, report: &Report<'_>) {
            if let Ok(mut heard) = self.0.lock() {
                heard.push(format!(
                    "{} {} {} {} [{}]",
                    report.status, report.method, report.path, report.route, report.request_id
                ));
            }
        }
    }

    #[tokio::test]
    async fn a_failure_is_reported_and_shows_its_cause_only_in_a_debug_build() {
        let app = crate::app::build().expect("the application builds");
        let heard = Arc::new(Mutex::new(Vec::new()));
        let cx = app.core.context();
        let reporters: &Reporters = cx.get();
        reporters.add(Heard(Arc::clone(&heard)));

        // `/users/{id}` parses its parameter, so this fails with a 500. The
        // reporter hears the path the page answered, the route it matched
        // and the request id.
        let request = Request::new(Verb::Get, BROKEN)
            .with_header("accept", "text/html")
            .with_header("x-request-id", "req-7");
        let response = crate::app::handle(&app, request).await;
        assert_eq!(response.status, 500);
        assert_eq!(
            *heard.lock().expect("lock"),
            ["500 GET /users/x /users/{id} [req-7]"]
        );
        let cause = "invalid digit found in string";
        assert_eq!(
            body(&response).contains(cause),
            cfg!(debug_assertions),
            "{}",
            body(&response)
        );
    }

    /// A page that panics. The generator writes none, so the test puts one
    /// in place of the table `pages::router` builds.
    fn boom(_ctx: &mut Ctx) -> BoxFuture<'_, Result<crate::pages::Response, Error>> {
        panic!("the page broke")
    }

    fn panicking() -> crate::app::App {
        let mut app = crate::app::build().expect("the application builds");
        let mut table = Router::builder();
        table
            .route("/boom", Verb::Get, Box::new(boom) as Handler)
            .expect("a route");
        app.router = table.build().expect("a table");
        app
    }

    struct Panics(Arc<Mutex<Vec<String>>>);

    impl Reporter for Panics {
        fn report(&self, report: &Report<'_>) {
            if let Ok(mut heard) = self.0.lock() {
                heard.push(format!(
                    "{:?} {} {} {} [{}]: {}",
                    report.origin,
                    report.status,
                    report.method,
                    report.path,
                    report.request_id,
                    report.message
                ));
            }
        }
    }

    #[tokio::test]
    async fn a_panic_answers_the_500_page_and_reaches_the_reporters() {
        let app = panicking();
        let heard = Arc::new(Mutex::new(Vec::new()));
        let cx = app.core.context();
        let reporters: &Reporters = cx.get();
        reporters.add(Panics(Arc::clone(&heard)));

        let request = Request::new(Verb::Get, PANICS)
            .with_header("accept", "text/html")
            .with_header("x-request-id", "req-9")
            .with_header("x-trace", "a-value-the-page-never-reads");
        let response = crate::app::handle(&app, request).await;
        assert_eq!(response.status, 500);
        let html = body(&response);
        assert!(
            response
                .header("content-type")
                .is_some_and(|t| t.starts_with("text/html")),
            "{html}"
        );
        assert!(html.contains("Internal Server Error"), "{html}");
        // The message, and what the request line and the request id said:
        // the panic may have left the request state half-written, so
        // nothing is read from it.
        assert_eq!(
            *heard.lock().expect("lock"),
            ["Panic 500 GET /boom [req-9]: the page broke"]
        );
        // The page gets the path and the `accept` header, and no other
        // header: a debug build lists what it was given.
        assert!(!html.contains("a-value-the-page-never-reads"), "{html}");
        assert_eq!(
            html.contains("the page broke"),
            cfg!(debug_assertions),
            "{html}"
        );
    }

    #[tokio::test]
    async fn a_client_that_reads_json_keeps_the_plain_500_for_a_panic() {
        let app = panicking();
        let request = Request::new(Verb::Get, PANICS).with_header("accept", "application/json");
        let response = crate::app::handle(&app, request).await;
        assert_eq!(response.status, 500);
        assert_eq!(body(&response), "Internal Server Error");
    }
}
"#;

/// An error page with `i18n-routing`: the home link through its route
/// helper, with the locale `pages!` gives a page that declares it, so the
/// link costs no redirect.
fn localized_home(project: &Project, page: &str) -> String {
    if !project.has("i18n-routing") {
        return page.to_string();
    }
    page.replace(
        "use crate::pages::Caught;\n",
        "use crate::pages::{routes, Caught};\nuse crate::plugins::i18n::Locale;\n",
    )
    .replace("(caught: &Caught)", "(caught: &Caught, locale: Locale)")
    .replace("<a href=\"/\">", "<a href={routes::root::path(locale)}>")
}

const NOT_FOUND_RSX: &str = r#"// The page for a 404: a path nothing answers, or a page that returned
// `Error::new(404, ..)`. The layouts above this file wrap it, as they wrap a
// page. A `not-found.rsx` in a directory below answers for that directory.
//
// `caught` is what `pages!` gives an error page: the status, the reason
// phrase, the message of a 4xx, and the path.

use crate::pages::Caught;

pub fn NotFound(caught: &Caught) -> Element {
    <h1>Page not found</h1>
    <p>Nothing answers at <code>{caught.path}</code>.</p>
    if let Some(message) = &caught.message {
        <p>{message}</p>
    }
    <p><a href="/">Back to the home page</a></p>
}
"#;

const ERROR_RSX: &str = r#"// The page for every failure but a 404: a page that returned an error, a
// 500 included. The layouts above this file wrap it. An `error.rsx` in a
// directory below answers for that directory.
//
// A 5xx has no message here: the cause is in the log, and a debug build
// shows it on a page of its own. A 4xx has the message the page gave.

use crate::pages::Caught;

pub fn ErrorPage(caught: &Caught) -> Element {
    <h1>{caught.status} {caught.reason}</h1>
    if let Some(message) = &caught.message {
        <p>{message}</p>
    } else {
        <p>Something went wrong on our side. Try again in a moment.</p>
    }
    <p><a href="/">Back to the home page</a></p>
}
"#;

/// The comment above the registration.
const PRELUDE: &str = r#"
        // -- brocanth-errors: error pages and reporters --------------------
        //
        // Publishes the reporters another plugin adds to, and reports a
        // hook's failure. A page's failure goes through
        // `crate::plugins::errors::caught`. Whether a debug build shows the
        // cause is a setting, @TURN@.
"#;

const AGENTS: &str = "\n\
    ## Errors\n\
    \n\
    A page fails with `Err(Error::new(status, message))` or `?`, and\n\
    `src/plugins/errors/mod.rs` turns the failure into a page. Do not build\n\
    an error page in a handler. A 404 is `Error::new(404, \"no user 7\")`. A\n\
    4xx message is shown to the visitor; a 5xx message is logged and never\n\
    shown, so put the cause in it.\n\
    \n\
    An error with a `content-type` header, and a client that does not\n\
    accept HTML, keep the plain answer: an API stays an API.\n\
    \n\
    To hear about every 5xx, implement `brocanth_errors::Reporter` and add\n\
    it in a plugin's `after_config`:\n\
    `lc.services().get::<brocanth_errors::Reporters>()`. A reporter must\n\
    not wait.\n";

const AGENTS_RSX: &str = "\n\
    `not-found.rsx` answers a 404 and `error.rsx` every other failure, for\n\
    the pages in its directory and below it, inside the layouts above it.\n\
    The nearest file wins. The components are `NotFound` and `ErrorPage`,\n\
    and each may declare `caught: &Caught`. After you add one where there\n\
    was none, run `touch src/pages/mod.rs`.\n";

/// `errors-tracking`: every 5xx and every panic, sent to Sentry or
/// GlitchTip. A child of `errors`, off until ticked: it is a reporter on
/// the `errors` plugin's list.
pub struct Tracking;

impl Module for Tracking {
    fn manifest(&self) -> Manifest {
        Manifest::new(
            "errors-tracking",
            "every 5xx and panic sent to Sentry or GlitchTip with its route and request id; off without a DSN",
        )
        // 2: its parent `errors` went to revision 3 (the error pages take
        // `locale` with `i18n-routing`), which moves the lines the record
        // and the lock write beside this module's (MV46).
        // 3: the generated test sends `Authorization: Basic`, which the
        // `auth-api-tokens` bearer hook leaves alone; a `Bearer` there was
        // answered 401 before the handler could fail.
        .revision(3)
        .upgrade(Upgrade::to(
            2,
            "no change to its own files: its parent `errors` moved to revision 3, and the record and the lock move with it",
        ))
        // No manual step: an unedited `src/plugins/error_tracking/mod.rs`
        // is rewritten by `brocanth upgrade`, and an edited one gets its
        // diff.
        .upgrade(Upgrade::to(
            3,
            "its test sends an `Authorization: Basic` header, which a bearer hook does not answer",
        ))
        .category(Category::Enhancer)
        .category(Category::External)
        .part_of_but_off("errors")
        .because("it is a reporter on the list the `errors` plugin publishes; without it nothing hears a 5xx")
        .after("errors")
        .asked_in("operations", "Send failures to Sentry or GlitchTip")
        .recommends(
            "observability",
            "without it a request has no `x-request-id`, so an event cannot be found in the logs",
        )
        .adapts_to(
            "i18n-routing",
            "its test asks for paths under the `/en` segment, which the redirect leaves alone",
        )
        .contributes::<AgentsSection>(
            Contribution::new("errors-tracking", "what an event holds and what it never holds"),
            true,
        )
        .krate(
            Dep::brocanth("brocanth-errors")
                .feature("tracking")
                .feature_with("config", "config"),
        )
        // The fake endpoint the generated test posts to.
        .krate(Dep::brocanth("brocanth-errors").feature("testing").for_dev())
    }

    fn contribute(&self, project: &Project, s: &mut Scaffold) {
        s.file("src/plugins/error_tracking/mod.rs", tracking_rs(project));
        s.at(Slot::PluginsMod).line("pub mod error_tracking;");
        brocanth_scaffold::snippet::configurable(
            s,
            project,
            "error_tracking",
            "ErrorTracking",
            tracking_settings(),
        );
        s.at(Slot::AgentsSections).block(TRACKING_AGENTS);
    }
}

fn tracking_settings() -> Vec<Setting> {
    vec![
        Setting::text(
            "dsn",
            "",
            "The Sentry or GlitchTip DSN. Empty: nothing is sent.",
        )
        .note("https://<key>@<host>/<project>, from the project's settings. The key is public."),
        Setting::text(
            "environment",
            "development",
            "The environment the events are filed under.",
        )
        .note("Production reads the default, \"production\"."),
        Setting::text(
            "release",
            "",
            "The release the events are filed under. Empty: <name>@<version>, +GIT_SHA at build.",
        ),
        Setting::integer(
            "queue",
            64,
            "Events waiting to be sent. A full queue drops an event and counts it.",
        ),
        Setting::integer("timeout_secs", 5, "Seconds one post may take."),
        Setting::integer(
            "repeats_per_minute",
            1,
            "Events of one failure sent per minute. The rest are counted.",
        ),
        Setting::integer(
            "flush_secs",
            2,
            "Seconds a stop waits to send what is queued, inside the grace period.",
        ),
    ]
}

fn tracking_rs(project: &Project) -> String {
    // With `i18n-routing` a path without a locale segment is a redirect,
    // so the test asks under one.
    let under = if project.has("i18n-routing") {
        "/en"
    } else {
        ""
    };
    TRACKING_RS.replace("@UNDER@", under)
}

const TRACKING_RS: &str = r#"//! Written by `brocanth`. Every 5xx and every panic, sent to Sentry or
//! GlitchTip as a Sentry envelope.
//!
//! The plugin adds a reporter to the `errors` reporters. A reporter hears
//! a failure on the request's thread and puts an event on a bounded queue;
//! a task posts it, off the request path. A full queue drops the event and
//! counts it. A stop sends what is queued, inside the grace period. With no
//! `[error_tracking] dsn`, nothing is sent.
//!
//! An event holds the status, the message and its causes, the method, the
//! route pattern (`/users/{id}`), the request id, the release and the
//! environment. It never holds the path, the query, a header (a cookie, an
//! `authorization`), the body or the client address.
//!
//! The same failure (status, method, route, message) is sent
//! `repeats_per_minute` times a minute; the rest are counted. A 429 from
//! the server pauses the sending for its `retry-after`.

pub use brocanth_errors::TrackingConfig as Settings;

/// The crate's plugin, with this binary's name and version as the release.
pub type ErrorTracking = brocanth_errors::ErrorTracking<Release>;

/// The release an event carries when `[error_tracking] release` is empty:
/// `<name>@<version>`, and `+<sha>` when `GIT_SHA` was set at build time.
pub struct Release;

impl brocanth_errors::tracking::Release for Release {
    fn release() -> String {
        let release = concat!(env!("CARGO_PKG_NAME"), "@", env!("CARGO_PKG_VERSION"));
        match option_env!("GIT_SHA") {
            Some(sha) if !sha.is_empty() => format!("{release}+{sha}"),
            _ => release.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use brocanth::plugin_routes::BoxFuture;
    use brocanth::routing::{Router, Verb};
    use brocanth_errors::tracking::{FakeSentry, Release as _, Tracker};
    use brocanth_errors::Reporters;
    use brocanth_server::Request;

    use crate::pages::{Ctx, Error, Handler};

    const WAIT: Duration = Duration::from_secs(10);

    /// A tracker that posts to `sentry`, and two applications that report
    /// to it: the one `build` gives, and one whose only page panics.
    fn apps(sentry: &FakeSentry) -> (Tracker, crate::app::App, crate::app::App) {
        let settings = super::Settings {
            dsn: sentry.dsn(),
            environment: "test".to_string(),
            ..super::Settings::default()
        };
        let tracker = Tracker::new(&settings, &super::Release::release()).expect("a tracker");
        assert!(tracker.start());
        let app = crate::app::build().expect("the application builds");
        let mut panics = crate::app::build().expect("the application builds");
        let mut table = Router::builder();
        table
            .route("/boom", Verb::Get, Box::new(boom) as Handler)
            .expect("a route");
        panics.router = table.build().expect("a table");
        for app in [&app, &panics] {
            let cx = app.core.context();
            let reporters: &Reporters = cx.get();
            reporters.add(tracker.clone());
        }
        (tracker, app, panics)
    }

    fn boom(_ctx: &mut Ctx) -> BoxFuture<'_, Result<crate::pages::Response, Error>> {
        panic!("the page broke")
    }

    #[tokio::test]
    async fn a_failure_and_a_panic_are_sent_and_a_404_is_not() {
        let sentry = FakeSentry::start();
        let (tracker, app, panics) = apps(&sentry);
        // Registered, and with no DSN in the files it sends nothing itself.
        assert!(app.plugins.iter().any(|name| name == "error_tracking"));

        let missing = Request::new(Verb::Get, "@UNDER@/nowhere").with_header("accept", "text/html");
        assert_eq!(crate::app::handle(&app, missing).await.status, 404);

        // `/users/{id}` parses its parameter, so this fails with a 500.
        let mut broken = Request::new(Verb::Get, "@UNDER@/users/x")
            .with_header("accept", "text/html")
            .with_header("cookie", "session=cookie-secret")
            // `Basic`, not `Bearer`: `auth-api-tokens` answers 401 to an
            // unknown bearer token before the handler runs.
            .with_header("authorization", "Basic auth-secret")
            .with_header("x-request-id", "req-1");
        broken.query = "token=query-secret".to_string();
        assert_eq!(crate::app::handle(&app, broken).await.status, 500);

        let boom = Request::new(Verb::Get, "@UNDER@/boom").with_header("accept", "text/html");
        assert_eq!(crate::app::handle(&panics, boom).await.status, 500);

        assert!(tracker.flush(WAIT).await, "the queue drained");
        let received = sentry.wait_for(2, WAIT);
        assert_eq!(received.len(), 2, "the 404 is not sent");

        let failure = received[0].event();
        assert_eq!(failure["transaction"], "GET /users/{id}");
        assert_eq!(failure["tags"]["request_id"], "req-1");
        assert_eq!(failure["environment"], "test");
        let release = concat!(env!("CARGO_PKG_NAME"), "@");
        assert!(failure["release"]
            .as_str()
            .is_some_and(|r| r.starts_with(release)));
        let panic = received[1].event();
        assert_eq!(panic["tags"]["origin"], "panic");
        assert_eq!(panic["level"], "fatal");

        let sent: String = received.iter().map(|post| post.text()).collect();
        for secret in ["cookie-secret", "auth-secret", "query-secret", "/users/x"] {
            assert!(!sent.contains(secret), "`{secret}` was sent:\n{sent}");
        }
    }
}
"#;

const TRACKING_AGENTS: &str = "\n\
    ## Error tracking\n\
    \n\
    Every 5xx and every panic goes to Sentry or GlitchTip when\n\
    `[error_tracking] dsn` is set (`--error_tracking.dsn`, or\n\
    `$<APP>_ERROR_TRACKING__DSN`). An event holds the status, the message\n\
    and its causes, the method, the route pattern, the request id, the\n\
    release and the environment. It never holds the path, the query, a\n\
    header or the body. Do not add them: a cookie or a token in a tracker\n\
    is a leak. Put the cause in the error's message, not a secret.\n";
