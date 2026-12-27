//! `auth-api-tokens` -- personal API tokens, sent as `Authorization: Bearer`.
//!
//! The crate does the hard part (`brocanth_auth::ApiTokens`): the token
//! format, the digest, the constant-time check, the scopes, revocation and
//! the throttled last use. This module writes the edges: a page under
//! `/account/tokens` that lists, makes and revokes tokens, a hooking plugin
//! whose `bearer` hook turns the header into a `Bearer` on the request
//! state, and `/api/token`, an example route a token reaches.
//!
//! # Decisions
//!
//! * **The hook authenticates; the handler authorizes.** The `bearer` hook
//!   checks the token on every request that sends one, and answers 401 with
//!   `WWW-Authenticate` for a bad one, so no handler sees a request with a
//!   refused token. Which scope a route wants is the handler's call:
//!   `api_tokens::require(ctx, "read")`.
//! * **A bearer request carries no cookie and needs no CSRF token.** The
//!   hook removes the `Cookie` header from a request it authenticated, and
//!   marks it `CsrfExempt`. A page on another site cannot make a browser
//!   send `Authorization`, so there is nothing to forge; and with the
//!   cookie gone, no handler acts on a session the request did not prove.
//!   The token page itself is a session page, and keeps its CSRF check.
//! * **Failed tokens are counted per client address, in the hook.** After
//!   `max_failures` in `window_secs`, every bearer request from that address
//!   answers 429 until the window ends, before any lookup. It counts with
//!   the rate limiter's fixed window (`brocanth_middleware::rate_limit`), so
//!   it needs no `middleware-rate-limit` rule, and a project without that
//!   module is not left open. A valid token resets nothing: the window ends
//!   on its own.
//! * **The prefix and the scopes are code.** `PREFIX` and `SCOPES` in
//!   `src/plugins/api_tokens/mod.rs` are the same in every environment, and
//!   a token made under one prefix must keep working. The prefix starts as
//!   the project name.
//! * **The tokens live in the `auth` store.** One table,
//!   `brocanth_auth_api_tokens`, which `PgStore::migrate` creates beside the
//!   other auth tables, with the same rules: no row-level security, since
//!   the application is the only reader and every query names the account.

use brocanth_scaffold::snippet::{configurable_hooking, settings_derive, Hooking};
use brocanth_scaffold::{
    AgentsSection, Category, Contribution, Dep, Hook, Manifest, Module, PgPool, Project, Scaffold,
    Setting, Slot, Upgrade,
};

use super::uses_postgres;

/// Personal API tokens, as a choice inside `auth`.
pub struct ApiTokens;

impl Module for ApiTokens {
    fn manifest(&self) -> Manifest {
        Manifest::new(
            "auth-api-tokens",
            "personal API tokens: made at /account/tokens, shown once, kept as a digest, sent as Authorization: Bearer",
        )
        .contributes::<AgentsSection>(
            Contribution::new(
                "auth-api-tokens",
                "how a bearer token reaches a handler, and what it may do there",
            ),
            true,
        )
        .category(Category::Routes)
        .category(Category::Middleware)
        .category(Category::Enhancer)
        // 2: with `i18n-routing`, the token pages and `/api/token` keep one
        // URL (docs/i18n-urls.md, U25 and U31).
        // 3: the throttle test judges only a try inside one failure window.
        .revision(3)
        .upgrade(Upgrade::to(
            2,
            "with `i18n-routing`, `/account/tokens`, `/account/tokens/revoke` and `/api/token` say `pub const LOCALIZED: bool = false;`: one URL for every locale, no redirect",
        ))
        .upgrade(Upgrade::to(
            3,
            "`too_many_bad_tokens_from_one_address_wait` tries again from a new address when its requests cross the end of a failure window, so a slow machine does not fail it",
        ))
        .adapts_to(
            "i18n-routing",
            "the token pages and `/api/token` say `pub const LOCALIZED: bool = false;`: one URL for every locale",
        )
        .part_of_but_off("auth")
        .because("the tokens are rows in the store the `auth` plugin opens")
        .needs(
            "auth-screens",
            "the token page shares its helpers, and a new token types the password again at /account/elevate",
        )
        .uses::<PgPool>("accounts are in Postgres, so the generated end-to-end test is left out")
        .hook(
            "bearer",
            "read `Authorization: Bearer`: 401 for a bad token, 429 after too many, the account and its scopes on the request for a good one",
            Hook::required().phase(brocanth_scaffold::Phase::Identify),
        )
        .krate(
            Dep::brocanth("brocanth-auth")
                .feature_with("policy", "policy")
                .note("`Bearer::gate`, a scope as a row predicate, with the policy"),
        )
        .krate(Dep::version("http", "1").note("the 401 and the 429 the bearer hook answers"))
        .asked_in("doors", "Personal API tokens: programs send Authorization: Bearer")
        .after("auth-screens")
        .absent(
            "auth-api-tokens",
            "no API tokens; a program reaches the application only through the pages, with a session cookie",
        )
    }

    fn contribute(&self, project: &Project, s: &mut Scaffold) {
        let (derive, note) = settings_derive(project, "api_tokens");
        let mut plugin = PLUGIN_RS
            .replace("@DERIVE@", &derive)
            .replace("@NOTE@", &note)
            .replace("@PREFIX@", &prefix(project.name));
        if !uses_postgres(project) {
            plugin.push_str(TEST_RS);
            if project.has("i18n-routing") {
                // Inside the test module: before its closing brace.
                plugin.truncate(plugin.trim_end().len() - 1);
                plugin.push_str(TEST_ONE_URL);
            }
        }
        s.file("src/plugins/api_tokens/mod.rs", plugin);
        s.at(Slot::PluginsMod).line("pub mod api_tokens;");
        configurable_hooking(
            s,
            project,
            Hooking {
                key: "auth-api-tokens",
                section: "api_tokens",
                ty: "crate::plugins::api_tokens::BearerTokens",
                config_ty: "crate::plugins::api_tokens::Settings",
                prelude: String::new(),
                adjust: None,
            },
            vec![
                Setting::integer(
                    "max_failures",
                    20,
                    "Bad tokens one address may send in a window, 1 to 10000.",
                )
                .note(
                    "Past it, every bearer request from that address answers 429 until\n\
                     the window ends. Behind a proxy, add `middleware` with trusted proxy\n\
                     headers, or every client shares the proxy's address.",
                ),
                Setting::integer(
                    "window_secs",
                    60,
                    "The window those bad tokens count in, in seconds, 1 to 86400.",
                ),
            ],
        );
        // With `i18n-routing` each page keeps one URL (U25, U31): the
        // account pages for their `Path=/account` cookies, `/api/token`
        // because a program calls it, and a program follows no redirect.
        for (path, text) in PAGES {
            let page = if *path == "src/pages/api/token.rs" {
                super::screens::one_url_because(project, path, text, API_ONE_URL)
            } else {
                super::screens::one_url(project, path, text)
            };
            s.file(*path, page);
        }
        for route in ["/account/tokens", "/account/tokens/revoke", "/api/token"] {
            s.at(Slot::PagesRoutes).line(route);
        }
        s.at(Slot::AgentsSections).block(AGENTS.to_string());
    }
}

/// The token prefix for a project: its name in lowercase letters, digits
/// and `_`, 2 to 24 characters, a letter or digit at each end.
fn prefix(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        let c = c.to_ascii_lowercase();
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            out.push(c);
        } else if !out.ends_with('_') && !out.is_empty() {
            out.push('_');
        }
    }
    out.truncate(24);
    let out = out.trim_end_matches('_').to_string();
    if out.len() < 2 {
        "app".to_string()
    } else {
        out
    }
}

const PLUGIN_RS: &str = r#"//! Personal API tokens: the `bearer` hook that reads
//! `Authorization: Bearer`, the scopes a token may hold, and what a handler
//! calls to ask for one.
//!
//! The pages are `src/pages/account/tokens/`; `src/pages/api/token.rs` is
//! a route a token reaches. Keep three rules when you change them:
//!
//! 1. Show a new token once, in the answer to the form. Never put it in a
//!    link, a log line, a flash message or a mail.
//! 2. Decide what the account may do as for a session, then narrow it with
//!    [`require`] or `Bearer::gate`. A scope never adds to the account.
//! 3. A bearer request carries no cookie: the hook removes it. A route a
//!    token reaches reads [`bearer`], never the session.

use std::net::IpAddr;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use brocanth::plugin_api::{Lifecycle, Plugin, PluginError};
use brocanth::plugin_body::Body;
use brocanth::plugin_context::NoContext;
use brocanth::plugin_hooks::{
    AsyncRequestHook, Flow, HookRegistrar, HookSource, OnAsyncRequest, Request, RequestState,
    Response,
};
use brocanth::plugin_order::{Order, Phase};
use brocanth::plugin_routes::BoxFuture;
use brocanth_auth::{AccountId, ApiTokenInfo, AuthError, Bearer};
use brocanth_middleware::rate_limit::MemoryStore as Counter;

use crate::pages::{Ctx, Error};
use crate::plugins::auth::{Clock, Services, Store};

/// The start of every token, before `_pat_`: a secret scanner finds a
/// leaked token by it. Changing it ends every token made before.
pub const PREFIX: &str = "@PREFIX@";

/// The scopes a token may hold, and what each lets a program do. The page
/// offers them in this order. A scope removed here stops working on the
/// tokens that hold it.
pub const SCOPES: &[(&str, &str)] = &[
    ("read", "read what this account can read"),
    ("write", "change what this account can change"),
];

/// How many bad tokens an address may send before it waits.
///
/// @NOTE@
@DERIVE@
pub struct Settings {
    /// Bad tokens one address may send in a window, 1 to 10000.
    pub max_failures: i64,
    /// The window those bad tokens count in, in seconds, 1 to 86400.
    pub window_secs: i64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            max_failures: 20,
            window_secs: 60,
        }
    }
}

/// The tokens of this application, over the auth store.
///
/// # Errors
/// [`AuthError::Misconfigured`] when [`PREFIX`] or a scope in [`SCOPES`]
/// is not a name a token can carry.
pub fn tokens(auth: &Services) -> Result<brocanth_auth::ApiTokens<Store, Clock>, AuthError> {
    auth.api_tokens(PREFIX, SCOPES.iter().map(|(name, _)| *name))
}

/// The bearer of this request, when it sent a valid token.
pub fn bearer(ctx: &Ctx) -> Option<Bearer> {
    ctx.hooked::<Bearer>().cloned()
}

/// The bearer of this request, when its token holds `scope`: 401 without a
/// token, 403 with one that lacks the scope, each with the
/// `WWW-Authenticate` header RFC 6750 asks for.
pub fn require(ctx: &Ctx, scope: &str) -> Result<Bearer, Error> {
    let Some(bearer) = bearer(ctx) else {
        return Err(unauthenticated());
    };
    if !bearer.allows(scope) {
        return Err(Error::new(
            403,
            format!(
                "this token does not hold the `{scope}` scope\n\
                 help: make a token with it at /account/tokens"
            ),
        )
        .with_header(
            "www-authenticate",
            format!("Bearer realm=\"{PREFIX}\", error=\"insufficient_scope\", scope=\"{scope}\""),
        ));
    }
    Ok(bearer)
}

/// The 401 of a route that wants a token and got none.
pub fn unauthenticated() -> Error {
    Error::new(
        401,
        "this route wants `Authorization: Bearer <token>`\n\
         help: make a token at /account/tokens",
    )
    .with_header("www-authenticate", format!("Bearer realm=\"{PREFIX}\""))
}

/// One token as the list page shows it.
#[derive(Clone, Debug)]
pub struct Row {
    pub id: String,
    pub name: String,
    pub scopes: String,
    pub created: String,
    pub used: String,
    pub state: String,
    /// Whether it still works, so the page offers to revoke it.
    pub active: bool,
}

/// The account's tokens, newest first, as the list page shows them.
pub async fn rows(auth: &Services, account: &AccountId) -> Result<Vec<Row>, Error> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX));
    Ok(tokens(auth)?
        .list(account)
        .await?
        .iter()
        .map(|token| row(token, now))
        .collect())
}

fn row(token: &ApiTokenInfo, now: i64) -> Row {
    let state = match (token.revoked_at, token.expires_at) {
        (Some(at), _) => format!("revoked {}", date(at)),
        (None, Some(at)) if at <= now => format!("expired {}", date(at)),
        (None, Some(at)) => format!("works until {}", date(at)),
        (None, None) => "works until revoked".to_string(),
    };
    Row {
        id: token.id.clone(),
        name: token.name.clone(),
        scopes: token.scopes.join(", "),
        created: date(token.created_at),
        used: token.last_used_at.map_or_else(|| "never".to_string(), date),
        state,
        active: token.is_active(now),
    }
}

/// A Unix time as a UTC date, `2026-12-26`.
fn date(at: i64) -> String {
    // Howard Hinnant's `civil_from_days`.
    let z = at.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

pub struct BearerTokens {
    /// The auth services, set in `before_start`: with accounts in Postgres
    /// they exist only from then, and the hook is installed before.
    services: Arc<OnceLock<Services>>,
    failures: Arc<Counter>,
    max_failures: u64,
    window: Duration,
}

impl Plugin for BearerTokens {
    type Config = Settings;
    type Provides = NoContext;
    const NAME: &'static str = "api_tokens";
    const INSTALLS_HOOKS: bool = true;

    fn new(config: Settings) -> Self {
        // Out of range is caught in `configure`; a negative value reads as
        // 0 here, which it refuses.
        Self {
            services: Arc::new(OnceLock::new()),
            failures: Arc::new(Counter::new()),
            max_failures: u64::try_from(config.max_failures).unwrap_or(0),
            window: Duration::from_secs(u64::try_from(config.window_secs).unwrap_or(0)),
        }
    }

    fn configure(&mut self, _lc: &mut Lifecycle<'_>) -> Result<(), PluginError> {
        if !(1..=10_000).contains(&self.max_failures)
            || !(1..=86_400).contains(&self.window.as_secs())
        {
            return Err(PluginError::new(
                "[api_tokens] max_failures or window_secs is out of range\n\
                 help: set max_failures (1 to 10000) and window_secs (1 to 86400) under \
                 [api_tokens]",
            ));
        }
        Ok(())
    }

    fn before_start(&mut self, lc: &mut Lifecycle<'_>) -> Result<(), PluginError> {
        let services = lc.require_service::<Services>()?.clone();
        // The prefix and the scopes, checked once before the first request.
        if let Err(e) = tokens(&services) {
            return Err(PluginError::new(format!("[api_tokens] {e}")));
        }
        let _ = self.services.set(services);
        Ok(())
    }
}

impl HookSource for BearerTokens {
    type Families = OnAsyncRequest;

    fn install_hooks(&self, registrar: &mut HookRegistrar<'_>) -> Result<(), PluginError> {
        // First in `Identify`, so the cookie is gone before any hook reads
        // a session; after the proxy reader, so the client address is the
        // one a trusted proxy reported. `Guard`, where the CSRF check runs,
        // comes after.
        registrar.request_async(
            "bearer",
            Phase::Identify,
            Order::new().first().after_if_present("proxy-headers.read"),
            Check {
                services: Arc::clone(&self.services),
                failures: Arc::clone(&self.failures),
                max_failures: self.max_failures,
                window: self.window,
            },
        );
        Ok(())
    }
}

/// Reads `Authorization: Bearer`. Nothing to do without one.
struct Check {
    services: Arc<OnceLock<Services>>,
    failures: Arc<Counter>,
    max_failures: u64,
    window: Duration,
}

impl AsyncRequestHook for Check {
    fn before_dispatch<'a>(
        &'a self,
        request: &'a mut Request,
        state: &'a mut RequestState,
    ) -> BoxFuture<'a, Result<Flow, PluginError>> {
        Box::pin(async move {
            let Some(token) = request
                .headers()
                .get("authorization")
                .and_then(|value| value.to_str().ok())
                .and_then(brocanth_auth::bearer_token)
                .map(str::to_string)
            else {
                return Ok(Flow::Continue);
            };
            let Some(auth) = self.services.get() else {
                return Ok(Flow::Continue);
            };
            let client = client(request, state);
            if let Some(key) = &client {
                if self.failures.current(key, self.window) >= self.max_failures {
                    return Ok(Flow::respond(too_many(self.window)));
                }
            }
            let checked = tokens(auth)
                .map_err(|e| PluginError::new(e.to_string()))?
                .authenticate(&token)
                .await;
            match checked {
                Ok(bearer) => {
                    // No session rides along: see the rules at the top.
                    request.headers_mut().remove("cookie");
                    state.insert(brocanth_middleware::CsrfExempt);
                    state.insert(bearer);
                    Ok(Flow::Continue)
                }
                Err(AuthError::InvalidToken) => {
                    if let Some(key) = &client {
                        self.failures.count(key, self.window);
                    }
                    Ok(Flow::respond(invalid()))
                }
                Err(other) => Err(PluginError::new(other.to_string())),
            }
        })
    }
}

/// The key failures count under: the address a trusted proxy reported,
/// else the socket's peer; an IPv6 address by its `/64`, which one client
/// holds whole. `None` when neither is known: one bucket for every unknown
/// caller would let one of them lock out the rest.
fn client(request: &Request, state: &RequestState) -> Option<String> {
    let forwarded = state
        .get::<brocanth_middleware::ClientInfo>()
        .and_then(|info| info.address);
    let address = forwarded.or_else(|| brocanth_middleware::PeerAddress::of(request))?;
    Some(match address {
        IpAddr::V4(v4) => format!("api_tokens:{v4}"),
        IpAddr::V6(v6) => {
            let s = v6.segments();
            format!(
                "api_tokens:{:x}:{:x}:{:x}:{:x}::/64",
                s[0], s[1], s[2], s[3]
            )
        }
    })
}

/// 401 for a token that does not authenticate: one answer for every cause.
fn invalid() -> Response {
    plain(
        401,
        "this bearer token is not valid: unknown, revoked or expired\n\
         help: make a new token at /account/tokens\n",
        (
            "www-authenticate",
            format!("Bearer realm=\"{PREFIX}\", error=\"invalid_token\""),
        ),
    )
}

/// 429 for an address that sent too many bad tokens.
fn too_many(window: Duration) -> Response {
    plain(
        429,
        "too many bad bearer tokens from this address\n\
         help: wait for the seconds in Retry-After, then send a valid token\n",
        ("retry-after", window.as_secs().to_string()),
    )
}

/// A text answer that no cache keeps, with one more header.
fn plain(status: u16, text: &str, (name, value): (&str, String)) -> Response {
    http::Response::builder()
        .status(status)
        .header("content-type", "text/plain; charset=utf-8")
        .header("cache-control", "no-store")
        .header(name, value)
        .body(Body::from(text.as_bytes().to_vec()))
        .expect("a known status, and header values in ASCII")
}
"#;

/// Walks the tokens through the application, with the store in memory.
const TEST_RS: &str = r##"
#[cfg(test)]
mod tests {
    use brocanth::routing::Verb;
    use brocanth_auth::{AccountHolder, AccountId, ApiTokenStore as _, AuthStore as _};
    use brocanth_server::{Request, Response};

    use crate::plugins::auth_screens::testing::{credentials, text, Browser, PASSWORD};

    /// A new account, signed in, whose session typed its password again.
    async fn elevated(browser: &mut Browser, email: &str) -> AccountId {
        let created = browser
            .post("/account/signup", &credentials(email, PASSWORD))
            .await;
        browser.follow(&created).await;
        browser
            .post("/account/signin", &credentials(email, PASSWORD))
            .await;
        let password = format!("password={}", PASSWORD.replace(' ', "+"));
        browser
            .post(
                "/account/elevate",
                &format!("{password}&then=%2Faccount%2Ftokens"),
            )
            .await;
        browser
            .auth()
            .store()
            .account_by_email(&brocanth_auth::EmailAddress::parse(email).expect("an address"))
            .await
            .expect("the store")
            .expect("the account")
            .id
    }

    /// A token for `account`, made without the page.
    async fn token(browser: &Browser, account: &AccountId, scopes: &[&str]) -> String {
        super::tokens(&browser.auth())
            .expect("the tokens")
            .issue(
                &AccountHolder::without_a_session(account.clone()),
                brocanth_auth::NewApiToken {
                    name: "a test".to_string(),
                    scopes: scopes.iter().map(|s| (*s).to_string()).collect(),
                    expires_in: None,
                },
            )
            .await
            .expect("a token")
            .token
            .as_str()
            .to_string()
    }

    /// A request with the token, and with the browser's cookies too.
    async fn bearing(browser: &mut Browser, verb: Verb, path: &str, token: &str) -> Response {
        let request =
            Request::new(verb, path).with_header("authorization", &format!("Bearer {token}"));
        browser.send(request).await
    }

    #[tokio::test]
    async fn the_token_forms_refuse_a_post_without_the_csrf_token() {
        let mut browser = Browser::new().await;
        elevated(&mut browser, "ada@example.com").await;
        for path in ["/account/tokens", "/account/tokens/revoke"] {
            let refused = browser.post_raw(path, "name=x&scope=read&id=x").await;
            assert_eq!(refused.status, 403, "{path}");
        }
    }

    #[tokio::test]
    async fn a_new_token_is_shown_once_and_the_store_keeps_its_digest() {
        let mut browser = Browser::new().await;
        let ada = elevated(&mut browser, "ada@example.com").await;
        let made = browser
            .post("/account/tokens", "name=deploy&scope=read&expires=30")
            .await;
        assert_eq!(made.status, 200);
        assert_eq!(made.header("cache-control"), Some("no-store"));
        let page = text(&made);
        let head = format!("{}_pat_", super::PREFIX);
        let start = page.find(&head).expect("the new token on the page");
        let token: String = page[start..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        let secret = token.rsplit('_').next().expect("a secret").to_string();
        assert_eq!(secret.len(), 64);

        let again = text(&browser.get("/account/tokens").await);
        assert!(again.contains("deploy"), "{again}");
        assert!(!again.contains(&secret), "the token is shown once");

        let stored = browser
            .auth()
            .store()
            .api_tokens_of(&ada)
            .await
            .expect("the store");
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].scopes, ["read"]);
        assert!(
            !format!("{:?}", stored[0]).contains(&secret),
            "a digest, not the token"
        );
        assert_eq!(
            stored[0].digest,
            brocanth_auth::random::sha256(token.as_bytes())
        );
    }

    #[tokio::test]
    async fn making_a_token_wants_a_fresh_password() {
        let mut browser = Browser::new().await;
        let created = browser
            .post("/account/signup", &credentials("ada@example.com", PASSWORD))
            .await;
        browser.follow(&created).await;
        browser
            .post("/account/signin", &credentials("ada@example.com", PASSWORD))
            .await;
        let asked = browser
            .post("/account/tokens", "name=deploy&scope=read")
            .await;
        assert_eq!(
            asked.header("location"),
            Some("/account/elevate?then=/account/tokens")
        );
    }

    #[tokio::test]
    async fn a_token_reaches_a_route_with_its_scope_and_not_without() {
        let mut browser = Browser::new().await;
        let ada = elevated(&mut browser, "ada@example.com").await;
        let reader = token(&browser, &ada, &["read"]).await;
        let writer = token(&browser, &ada, &["write"]).await;

        let read = bearing(&mut browser, Verb::Get, "/api/token", &reader).await;
        assert_eq!(read.status, 200);
        assert!(text(&read).contains(ada.as_str()), "{}", text(&read));

        let refused = bearing(&mut browser, Verb::Get, "/api/token", &writer).await;
        assert_eq!(refused.status, 403);
        assert!(refused
            .header("www-authenticate")
            .is_some_and(|value| value.contains("insufficient_scope")));

        let none = browser.get("/api/token").await;
        assert_eq!(none.status, 401);
        assert!(none
            .header("www-authenticate")
            .is_some_and(|value| value.starts_with("Bearer")));
    }

    #[tokio::test]
    async fn a_revoked_an_expired_and_an_unknown_token_are_401() {
        let mut browser = Browser::new().await;
        let ada = elevated(&mut browser, "ada@example.com").await;
        let revoked = token(&browser, &ada, &["read"]).await;
        let id = revoked.split('_').rev().nth(1).expect("an id").to_string();
        let done = browser
            .post("/account/tokens/revoke", &format!("id={id}"))
            .await;
        assert_eq!(done.header("location"), Some("/account/tokens"));

        // An expired token, written to the store as `issue` would have.
        let expired = format!(
            "{}_pat_{}_{}",
            super::PREFIX,
            "e".repeat(16),
            "1".repeat(64)
        );
        browser
            .auth()
            .store()
            .create_api_token(brocanth_auth::ApiTokenRecord {
                id: "e".repeat(16),
                account: ada.clone(),
                name: "old".to_string(),
                scopes: vec!["read".to_string()],
                digest: brocanth_auth::random::sha256(expired.as_bytes()),
                created_at: 1,
                last_used_at: None,
                expires_at: Some(2),
                revoked_at: None,
            })
            .await
            .expect("the store");
        let unknown = format!(
            "{}_pat_{}_{}",
            super::PREFIX,
            "0".repeat(16),
            "0".repeat(64)
        );

        for bad in [
            revoked.as_str(),
            expired.as_str(),
            unknown.as_str(),
            "nonsense",
        ] {
            let refused = bearing(&mut browser, Verb::Get, "/api/token", bad).await;
            assert_eq!(refused.status, 401, "{bad}");
            assert!(
                refused
                    .header("www-authenticate")
                    .is_some_and(|value| value.contains("invalid_token")),
                "{bad}"
            );
        }
    }

    #[tokio::test]
    async fn a_bearer_request_needs_no_csrf_token_and_carries_no_session() {
        let mut browser = Browser::new().await;
        let ada = elevated(&mut browser, "ada@example.com").await;
        let both = token(&browser, &ada, &["read", "write"]).await;

        // The browser sends its session cookie too; the token page does
        // not see it, because the hook removed it.
        let page = bearing(&mut browser, Verb::Get, "/account/tokens", &both).await;
        assert_eq!(page.status, 303, "a token is not a session");

        // A DELETE with no CSRF token: the token revokes itself.
        let ended = bearing(&mut browser, Verb::Delete, "/api/token", &both).await;
        assert_eq!(ended.status, 204);
        let after = bearing(&mut browser, Verb::Get, "/api/token", &both).await;
        assert_eq!(after.status, 401);
    }

    /// The window the failures count in now, as the counter numbers it:
    /// the Unix time over the window's length. The windows are fixed and
    /// line up with the clock, so a run of requests can cross the end of
    /// one, and the count starts again there.
    fn window_now() -> u64 {
        let length = u64::try_from(super::Settings::default().window_secs).expect("a window");
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("a clock after 1970")
            .as_secs()
            / length
    }

    #[tokio::test]
    async fn too_many_bad_tokens_from_one_address_wait() {
        let mut browser = Browser::new().await;
        let ada = elevated(&mut browser, "ada@example.com").await;
        let good = token(&browser, &ada, &["read"]).await;
        let from = |peer: std::net::SocketAddr, token: &str| {
            let mut request = Request::new(Verb::Get, "/api/token")
                .with_header("authorization", &format!("Bearer {token}"));
            request.peer = Some(peer);
            request
        };
        let bad = format!(
            "{}_pat_{}_{}",
            super::PREFIX,
            "0".repeat(16),
            "0".repeat(64)
        );
        // A run that crosses the end of a window is let through: the count
        // starts again in the next one. Each try comes from its own
        // address, and only a try inside one window is judged. Two tries
        // in a row cross an end only when one of them takes a whole window.
        for host in 1..=3 {
            let peer = std::net::SocketAddr::from(([192, 0, 2, host], 4000));
            let started = window_now();
            for _ in 0..super::Settings::default().max_failures {
                assert_eq!(browser.send(from(peer, &bad)).await.status, 401);
            }
            let waiting = browser.send(from(peer, &good)).await;
            if window_now() != started {
                continue;
            }
            assert_eq!(waiting.status, 429);
            assert!(waiting.header("retry-after").is_some());

            // Another address is not held up.
            let other = std::net::SocketAddr::from(([198, 51, 100, 1], 4000));
            assert_eq!(browser.send(from(other, &good)).await.status, 200);
            return;
        }
        panic!("each try crossed the end of a failure window: one try took a whole window");
    }

    #[test]
    fn the_prefix_and_the_scopes_are_names_a_token_can_carry() {
        let auth = crate::app::build()
            .expect("the application builds")
            .core
            .context()
            .get::<crate::plugins::auth::Services, _>()
            .clone();
        if let Err(e) = super::tokens(&auth) {
            panic!("{e}");
        }
    }
}
"##;

/// What `/api/token` says with `i18n-routing` (U31).
const API_ONE_URL: &str = "
/// One URL for every locale: no locale segment, no redirect. A program
/// calls it, and a client that sends `Authorization` follows no 307 to
/// another path with it.
pub const LOCALIZED: bool = false;
";

/// With `i18n-routing`: the token page and the bearer route answer at the
/// path with no locale segment, and only there.
const TEST_ONE_URL: &str = r##"
    #[tokio::test]
    async fn the_token_page_and_the_bearer_route_keep_one_url() {
        let mut browser = Browser::new().await;
        let ada = elevated(&mut browser, "ada@example.com").await;
        let page = browser.get("/account/tokens").await;
        assert_eq!(page.status, 200, "no redirect to a locale");
        assert_eq!(page.header("location"), None);
        assert_eq!(
            crate::pages::routes::account::tokens::path(),
            "/account/tokens"
        );

        let reader = token(&browser, &ada, &["read"]).await;
        let read = bearing(&mut browser, Verb::Get, "/api/token", &reader).await;
        assert_eq!(read.status, 200, "no redirect to a locale");
        assert_eq!(crate::pages::routes::api::token::path(), "/api/token");
    }
}
"##;

const PAGES: &[(&str, &str)] = &[
    ("src/pages/account/tokens/index.rs", INDEX_RS),
    ("src/pages/account/tokens/revoke.rs", REVOKE_RS),
    ("src/pages/account/tokens/screens.rsx", SCREENS_RSX),
    ("src/pages/api/token.rs", API_TOKEN_RS),
];

const SCREENS_RSX: &str = r#"// The markup of the token page. `csrf` is the hidden input the CSRF hook
// minted for this request, already HTML, so it goes in with `{! }`.

use crate::plugins::api_tokens::Row;

fn Problem(text: &str) -> Element {
    if !text.is_empty() {
        <p role="alert">{text}</p>
    }
}

pub fn Tokens(csrf: &str, token: &str, error: &str, rows: &[Row], scopes: &[(&str, &str)]) -> Element {
    <section>
        <h1>API tokens</h1>
        if !token.is_empty() {
            <p role="status">Your new token. Copy it now: this page will not show it again.</p>
            <p><code>{token}</code></p>
        }
        <Problem text={error} />
        <p>A program sends a token as <code>Authorization: Bearer</code>. It acts as you, and only with the scopes it holds.</p>
        if rows.is_empty() {
            <p>No token yet.</p>
        } else {
            <table>
                <thead>
                    <tr><th>Name</th><th>Id</th><th>Scopes</th><th>Made</th><th>Last used</th><th>State</th><th></th></tr>
                </thead>
                <tbody>
                    for row in rows {
                        <tr>
                            <td>{&row.name}</td>
                            <td><code>{&row.id}</code></td>
                            <td>{&row.scopes}</td>
                            <td>{&row.created}</td>
                            <td>{&row.used}</td>
                            <td>{&row.state}</td>
                            <td>
                                if row.active {
                                    <form method="post" action="/account/tokens/revoke">
                                        {! csrf}
                                        <input type="hidden" name="id" value={&row.id}>
                                        <button>Revoke</button>
                                    </form>
                                }
                            </td>
                        </tr>
                    }
                </tbody>
            </table>
        }
        <h2>A new token</h2>
        <form method="post" action="/account/tokens">
            {! csrf}
            <label>Name <input name="name" maxlength="100" required></label>
            <fieldset>
                <legend>Scopes</legend>
                for (name, what) in scopes {
                    <label><input type="checkbox" name="scope" value={name}> <code>{name}</code>: {what}</label>
                }
            </fieldset>
            <label>Works for
                <select name="expires">
                    <option value="30">30 days</option>
                    <option value="90" selected>90 days</option>
                    <option value="365">a year</option>
                    <option value="never">until I revoke it</option>
                </select>
            </label>
            <button>Make the token</button>
        </form>
    </section>
}
"#;

const INDEX_RS: &str = r#"//! `/account/tokens` -- personal API tokens: the list, a form for a new
//! one, and a new token, shown once.
//!
//! A new token wants a session that typed its password in the last few
//! minutes (`/account/elevate`): a token outlives every session, so a
//! stolen cookie must not mint one. The answer that shows the token is the
//! answer to the form: no redirect, no flash, `Cache-Control: no-store`.

use brocanth_auth::{AccountHolder, AccountId, AuthError, NewApiToken};
use brocanth_middleware::Level;

use crate::pages::{html, views, Ctx, Error, Response};
use crate::plugins::api_tokens::{self as tokens, SCOPES};
use crate::plugins::auth::Services;
use crate::plugins::auth_screens::{self as screens, csrf_field, see_other};

#[derive(zod::Entry)]
pub struct NewToken {
    #[check(zod::Text::new().min(1).max(100))]
    name: String,
    scope: Vec<String>,
    #[text(max = 8)]
    expires: Option<String>,
}

const UNFIT: &str = "Give the token a name, at least one scope and a life.";

pub async fn handle(ctx: &mut Ctx) -> Result<Response, Error> {
    let auth = screens::services(ctx)?;
    let Some(session) = screens::signed_in(ctx, &auth).await else {
        screens::flash(ctx, Level::Info, "Sign in first.");
        return Ok(see_other("/account/signin"));
    };
    page(ctx, &auth, &session.account, "", "", 200).await
}

pub async fn handle_post(ctx: &mut Ctx) -> Result<Response, Error> {
    let auth = screens::services(ctx)?;
    let Some(session) = screens::signed_in(ctx, &auth).await else {
        screens::flash(ctx, Level::Info, "Sign in first.");
        return Ok(see_other("/account/signin"));
    };
    let Ok(holder) = AccountHolder::of(&session) else {
        return Err(Error::new(
            403,
            "an impersonated session cannot make an API token\n\
             help: stop acting as this account first",
        ));
    };
    let Some(form) = screens::form::<NewToken>(ctx)? else {
        return page(ctx, &auth, &session.account, "", UNFIT, 422).await;
    };
    let known = |scope: &String| SCOPES.iter().any(|(name, _)| name == scope);
    let expires_in = match form.expires.as_deref() {
        None | Some("never") => Some(None),
        Some("30") => Some(Some(30 * 86_400)),
        Some("90") => Some(Some(90 * 86_400)),
        Some("365") => Some(Some(365 * 86_400)),
        Some(_) => None,
    };
    let (Some(expires_in), false, true) = (
        expires_in,
        form.name.trim().is_empty(),
        !form.scope.is_empty() && form.scope.iter().all(known),
    ) else {
        return page(ctx, &auth, &session.account, "", UNFIT, 422).await;
    };
    let new = NewApiToken {
        name: form.name,
        scopes: form.scope,
        expires_in,
    };
    match tokens::tokens(&auth)?.issue(&holder, new).await {
        Ok(issued) => {
            let shown = page(ctx, &auth, &session.account, issued.token.as_str(), "", 200).await?;
            Ok(shown.set_header("cache-control", "no-store"))
        }
        Err(AuthError::ElevationRequired) => Ok(see_other("/account/elevate?then=/account/tokens")),
        Err(other) => Err(other.into()),
    }
}

async fn page(
    ctx: &mut Ctx,
    auth: &Services,
    account: &AccountId,
    token: &str,
    error: &str,
    status: u16,
) -> Result<Response, Error> {
    let rows = tokens::rows(auth, account).await?;
    let csrf = csrf_field(ctx);
    let mut page = html!(
        ctx,
        views::account::tokens::screens::Tokens {
            csrf: &csrf,
            token,
            error,
            rows: &rows,
            scopes: SCOPES
        }
    )?;
    page.status = status;
    Ok(page)
}
"#;

const REVOKE_RS: &str = r#"//! `/account/tokens/revoke` -- a token stops working, now.

use brocanth_middleware::Level;

use crate::pages::{Ctx, Error, Response};
use crate::plugins::api_tokens as tokens;
use crate::plugins::auth_screens::{self as screens, see_other};

#[derive(zod::Entry)]
pub struct Revoke {
    #[check(zod::Text::new().min(1).max(32))]
    id: String,
}

pub async fn handle_post(ctx: &mut Ctx) -> Result<Response, Error> {
    let auth = screens::services(ctx)?;
    let Some(session) = screens::signed_in(ctx, &auth).await else {
        screens::flash(ctx, Level::Info, "Sign in first.");
        return Ok(see_other("/account/signin"));
    };
    let revoked = match screens::form::<Revoke>(ctx)? {
        Some(form) => {
            tokens::tokens(&auth)?
                .revoke(&session.account, &form.id)
                .await?
        }
        None => false,
    };
    if revoked {
        screens::flash(
            ctx,
            Level::Success,
            "The token is revoked. A program that sends it gets 401 from now on.",
        );
    } else {
        screens::flash(ctx, Level::Info, "That token was revoked already.");
    }
    Ok(see_other("/account/tokens"))
}
"#;

const API_TOKEN_RS: &str = r#"//! `/api/token` -- the token of this request: a route a program reaches
//! with `Authorization: Bearer`, to copy for routes of your own.
//!
//! GET wants the `read` scope and answers the account and the scopes as
//! JSON. DELETE revokes the token that sent it, whatever its scopes: a
//! program that finds its token leaked can end it. Neither reads the
//! session: a bearer request carries none.

use crate::pages::{Ctx, Error, Response};
use crate::plugins::api_tokens as tokens;
use crate::plugins::auth_screens as screens;

pub fn handle(ctx: &mut Ctx) -> Result<Response, Error> {
    let bearer = tokens::require(ctx, "read")?;
    // Ids and scope names hold no character JSON escapes, so `{:?}` quotes
    // them as JSON does.
    let scopes: Vec<String> = bearer.scopes().map(|s| format!("{s:?}")).collect();
    let body = format!(
        "{{\"account\":{:?},\"token\":{:?},\"scopes\":[{}]}}\n",
        bearer.account().as_str(),
        bearer.token_id(),
        scopes.join(",")
    );
    Ok(Response::ok(body)
        .with_header("content-type", "application/json")
        .with_header("cache-control", "no-store"))
}

pub async fn handle_delete(ctx: &mut Ctx) -> Result<Response, Error> {
    let bearer = tokens::bearer(ctx).ok_or_else(tokens::unauthenticated)?;
    let auth = screens::services(ctx)?;
    tokens::tokens(&auth)?
        .revoke(bearer.account(), bearer.token_id())
        .await?;
    Ok(Response::empty(204))
}
"#;

const AGENTS: &str = "\n\
    ## Personal API tokens\n\
    \n\
    A program sends `Authorization: Bearer <token>`. The `bearer` hook in\n\
    `src/plugins/api_tokens/mod.rs` checks the token, answers 401 for a bad\n\
    one, and puts a `brocanth_auth::Bearer` (the account and the scopes) on\n\
    the request. People make and revoke tokens at `/account/tokens`;\n\
    `src/pages/api/token.rs` is a route a token reaches.\n\
    \n\
    Rules when you write a route for tokens:\n\
    \n\
    - Call `api_tokens::require(ctx, \"<scope>\")` first. Decide what the\n\
    \x20 account may do as for a session, then narrow it by the scope\n\
    \x20 (`Bearer::gate` in a policy). A scope never adds to the account.\n\
    - Read the `Bearer`, never the session: a bearer request has no cookie,\n\
    \x20 and needs no CSRF token.\n\
    - Show a new token once. Never put it in a link, a log, a flash or a\n\
    \x20 mail. New scopes go in `SCOPES`; never change `PREFIX`.\n";

#[cfg(test)]
mod tests {
    use super::prefix;

    #[test]
    fn the_prefix_is_the_project_name_as_a_token_can_carry_it() {
        assert_eq!(prefix("my-blog"), "my_blog");
        assert_eq!(prefix("MyShop2"), "myshop2");
        assert_eq!(prefix("--a--b--"), "a_b");
        assert_eq!(prefix("x"), "app");
        assert_eq!(
            prefix("a-very-long-project-name-that-goes-on"),
            "a_very_long_project_name"
        );
    }
}
