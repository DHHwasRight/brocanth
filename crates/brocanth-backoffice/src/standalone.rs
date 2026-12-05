//! The standalone backoffice binary's door (docs/backoffice.md §8.9).
//!
//! The `backoffice-standalone` module writes a `src/bin/backoffice.rs` that
//! compiles the application's modules and runs none of its plugins: no
//! pool, no session store, no secret of the application. Every row, every
//! tab and every member of staff comes over the signed wire. This module
//! is what stands in front of the admin there:
//!
//! - [`Door`] answers `/up` while the binary runs and `/readyz` only while
//!   the last `Hello` to the application passed. It sends `Hello` every
//!   five seconds ([`Door::watch`]), and the admin's mount answers 503 until
//!   one passed, so the admin is never built over an application that does
//!   not answer (S18).
//! - It reads the session cookie that the application named in `Hello`,
//!   and asks the application who it is ([`WireClient::staff`], kept for
//!   `staff_ttl_secs`). With nobody behind the cookie, it answers a 403 page
//!   of its own with a link to the application's sign-in page and `next`
//!   (S11). With a member of staff, it runs the admin inside
//!   [`with_cookies`], so each wire call carries the session (S5).
//! - "Log out" posts to [`log_out_path`]: the door drops the card it keeps
//!   for the session and sends the browser on to the application's
//!   `logout_path` (answer 6 of §8.9.10).
//! - [`refuse_foreign`] stops the start when the binary was given a setting
//!   it must not hold: a flag or a variable of any section but its own, or
//!   a secret of any other section from any layer (S2, answer 3 of
//!   §8.9.10).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use brocanth::routing::Verb;
use brocanth_config::{Config, Provenance};
use brocanth_server::{Request, Response};

use crate::contract::{StaffCard, TabError};
use crate::gate::{check_origin, Gate, Role};
use crate::wire::{cookie_value, with_cookies, WireClient};

/// The liveness probe: 200 while the binary runs.
pub const LIVE_PATH: &str = "/up";

/// The readiness probe: 200 while the last `Hello` to the application
/// passed, 503 otherwise.
pub const READY_PATH: &str = "/readyz";

/// Where the admin's "Log out" button posts, under the admin's mount
/// `mount_at`. The `_` keeps it apart from a model's or a tab's key.
pub fn log_out_path(mount_at: &str) -> String {
    format!("{}/_logout", mount_at.trim_end_matches('/'))
}

/// How often the door sends `Hello` to the application (S18).
pub const HELLO_EVERY: Duration = Duration::from_secs(5);

/// The sections the standalone binary reads. Every other section belongs
/// to a plugin it does not run.
pub const OWN_SECTIONS: &[&str] = &["admin", "backoffice", "csrf", "server"];

/// What stands in front of the admin in the standalone backoffice binary.
/// Cheap to clone: the clones share the client and the readiness.
#[derive(Clone, Debug)]
pub struct Door {
    inner: Arc<Inner>,
    /// Where a browser reaches the application: an origin, or empty for
    /// this binary's own host. See [`Door::app_url`].
    app_url: Arc<str>,
}

#[derive(Debug)]
struct Inner {
    client: WireClient,
    gate: Gate,
    ready: AtomicBool,
    /// [`log_out_path`] of the admin's mount.
    log_out: String,
    /// [`Gate::return_path`] of the application, for the sign-in link at
    /// `app_url`.
    returning: String,
}

impl Door {
    /// The door of an admin mounted at `mount_at`, over the application's
    /// wire. Not ready until a `Hello` passed: call [`Door::hello`] or
    /// [`Door::watch`].
    pub fn new(client: WireClient, mount_at: &str) -> Door {
        Door {
            inner: Arc::new(Inner {
                client,
                gate: Gate::new(Role::Backoffice, mount_at, true),
                ready: AtomicBool::new(false),
                log_out: log_out_path(mount_at),
                returning: Gate::new(Role::App, mount_at, false).return_path(),
            }),
            app_url: Arc::from(""),
        }
    }

    /// The door, with the 403 page's sign-in link at `app_url`, the origin
    /// where a browser reaches the application: `[backoffice] app_url`.
    /// Empty: the link is a path on this binary's own host, as when one host
    /// serves both (S11). In development the application listens on
    /// another port. `next` stays a path on the application either way:
    /// with `app_url`, it is the application's [`Gate::return_path`], which
    /// sends the browser back to the page on this binary after the sign-in
    /// (docs/backoffice.md §8.9.11, 17).
    ///
    /// # Errors
    ///
    /// `app_url` is not an origin, with a `help:` line.
    pub fn app_url(mut self, app_url: &str) -> Result<Door, String> {
        self.app_url = Arc::from(check_app_url(app_url)?);
        Ok(self)
    }

    /// The application's wire.
    pub fn client(&self) -> &WireClient {
        &self.inner.client
    }

    /// Whether the last `Hello` passed.
    pub fn is_ready(&self) -> bool {
        self.inner.ready.load(Ordering::SeqCst)
    }

    /// Sends one `Hello` now, and keeps whether it passed.
    ///
    /// # Errors
    ///
    /// Why it did not pass, with a `help:` line.
    pub async fn hello(&self) -> Result<(), TabError> {
        let answered = self.inner.client.hello_again().await;
        self.inner.ready.store(answered.is_ok(), Ordering::SeqCst);
        answered
    }

    /// Sends `Hello` now and then every `every`, on the current runtime,
    /// for as long as the task runs. `changed` hears each answer that is
    /// not the one before: the first one, a failure after a pass, a pass
    /// after a failure. Abort the handle to stop.
    ///
    /// # Panics
    ///
    /// Outside a Tokio runtime.
    pub fn watch<F>(&self, every: Duration, changed: F) -> tokio::task::JoinHandle<()>
    where
        F: Fn(Result<(), &TabError>) + Send + 'static,
    {
        let door = self.clone();
        tokio::spawn(async move {
            let mut last: Option<bool> = None;
            loop {
                let answered = door.hello().await;
                if last != Some(answered.is_ok()) {
                    last = Some(answered.is_ok());
                    changed(answered.as_ref().map(|_| ()));
                }
                tokio::time::sleep(every).await;
            }
        })
    }

    /// Answers one request.
    ///
    /// The probes first; a path outside the admin's mount is 404; the mount
    /// answers 503 until a `Hello` passed. A POST to [`log_out_path`] drops
    /// the session's card and answers 307 to the application's
    /// `logout_path`: the browser posts the same form there, with its CSRF
    /// field, and the application ends the session. Then the member of
    /// staff behind the session cookie: nobody is the 403 page with the
    /// sign-in link, and a member of staff runs `admin` with the request
    /// and their card, inside [`with_cookies`].
    pub async fn answer<F, Fut>(&self, request: Request, admin: F) -> Response
    where
        F: FnOnce(Request, StaffCard) -> Fut,
        Fut: std::future::Future<Output = Response>,
    {
        if request.path == LIVE_PATH {
            return Response::text(200, "ok");
        }
        if request.path == READY_PATH {
            return if self.is_ready() {
                Response::text(200, "ready")
            } else {
                not_ready()
            };
        }
        if !self.inner.gate.admits(&request.path) {
            return Response::text(404, "Not Found");
        }
        if !self.is_ready() {
            return not_ready();
        }
        let client = &self.inner.client;
        let welcome = match client.welcome() {
            Ok(welcome) => welcome,
            Err(error) => return unavailable(&error),
        };
        let cookies = request.header("cookie").map(str::to_string);
        let session = cookies
            .as_deref()
            .and_then(|header| cookie_value(header, &welcome.sign_in.cookie))
            .unwrap_or_default();
        if request.verb == Verb::Post && request.path == self.inner.log_out {
            client.forget(&session);
            return Response::text(307, "")
                .with_header(
                    "location",
                    &format!("{}{}", self.app_url, welcome.sign_in.logout_path),
                )
                .with_header("cache-control", "no-store");
        }
        match client.staff(&session).await {
            Err(error) => unavailable(&error),
            Ok(None) => {
                let link = if self.app_url.is_empty() {
                    sign_in_link(&welcome.sign_in.login_path, &request.path, &request.query)
                } else {
                    let back = sign_in_link_back(
                        &welcome.sign_in.login_path,
                        &self.inner.returning,
                        &request.path,
                        &request.query,
                    );
                    format!("{}{back}", self.app_url)
                };
                sign_in_page(&link)
            }
            Ok(Some(card)) => with_cookies(cookies, admin(request, card)).await,
        }
    }
}

/// 503 while the application does not answer.
fn not_ready() -> Response {
    Response::text(
        503,
        "the backoffice is waiting for the application\n\
         help: start the application with --backoffice.wire=true, and check \
         --backoffice.data_url",
    )
    .with_header("retry-after", "5")
}

/// 503 for a wire that failed on this request. The error says what to do;
/// it holds no secret.
fn unavailable(error: &TabError) -> Response {
    Response::text(503, error.to_string()).with_header("retry-after", "5")
}

/// Where the 403 page sends a person to sign in: the application's sign-in
/// page, with the path they asked for as `next`.
pub fn sign_in_link(login_path: &str, path: &str, query: &str) -> String {
    let next = if query.is_empty() {
        path.to_string()
    } else {
        format!("{path}?{query}")
    };
    format!("{login_path}?next={}", encode(&next))
}

/// [`sign_in_link`] for an application on another origin: `next` is the
/// application's `returning` path ([`Gate::return_path`]) with the page
/// asked for as `to`, so the application sends the browser back here
/// after the sign-in.
pub fn sign_in_link_back(login_path: &str, returning: &str, path: &str, query: &str) -> String {
    let page = if query.is_empty() {
        path.to_string()
    } else {
        format!("{path}?{query}")
    };
    let next = format!("{returning}?to={}", encode(&page));
    format!("{login_path}?next={}", encode(&next))
}

/// Checks `[backoffice] app_url`: empty, or an origin, `http` or `https`,
/// a host and an optional port, with no path, query, fragment or user.
/// Answers it with no trailing `/`.
///
/// # Errors
///
/// It is not an origin, with a `help:` line.
pub fn check_app_url(app_url: &str) -> Result<String, String> {
    check_origin(
        "app_url",
        app_url,
        "the application",
        "http://127.0.0.1:3000",
    )
}

/// The 403 page for a request with no member of staff behind it (S11),
/// with `link` to sign in.
fn sign_in_page(link: &str) -> Response {
    let html = format!(
        "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <title>Sign in</title>\n</head>\n<body>\n<main>\n<h1>Sign in</h1>\n\
         <p>This page is for staff. Sign in to see it.</p>\n\
         <p><a href=\"{}\">Sign in</a></p>\n</main>\n</body>\n</html>\n",
        escape(link)
    );
    Response::html(403, html).with_header("cache-control", "no-store")
}

/// Percent-encodes `text` for a query value: every byte but the unreserved
/// characters and `/`.
fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Escapes `text` for an HTML attribute.
fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

tokio::task_local! {
    /// The client of the admin [`building`] builds.
    static BUILDING: WireClient;
}

/// Runs `build` with `client` as the wire the admin it builds reads
/// through: the generated `plugins::admin_panels` asks [`building_client`]
/// and puts the admin's rows, tabs and journal on it. The standalone binary
/// builds its route table inside it, so the door and the admin share one
/// client, and a test builds a binary over a wire of its own.
///
/// A value of this call, not of the process: two binaries in one test each
/// build over their own.
pub fn building<R>(client: WireClient, build: impl FnOnce() -> R) -> R {
    BUILDING.sync_scope(client, build)
}

/// The client [`building`] gave, inside it. `None` everywhere else, the
/// application binary included.
pub fn building_client() -> Option<WireClient> {
    BUILDING.try_with(Clone::clone).ok()
}

/// The section a dotted path is in: `db` for `db.url`.
pub fn section_of(path: &str) -> &str {
    path.split_once('.').map_or(path, |(section, _)| section)
}

/// Whether the standalone binary reads `path`: a key of [`OWN_SECTIONS`].
pub fn reads(path: &str) -> bool {
    OWN_SECTIONS.contains(&section_of(path))
}

/// What the binary says of a flag of another section on its command line.
pub fn foreign_flag(flag: &str, path: &str) -> String {
    format!(
        "`--{flag}` sets `{path}`, and the backoffice binary reads no `[{}]`\n\
         help: pass the backoffice binary only the flags of [admin], [backoffice], [csrf] and \
         [server]: it holds no database URL and runs no plugin of the application",
        section_of(path)
    )
}

/// Refuses a setting the standalone binary must not hold (S2, answer 3 of
/// §8.9.10): a flag or a variable of a section it does not read, and a
/// secret of such a section from any layer. A plain value of another
/// section in a config file passes: one image ships one `config/`, which
/// the application reads too.
///
/// `settings` is every declared setting, as its dotted path and whether it
/// is a secret. A key that no layer sets passes.
///
/// # Errors
///
/// The first setting refused, with a `help:` line.
pub fn refuse_foreign<'a>(
    config: &Config,
    settings: impl IntoIterator<Item = (&'a str, bool)>,
) -> Result<(), String> {
    for (path, secret) in settings {
        if reads(path) {
            continue;
        }
        let section = section_of(path);
        match config.provenance(path) {
            None | Some(Provenance::Default { .. }) => {}
            Some(Provenance::Flag { flag }) => return Err(foreign_flag(flag, path)),
            Some(Provenance::EnvVar { var }) => {
                return Err(format!(
                    "`${var}` sets `{path}`, and the backoffice binary reads no `[{section}]`\n\
                     help: unset ${var} where the backoffice runs: it holds no setting of the \
                     application's plugins, and no database URL"
                ))
            }
            Some(from) if secret => {
                let from = match from {
                    Provenance::File { file, .. } => file.path.display().to_string(),
                    Provenance::Code { file } => file.to_string(),
                    Provenance::Inline { label } => label.to_string(),
                    _ => "a layer".to_string(),
                };
                return Err(format!(
                    "{from} sets the secret `{path}`, and the backoffice binary holds no secret \
                     of `[{section}]`\n\
                     help: run the backoffice with a config file that has no `[{section}]` \
                     secret, such as another <APP>_ENV; `--settings` shows each layer"
                ));
            }
            Some(_) => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_link_carries_the_path_and_the_query() {
        assert_eq!(
            sign_in_link("/account/signin", "/admin/post", "page=2&q=a b"),
            "/account/signin?next=/admin/post%3Fpage%3D2%26q%3Da%20b"
        );
        assert_eq!(
            sign_in_link("/account/signin", "/admin", ""),
            "/account/signin?next=/admin"
        );
    }

    #[test]
    fn the_link_back_names_the_return_and_the_page() {
        assert_eq!(
            sign_in_link_back("/account/signin", "/admin/_return", "/admin/post", "page=2"),
            "/account/signin?next=/admin/_return%3Fto%3D/admin/post%253Fpage%253D2"
        );
    }

    #[test]
    fn an_app_url_is_an_origin() {
        assert_eq!(check_app_url(""), Ok(String::new()));
        assert_eq!(
            check_app_url(" https://example.com/ ").as_deref(),
            Ok("https://example.com")
        );
        assert_eq!(
            check_app_url("http://[::1]:3000").as_deref(),
            Ok("http://[::1]:3000")
        );
        for wrong in [
            "example.com",
            "https://",
            "https://a/b",
            "https://a?b",
            "https://u@a",
        ] {
            assert!(check_app_url(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn the_building_client_is_there_inside_the_call_only() {
        assert!(building_client().is_none());
        let client = WireClient::lazy("http://127.0.0.1:1", None);
        let inside = building(client, || building_client().is_some());
        assert!(inside);
        assert!(building_client().is_none());
    }

    #[test]
    fn a_section_is_the_first_part_of_a_path() {
        assert_eq!(section_of("db.url"), "db");
        assert!(reads("backoffice.data_url"));
        assert!(reads("server.max_body_bytes"));
        assert!(!reads("auth.cookie_name"));
    }
}
