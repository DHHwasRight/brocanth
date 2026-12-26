//! The plugin, and the reporter contract other modules implement.

use std::fmt;
use std::sync::{Arc, RwLock};

use brocanth::plugin_api::{Lifecycle, Plugin, PluginError};
use brocanth::plugin_context::{ContextBuilder, ContextItem, ProvidesContext};
use brocanth::plugin_hooks::{
    ErrorHook, HandlerError, HookRegistrar, HookSource, OnError, Request, RequestState, Response,
};
use brocanth::plugin_order::Order;

/// Where a failure came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    /// A page returned an error.
    Page,
    /// A plugin's hook failed, before or after the page.
    Hook,
    /// A request hook, the chain or the page panicked. The report holds the
    /// panic message and what the request line and its headers said: the
    /// method, the path, the route and the request id. Nothing comes from
    /// the request state, which the panic may have left half-written
    /// (PLAN.md ADR 8).
    Panic,
}

impl Origin {
    /// The word a tracker files the failure under: `page`, `hook`, `panic`.
    pub fn as_str(self) -> &'static str {
        match self {
            Origin::Page => "page",
            Origin::Hook => "hook",
            Origin::Panic => "panic",
        }
    }
}

/// One 5xx, as a reporter hears it.
///
/// The fields borrow from the request, so a reporter that keeps them copies
/// what it keeps. The message is the cause, the text the visitor never sees.
///
/// Built with [`Report::new`] and the setters, never as a literal: the
/// struct is `#[non_exhaustive]`, so a field added later does not break
/// the code that builds one.
///
/// ```
/// use brocanth_errors::{Origin, Report};
///
/// let report = Report::new(500, "the cache is down", Origin::Page)
///     .method("GET")
///     .path("/users/7")
///     .route("/users/{id}")
///     .request_id("01HZX");
/// assert_eq!(report.route, "/users/{id}");
/// assert!(report.causes.is_empty());
/// ```
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct Report<'a> {
    pub status: u16,
    /// The cause: what the page's error or the hook's error said.
    pub message: &'a str,
    /// What caused the cause, outermost first: the `source()` chain of a
    /// hook's error. Empty when the error had none, or when only its text
    /// is known (a page's error).
    pub causes: &'a [String],
    /// The request's method: `GET`. Empty when unknown.
    pub method: &'a str,
    /// The request's path, with no query. It may hold ids: a tracker
    /// sends [`Report::route`] instead.
    pub path: &'a str,
    /// The route pattern that matched: `/users/{id}`. Empty when no route
    /// is known: a hook failed before the table was asked.
    pub route: &'a str,
    /// The request id the `observability` module put on the request
    /// ([`REQUEST_ID_HEADER`]). Empty when there is none.
    pub request_id: &'a str,
    pub origin: Origin,
}

impl<'a> Report<'a> {
    /// A report of `status` with `message`, from `origin`. Every other
    /// field is empty until a setter fills it.
    pub fn new(status: u16, message: &'a str, origin: Origin) -> Self {
        Self {
            status,
            message,
            causes: &[],
            method: "",
            path: "",
            route: "",
            request_id: "",
            origin,
        }
    }

    /// The request's method.
    #[must_use]
    pub fn method(mut self, method: &'a str) -> Self {
        self.method = method;
        self
    }

    /// The request's path, with no query.
    #[must_use]
    pub fn path(mut self, path: &'a str) -> Self {
        self.path = path;
        self
    }

    /// The route pattern that matched.
    #[must_use]
    pub fn route(mut self, route: &'a str) -> Self {
        self.route = route;
        self
    }

    /// The request id.
    #[must_use]
    pub fn request_id(mut self, request_id: &'a str) -> Self {
        self.request_id = request_id;
        self
    }

    /// What caused the cause, outermost first.
    #[must_use]
    pub fn causes(mut self, causes: &'a [String]) -> Self {
        self.causes = causes;
        self
    }
}

/// The header the `observability` module writes the request id to, and
/// the one a report reads it from.
pub const REQUEST_ID_HEADER: &str = "x-request-id";

/// The hook a module implements to hear about every 5xx and every panic.
///
/// A reporter sends the failure somewhere a person reads it: an error
/// tracker, a mail to the team, a chat channel. It runs on the request's
/// thread, after the log line, so it must not wait: hand the report to a
/// channel or a job and return.
///
/// A plugin adds its reporter in `after_config`, when the `errors` plugin
/// has published [`Reporters`]. An application without `errors` has no
/// `Reporters`, and the plugin then reports nothing:
///
/// ```
/// use brocanth::plugin_api::{Lifecycle, PluginError};
/// use brocanth_errors::{Report, Reporter, Reporters};
///
/// struct Stderr;
///
/// impl Reporter for Stderr {
///     fn report(&self, report: &Report<'_>) {
///         eprintln!("{} {} {}: {}", report.status, report.method, report.path, report.message);
///     }
/// }
///
/// // In the plugin's `after_config`:
/// fn after_config(lc: &mut Lifecycle<'_>) -> Result<(), PluginError> {
///     if let Some(reporters) = lc.services().get::<Reporters>() {
///         reporters.add(Stderr);
///     }
///     Ok(())
/// }
/// # let _ = after_config;
/// ```
pub trait Reporter: Send + Sync + 'static {
    fn report(&self, report: &Report<'_>);
}

/// Every reporter of one application, and whether a debug build shows the
/// cause.
///
/// Cheap to clone: the list is shared. The `errors` plugin publishes one in
/// the services and puts the same list on the context, so a reporter added
/// in `after_config` is heard by every request.
#[derive(Clone, Default)]
pub struct Reporters {
    list: Arc<RwLock<Vec<Arc<dyn Reporter>>>>,
    details: bool,
}

impl Reporters {
    /// An empty list. `details` is the `[errors] details` setting.
    pub fn new(details: bool) -> Self {
        Self {
            list: Arc::default(),
            details,
        }
    }

    /// Adds a reporter. Every clone of this list hears it.
    pub fn add(&self, reporter: impl Reporter) {
        if let Ok(mut list) = self.list.write() {
            list.push(Arc::new(reporter));
        }
    }

    /// Tells every reporter, in the order they were added.
    pub fn report(&self, report: &Report<'_>) {
        // A copy of the list, so a reporter that panics or is slow does not
        // hold the lock.
        let list: Vec<Arc<dyn Reporter>> = match self.list.read() {
            Ok(list) => list.clone(),
            Err(_) => return,
        };
        for reporter in list {
            reporter.report(report);
        }
    }

    /// How many reporters there are.
    pub fn len(&self) -> usize {
        self.list.read().map_or(0, |list| list.len())
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Whether a debug build shows the cause of a 5xx. A release build never
    /// does, whatever this says: the caller checks `cfg!(debug_assertions)`.
    pub fn details(&self) -> bool {
        self.details
    }
}

impl fmt::Debug for Reporters {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Reporters")
            .field("len", &self.len())
            .field("details", &self.details)
            .finish()
    }
}

impl ContextItem for Reporters {}

/// The `[errors]` section.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "config",
    derive(serde::Serialize, serde::Deserialize),
    serde(default, deny_unknown_fields)
)]
pub struct ErrorsConfig {
    /// Show the cause of a 5xx in a debug build. A release build never
    /// shows it. Turn it off to see `error.rsx` while you design it.
    pub details: bool,
}

impl Default for ErrorsConfig {
    fn default() -> Self {
        Self { details: true }
    }
}

/// Publishes [`Reporters`] and reports the failures of hooks.
///
/// A page's failure is reported by the project's `caught` function, which
/// reads `Reporters` from the context. A hook's failure never reaches a
/// page, so the error hook here reports it.
pub struct Errors {
    reporters: Reporters,
}

impl Plugin for Errors {
    type Config = ErrorsConfig;
    type Provides = ProvidesContext<Reporters>;
    /// Also the configuration section and the flag prefix:
    /// `--errors.details=false`.
    const NAME: &'static str = "errors";
    const INSTALLS_HOOKS: bool = true;

    fn new(config: ErrorsConfig) -> Self {
        Self {
            reporters: Reporters::new(config.details),
        }
    }

    fn register(&mut self, lc: &mut Lifecycle<'_>) -> Result<(), PluginError> {
        // Before `after_config`, which is where another plugin adds its
        // reporter. A clone: both hold the same list.
        lc.services_mut().insert(self.reporters.clone());
        Ok(())
    }

    fn provide(&self, cx: &mut ContextBuilder) {
        cx.insert(self.reporters.clone());
    }
}

impl HookSource for Errors {
    type Families = OnError;

    fn install_hooks(&self, registrar: &mut HookRegistrar<'_>) -> Result<(), PluginError> {
        registrar.error(
            "report",
            Order::new(),
            Report500 {
                reporters: self.reporters.clone(),
            },
        );
        Ok(())
    }
}

/// Tells the reporters about a hook's failure, and leaves the answer to
/// the core.
struct Report500 {
    reporters: Reporters,
}

impl ErrorHook for Report500 {
    fn on_error(
        &self,
        error: &HandlerError,
        request: &Request,
        _state: &mut RequestState,
    ) -> Option<Response> {
        let error = error.as_error();
        let message = error.to_string();
        let mut causes = Vec::new();
        let mut source = error.source();
        while let Some(cause) = source {
            causes.push(cause.to_string());
            source = cause.source();
        }
        let request_id = request
            .headers()
            .get(REQUEST_ID_HEADER)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("");
        self.reporters.report(
            &Report::new(500, &message, Origin::Hook)
                .causes(&causes)
                .method(request.method().as_str())
                .path(request.uri().path())
                .request_id(request_id),
        );
        None
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use brocanth::plugin_app::{App, AppBuilder};
    use brocanth::plugin_context::{After, Base};
    use brocanth::plugin_hooks::{Both, NoHooks};

    use super::*;

    struct Heard(Arc<Mutex<Vec<String>>>);

    impl Reporter for Heard {
        fn report(&self, report: &Report<'_>) {
            if let Ok(mut heard) = self.0.lock() {
                heard.push(format!(
                    "{} {:?} {}",
                    report.status, report.origin, report.message
                ));
            }
        }
    }

    type Installed = After<Errors, Base>;
    type Hooks = Both<<Errors as HookSource>::Families, NoHooks>;

    fn app() -> App<Installed, Hooks> {
        AppBuilder::new()
            .plugin_hooking(Errors::new(ErrorsConfig::default()))
            .build()
            .expect("an application")
    }

    #[test]
    fn a_reporter_added_to_the_context_copy_hears_a_hook_failure() {
        let app = app();
        let heard = Arc::new(Mutex::new(Vec::new()));
        let reporters: &Reporters = &app.context().get::<Reporters, _>().clone();
        reporters.add(Heard(Arc::clone(&heard)));

        let mut request = http::Request::builder()
            .uri("/x")
            .body(Vec::new())
            .expect("a request");
        let mut state = RequestState::new();
        let _ = app.run(&mut request, &mut state, |_, _| {
            Err(HandlerError::message("the cache is down"))
        });
        assert_eq!(*heard.lock().expect("lock"), ["500 Hook the cache is down"]);
    }

    fn fail(app: &App<Installed, Hooks>, uri: &str, method: http::Method) {
        let mut request = http::Request::builder()
            .method(method)
            .uri(uri)
            .body(Vec::new())
            .expect("a request");
        let mut state = RequestState::new();
        let response = app.run(&mut request, &mut state, |_, _| {
            Err(HandlerError::message("the cache is down"))
        });
        assert_eq!(response.status(), 500, "the core still answers");
    }

    struct Fields(Arc<Mutex<Vec<String>>>);

    impl Reporter for Fields {
        fn report(&self, report: &Report<'_>) {
            if let Ok(mut heard) = self.0.lock() {
                heard.push(format!(
                    "{} {} {} {:?}",
                    report.status, report.method, report.path, report.origin
                ));
            }
        }
    }

    #[test]
    fn every_reporter_hears_each_failure_in_the_order_they_were_added() {
        let app = app();
        let heard = Arc::new(Mutex::new(Vec::new()));
        let reporters = app.context().get::<Reporters, _>().clone();
        reporters.add(Fields(Arc::clone(&heard)));
        reporters.add(Heard(Arc::clone(&heard)));
        assert_eq!(reporters.len(), 2);

        fail(&app, "/orders/7?token=secret", http::Method::POST);
        fail(&app, "/b", http::Method::GET);
        // The path has no query: a token in it never reaches a tracker.
        assert_eq!(
            *heard.lock().expect("lock"),
            [
                "500 POST /orders/7 Hook",
                "500 Hook the cache is down",
                "500 GET /b Hook",
                "500 Hook the cache is down",
            ]
        );
    }

    #[test]
    fn a_handler_that_answers_is_not_reported() {
        let app = app();
        let heard = Arc::new(Mutex::new(Vec::new()));
        app.context()
            .get::<Reporters, _>()
            .add(Heard(Arc::clone(&heard)));
        let mut request = http::Request::builder()
            .uri("/x")
            .body(Vec::new())
            .expect("a request");
        let mut state = RequestState::new();
        let response = app.run(&mut request, &mut state, |_, _| {
            let mut r = http::Response::new(Vec::new().into());
            *r.status_mut() = http::StatusCode::SERVICE_UNAVAILABLE;
            Ok(r)
        });
        // A page's own 5xx answer is the project's `caught` to report.
        assert_eq!(response.status(), 503);
        assert!(heard.lock().expect("lock").is_empty());
    }

    #[test]
    fn with_the_report_hook_off_a_hook_failure_reaches_no_reporter() {
        let app: App<Installed, Hooks> = AppBuilder::new()
            .plugin_hooking(Errors::new(ErrorsConfig::default()))
            .hooks_off("errors", ["report"])
            .build()
            .expect("an application");
        let heard = Arc::new(Mutex::new(Vec::new()));
        let reporters = app.context().get::<Reporters, _>().clone();
        reporters.add(Heard(Arc::clone(&heard)));
        fail(&app, "/x", http::Method::GET);
        assert!(heard.lock().expect("lock").is_empty());
        // The reporters are still published, for a page's failure.
        reporters.report(
            &Report::new(502, "upstream", Origin::Page)
                .method("GET")
                .path("/x"),
        );
        assert_eq!(*heard.lock().expect("lock"), ["502 Page upstream"]);
    }

    /// A plugin that adds its reporter where the docs say: in
    /// `after_config`, from the services.
    struct Tracker(Arc<Mutex<Vec<String>>>);

    impl Plugin for Tracker {
        type Config = ();
        type Provides = brocanth::plugin_context::NoContext;
        const NAME: &'static str = "tracker";

        fn new(_config: ()) -> Self {
            Self(Arc::default())
        }

        fn after_config(&mut self, lc: &mut Lifecycle<'_>) -> Result<(), PluginError> {
            let reporters = lc
                .services()
                .get::<Reporters>()
                .ok_or_else(|| PluginError::new("no reporters"))?;
            reporters.add(Heard(Arc::clone(&self.0)));
            Ok(())
        }
    }

    #[test]
    fn a_reporter_added_in_after_config_hears_every_request() {
        let tracker = Tracker::new(());
        let heard = Arc::clone(&tracker.0);
        let app = AppBuilder::new()
            .plugin_hooking(Errors::new(ErrorsConfig::default()))
            .plugin(tracker)
            .build()
            .expect("an application");
        let mut request = http::Request::builder()
            .uri("/x")
            .body(Vec::new())
            .expect("a request");
        let mut state = RequestState::new();
        let _ = app.run(&mut request, &mut state, |_, _| {
            Err(HandlerError::message("boom"))
        });
        assert_eq!(*heard.lock().expect("lock"), ["500 Hook boom"]);
    }

    #[test]
    fn the_details_setting_reaches_the_reporters() {
        let app: App<Installed, Hooks> = AppBuilder::new()
            .plugin_hooking(Errors::new(ErrorsConfig { details: false }))
            .build()
            .expect("an application");
        assert!(!app.context().get::<Reporters, _>().details());
    }

    #[cfg(feature = "config")]
    #[test]
    fn the_section_reads_details_and_refuses_an_unknown_key() {
        use serde::de::value::{Error, MapDeserializer};
        use serde::Deserialize;

        let read = |pairs: Vec<(&'static str, bool)>| {
            ErrorsConfig::deserialize(MapDeserializer::<_, Error>::new(pairs.into_iter()))
        };
        assert_eq!(read(vec![]).expect("empty"), ErrorsConfig { details: true });
        assert_eq!(
            read(vec![("details", false)]).expect("details"),
            ErrorsConfig { details: false }
        );
        assert!(read(vec![("detail", false)]).is_err(), "a typo is refused");
    }

    #[test]
    fn details_is_the_setting_and_is_on_by_default() {
        let app = app();
        let cx = app.context();
        assert!(cx.get::<Reporters, _>().details());
        assert!(cx.get::<Reporters, _>().is_empty());
    }
}
