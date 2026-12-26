//! [`LiveReload`]: the request hook that answers `/_dev/reload` and
//! `/_dev/reload.js`, and the response hook that puts the script on each
//! HTML page. Development only.

use std::task::{Context, Poll};
use std::time::{SystemTime, UNIX_EPOCH};

use brocanth::plugin_api::{Plugin, PluginError};
use brocanth::plugin_body::{Body, BodyStream, Chunk};
use brocanth::plugin_context::NoContext;
use brocanth::plugin_hooks::{
    BodyShape, Both, Flow, HookRegistrar, HookSource, OnRequest, OnResponse, Request, RequestHook,
    RequestState, Response, ResponseHead, ResponseHook,
};
use brocanth::plugin_order::{Order, Phase};

/// Where the event stream answers. It sends the boot id once, as an
/// `event: boot`, then stays open until the server stops.
pub const EVENTS_PATH: &str = "/_dev/reload";

/// Where the script answers. Same origin, so the default
/// `script-src 'self'` lets it run: no nonce and no hash.
pub const SCRIPT_PATH: &str = "/_dev/reload.js";

/// The script each HTML page loads from [`SCRIPT_PATH`].
pub const SCRIPT: &str = include_str!("../assets/reload.js");

/// How long the browser waits before it reconnects, in milliseconds.
const RETRY_MS: u32 = 300;

/// The settings: `[debug_reload]` in a config file.
#[derive(Clone, Debug)]
#[cfg_attr(
    feature = "config",
    derive(serde::Serialize, serde::Deserialize),
    serde(default, deny_unknown_fields)
)]
pub struct ReloadConfig {
    /// Reload the open pages after a restart. Off, the hooks are not
    /// installed.
    pub enabled: bool,
    /// The environment the process runs in. Only `development` installs
    /// the hooks. Code sets it ([`ReloadConfig::environment`]); no file
    /// can, so a config file cannot turn the stream on in production.
    #[cfg_attr(feature = "config", serde(skip))]
    environment: String,
}

impl Default for ReloadConfig {
    /// On, in no environment: inert until code names `development`.
    fn default() -> Self {
        Self {
            enabled: true,
            environment: String::new(),
        }
    }
}

impl ReloadConfig {
    /// The environment the process runs in: `$<APP>_ENV`, `development`
    /// when unset. Any other value keeps the plugin inert.
    #[must_use]
    pub fn environment(mut self, environment: impl Into<String>) -> Self {
        self.environment = environment.into();
        self
    }
}

/// Live reload. Register it with `plugin_hooking`.
///
/// In development, each HTML page gets
/// `<script src="/_dev/reload.js" data-boot="…" defer>`. The script opens
/// an event stream on `/_dev/reload`, which sends this process's boot id.
/// After a restart the id differs and the page reloads.
pub struct LiveReload {
    config: ReloadConfig,
    boot: String,
}

impl LiveReload {
    /// Whether the hooks are installed: `enabled`, in `development`.
    pub fn active(&self) -> bool {
        self.config.enabled && self.config.environment == "development"
    }

    /// This process's boot id: the start time and the process id. A new
    /// process has a new one.
    pub fn boot_id(&self) -> &str {
        &self.boot
    }
}

impl Plugin for LiveReload {
    type Config = ReloadConfig;
    type Provides = NoContext;
    /// Also the configuration section.
    const NAME: &'static str = "debug_reload";
    const INSTALLS_HOOKS: bool = true;

    fn new(config: ReloadConfig) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        Self {
            config,
            boot: format!("{nanos:x}-{:x}", std::process::id()),
        }
    }
}

impl HookSource for LiveReload {
    type Families = Both<OnRequest, OnResponse>;
    /// Both install only in development with `enabled` on.
    const HOOKS: &'static [&'static str] = &["serve", "script"];

    fn install_hooks(&self, registrar: &mut HookRegistrar<'_>) -> Result<(), PluginError> {
        if !self.active() {
            return Ok(());
        }
        registrar
            .request(
                "serve",
                Phase::Identify,
                // Before the locale redirect, the guards and the route
                // cache: none of them has anything to say about these two
                // paths.
                Order::new().first(),
                Serve {
                    boot: self.boot.clone(),
                },
            )
            .response(
                "script",
                Phase::Identify,
                Order::new(),
                Script {
                    tag: format!(
                        "<script src=\"{SCRIPT_PATH}\" data-boot=\"{}\" defer></script>",
                        self.boot
                    ),
                },
            );
        Ok(())
    }
}

struct Serve {
    boot: String,
}

impl RequestHook for Serve {
    fn before_dispatch(
        &self,
        request: &mut Request,
        _state: &mut RequestState,
    ) -> Result<Flow, PluginError> {
        if request.method() != http::Method::GET {
            return Ok(Flow::Continue);
        }
        let (content_type, body) = match request.uri().path() {
            EVENTS_PATH => (
                "text/event-stream",
                Body::stream(Announce {
                    first: Some(
                        format!("retry: {RETRY_MS}\nevent: boot\ndata: {}\n\n", self.boot)
                            .into_bytes(),
                    ),
                    finished: false,
                }),
            ),
            SCRIPT_PATH => ("text/javascript; charset=utf-8", Body::from(SCRIPT)),
            _ => return Ok(Flow::Continue),
        };
        let response: Response = http::Response::builder()
            .status(200)
            .header(http::header::CONTENT_TYPE, content_type)
            .header(http::header::CACHE_CONTROL, "no-store")
            .header("x-accel-buffering", "no")
            .body(body)
            .map_err(|e| {
                PluginError::new(format!(
                    "debug_reload: the answer is not a response: {e}\n\
                     help: this is a bug in brocanth-debug; report it with this message"
                ))
            })?;
        Ok(Flow::respond(response))
    }
}

/// The event stream: the boot id, then nothing until the server stops.
/// The browser reconnects after the stop and reads the next boot id.
struct Announce {
    first: Option<Vec<u8>>,
    finished: bool,
}

impl BodyStream for Announce {
    fn poll_chunk(&mut self, _cx: &mut Context<'_>) -> Chunk {
        if let Some(bytes) = self.first.take() {
            return Poll::Ready(Some(Ok(bytes)));
        }
        if self.finished {
            Poll::Ready(None)
        } else {
            // The application's stream gate parks the waker and wakes it
            // at shutdown, which calls `finish`.
            Poll::Pending
        }
    }

    fn finish(&mut self) {
        self.finished = true;
    }
}

struct Script {
    tag: String,
}

impl ResponseHook for Script {
    fn on_headers(
        &self,
        _request: &Request,
        _head: &mut ResponseHead,
        _body: BodyShape<'_>,
        _state: &mut RequestState,
    ) -> Result<(), PluginError> {
        Ok(())
    }

    fn on_body(
        &self,
        request: &Request,
        head: &mut ResponseHead,
        body: &mut Vec<u8>,
        _state: &mut RequestState,
    ) -> Result<(), PluginError> {
        let html = brocanth::plugin_body::is_html(head.headers.get(http::header::CONTENT_TYPE));
        // A fragment goes into a page that has the script already.
        if !html || request.headers().contains_key("dp-partial") {
            return Ok(());
        }
        brocanth::plugin_body::insert_before_body_end(body, self.tag.as_bytes());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use brocanth::plugin_app::AppBuilder;
    use brocanth::plugin_hooks::HandlerError;
    use std::task::Waker;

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

    fn request(path: &str) -> Request {
        http::Request::builder()
            .uri(path)
            .body(Vec::new())
            .expect("a request")
    }

    /// An application with the plugin in `environment`. A macro, because
    /// the application's type names its hook families.
    macro_rules! app {
        ($environment:expr) => {
            AppBuilder::new()
                .plugin_hooking(LiveReload::new(
                    ReloadConfig::default().environment($environment),
                ))
                .build()
                .expect("an application")
        };
    }

    fn text(response: Response) -> String {
        String::from_utf8(response.into_body().into_buffered().expect("a whole body"))
            .expect("utf-8")
    }

    #[test]
    fn in_development_a_page_gets_one_script_tag_with_the_boot_id() {
        let app = app!("development");
        let boot = app.plugin::<LiveReload>().expect("registered").boot_id();
        let body = text(app.run(&mut request("/"), &mut RequestState::new(), page));
        let tag = format!("<script src=\"/_dev/reload.js\" data-boot=\"{boot}\" defer></script>");
        assert_eq!(body.matches("<script").count(), 1, "{body}");
        assert!(body.ends_with(&format!("{tag}</body>")), "{body}");
    }

    #[test]
    fn the_script_is_a_same_origin_file_with_no_inline_code() {
        let app = app!("development");
        let response = app.run(&mut request(SCRIPT_PATH), &mut RequestState::new(), page);
        assert_eq!(response.status(), 200);
        assert_eq!(
            response.headers()[http::header::CONTENT_TYPE],
            "text/javascript; charset=utf-8"
        );
        let script = text(response);
        assert!(script.contains("new EventSource(\"/_dev/reload\")"));
        assert!(!script.contains("</script"), "safe in a page too");
    }

    #[test]
    fn the_stream_sends_the_boot_id_and_ends_when_the_server_stops() {
        let app = app!("development");
        let boot = app
            .plugin::<LiveReload>()
            .expect("registered")
            .boot_id()
            .to_string();
        let response = app.run(&mut request(EVENTS_PATH), &mut RequestState::new(), page);
        assert_eq!(
            response.headers()[http::header::CONTENT_TYPE],
            "text/event-stream"
        );
        assert_eq!(response.headers()[http::header::CACHE_CONTROL], "no-store");
        let mut body = response.into_body();
        let stream = body.streaming_mut().expect("a stream");
        let mut cx = Context::from_waker(Waker::noop());
        let first = match stream.poll_chunk(&mut cx) {
            Poll::Ready(Some(Ok(bytes))) => String::from_utf8(bytes).expect("utf-8"),
            _ => panic!("the boot id comes first"),
        };
        assert_eq!(first, format!("retry: 300\nevent: boot\ndata: {boot}\n\n"));
        assert!(stream.poll_chunk(&mut cx).is_pending(), "then it waits");
        stream.finish();
        assert!(matches!(stream.poll_chunk(&mut cx), Poll::Ready(None)));
    }

    #[test]
    fn two_processes_have_two_boot_ids() {
        let one = LiveReload::new(ReloadConfig::default());
        std::thread::sleep(std::time::Duration::from_millis(2));
        let two = LiveReload::new(ReloadConfig::default());
        assert_ne!(one.boot_id(), two.boot_id());
    }

    #[test]
    fn outside_development_nothing_is_mounted_or_injected() {
        for environment in ["production", "test", "staging", ""] {
            let app = app!(environment);
            assert!(
                app.pipeline().hook_names().request.is_empty(),
                "{environment}"
            );
            let body = text(app.run(&mut request("/"), &mut RequestState::new(), page));
            assert!(!body.contains("<script"), "{environment}: {body}");
            for path in [EVENTS_PATH, SCRIPT_PATH] {
                let answer = text(app.run(&mut request(path), &mut RequestState::new(), page));
                assert!(
                    answer.contains("<p>hi</p>"),
                    "{environment}: the handler answers {path}"
                );
            }
        }
    }

    #[test]
    fn a_fragment_and_a_turned_off_plugin_are_left_alone() {
        let app = app!("development");
        let mut partial = request("/");
        partial
            .headers_mut()
            .insert("dp-partial", http::HeaderValue::from_static("1"));
        assert!(!text(app.run(&mut partial, &mut RequestState::new(), page)).contains("<script"));

        let off = AppBuilder::new()
            .plugin_hooking(LiveReload::new(
                ReloadConfig {
                    enabled: false,
                    ..ReloadConfig::default()
                }
                .environment("development"),
            ))
            .build()
            .expect("an application");
        assert!(off.pipeline().hook_names().request.is_empty());
    }
}
