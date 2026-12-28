//! The route cache: whole GET responses, served from the cache without
//! running the handler.
//!
//! A plugin with two hooks. The request hook looks the response up and
//! answers with it on a hit. The response hook takes a copy of what the
//! handler produced, and the request hook's `after_dispatch` stores that
//! copy when the finished response says it is safe to store.
//!
//! ```no_run
//! # use std::sync::Arc;
//! # use std::time::Duration;
//! # use brocanth_cache::{PgCache, Tag};
//! use brocanth::plugin_api::Plugin;
//! use brocanth::plugin_app::AppBuilder;
//! use brocanth_cache::route::{RouteCache, RouteCacheConfig, RouteRule};
//!
//! # async fn example(cache: PgCache) -> Result<(), Box<dyn std::error::Error>> {
//! let routes = RouteCacheConfig::new(Arc::new(cache))
//!     .rule(RouteRule::path("/", Duration::from_secs(60)))
//!     .rule(
//!         RouteRule::prefix("/posts/", Duration::from_secs(300))
//!             .tags([Tag::table("posts")?])
//!             .vary([http::header::ACCEPT_LANGUAGE]),
//!     );
//! let app = AppBuilder::new()
//!     .plugin_hooking(RouteCache::new(routes))
//!     .build()?;
//! # let _ = app;
//! # Ok(())
//! # }
//! ```
//!
//! # What is never stored
//!
//! The rules are deny-first. A response is stored only when **all** of these
//! hold:
//!
//! * the request is a `GET` and a [`RouteRule`] matches its path;
//! * the request carries no `Authorization` header and no session cookie,
//!   unless the rule says [`RouteRule::allow_authenticated`];
//! * the status is `200`;
//! * the body is buffered. A stream is never stored: there is no body in hand
//!   to store;
//! * the handler's response sets no cookie;
//! * the response's `Cache-Control` does not say `no-store` or `private`,
//!   as the handler wrote it **and** as it leaves after every hook (see
//!   [Order](#order)). The CSRF hook says `private` on a page that holds a
//!   token;
//! * the final status is `200` (or the `304` that conditional GET made of
//!   it): a response hook that failed leaves a `500`;
//! * the response's `Vary`, as the handler wrote it, names only headers
//!   that are in the key: the host, the rule's [`vary`](RouteRule::vary)
//!   headers, and the headers a hook's [`Variance`] input read. `Vary: *`
//!   and, for example, `Vary: Cookie` are never stored: the key cannot
//!   tell those requests apart;
//! * the response's `Vary`, as it leaves after every hook, names only those
//!   headers or headers a hook declared [reapplied](Variance::reapplied)
//!   (see [Order](#order));
//! * the stored form fits under [`Cache::max_value_bytes`].
//!
//! A handler opts one response out with `Cache-Control: private`, and adds
//! tags at run time with the [`TAGS_HEADER`] header. The hook removes that
//! header before the response leaves.
//!
//! # The key
//!
//! The method, the path, the query string (unless
//! [`RouteRule::ignore_query`], or only some parameters with
//! [`RouteRule::query_params`]), the host the request names, and the value of
//! each header the rule [varies](RouteRule::vary) on, and each
//! [`Variance`] input a hook declared before the lookup (`@locale=fr`,
//! `@dp=1`). Every part is escaped, so a header value cannot impersonate
//! another part. A key over [`MAX_KEY_BYTES`] is not cached, and nor is a
//! request with an [unkeyed](Variance::unkeyed) input.
//!
//! The path, the query and the host are the ones the client sent: the
//! [`ClientUri`] a hook recorded when it rewrote the URI. The `i18n` hook
//! takes `/fr` off `/fr/about` before the lookup, so `/fr/about` and
//! `/en/about` reach the same route; they are two entries all the same. A
//! rule still matches the route (`/about`), and the `route:` tag is the
//! route's, so one invalidation drops every locale of a page.
//!
//! The host is in the key, so an application that serves several hosts
//! (tenant subdomains, one domain per locale) never serves one host's page
//! on another. Put the proxy-headers middleware before this hook when a
//! proxy rewrites `Host`.
//!
//! Every distinct query string is a distinct entry, so a loop over
//! `/?x=<random>` writes one entry per request until the TTLs run out. A
//! rule whose page reads one or two parameters names them with
//! [`RouteRule::query_params`], and every other parameter then shares one
//! entry. A page with typed search params names its keys with
//! [`RouteRule::search_keys`] (`routes::<page>::SEARCH_KEYS`), and the
//! order of the request's keys then makes no new entry either. The default keeps the whole query string, because a page that
//! paginates with `?page=2` must not serve page 1 from the cache.
//!
//! # Order
//!
//! Both hooks are in `Phase::Cache`. A response passes `Cache` first, so the
//! store runs **before** any hook that rewrites the body (the flash message
//! in `Identify`, compression and `ETag` in `Encode`), and no plugin names
//! another. On a hit those hooks run again over the stored body, so the
//! store must hold the handler's own bytes.
//!
//! So the store takes its copy there: the handler's head and bytes, before
//! any hook adds to them. A header that a hook in a later phase adds on
//! the way out (the CSRF cookie, compression's `Vary`) is never in the
//! copy, and on a hit the hook adds its own for the new visitor. A cached
//! page cannot carry one visitor's `Set-Cookie` to another.
//!
//! What a later hook knows about the handler's page is another matter.
//! The CSRF hook knows that the page holds this visitor's token, and the
//! store cannot see that from the handler's head. So the copy is written
//! only in `after_dispatch`, once the response is final, and only when no
//! hook has said `Cache-Control: private` or `no-store` by then. That is
//! the one signal a later hook gives the store: a page for one visitor
//! only. See `docs/cache.md` §2, decision C1.
//!
//! A later `Vary` is judged there too, and a hook writes it for one of
//! two reasons. Compression's `Accept-Encoding` and CORS's `Origin` name a
//! change the hook makes on the way out, again on every hit: the stored
//! bytes do not differ by them, and the hook declares them
//! [reapplied](Variance::reapplied). The `i18n` hook's `Accept-Language`
//! and dp-swap's `DP-Partial` name an input the handler read: the stored
//! bytes differ by them. Those hooks declare what they read as a
//! [`Variance`] input before the lookup, so the key holds it and a hit
//! answers with the right variant. A late `Vary` that names any other
//! header stops the write: a miss, never a wrong page. See
//! `docs/cache.md` §2, decision C2.
//!
//! # What it does about failure
//!
//! A cache error on lookup is a miss that is not stored: the handler serves
//! the page and the hook writes one warning to standard error. A route cache
//! is an optimisation, and a Redis outage must not turn every cached page
//! into a 500. ([`crate::fetch`] fails instead, because its caller can decide
//! what to do; a page cannot.)
//!
//! The store runs after the response is final, on a spawned task, and a
//! failed store is a later miss. It needs a Tokio runtime; without one the
//! hook stores nothing. At most [`DEFAULT_MAX_PENDING_STORES`] stores run at
//! once (see [`RouteCacheConfig::max_pending_stores`]); a response that finds
//! them all busy is not stored.
//!
//! # Single flight
//!
//! Concurrent misses on one key run the handler once in a process. The
//! first miss leads: it runs the handler. A miss that finds a leader for its
//! key waits, at most [`RouteCacheConfig::single_flight_wait`], and gets the
//! leader's copy, as a hit would. The leader shares its copy only when the
//! copy is written, so only a response that passed every rule above: a
//! `private` page, a page with a cookie or an error is never shared. When
//! the leader's response is not stored, or the leader fails, panics or is
//! cancelled, or the wait runs out, each waiter runs the handler itself.
//!
//! The flight is per process. Each instance runs the handler at most once
//! per key at a time; a page that must run once across the fleet wants
//! [`CacheExt::fetch`](crate::CacheExt::fetch) inside its handler. See
//! `docs/cache.md` §2, decision C4.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use brocanth::plugin_api::{Plugin, PluginError};
use brocanth::plugin_body::Body;
use brocanth::plugin_context::NoContext;
use brocanth::plugin_hooks::{
    AsyncRequestHook, BodyShape, Both, ClientUri, Flow, HookRegistrar, HookSource, OnAsyncRequest,
    OnResponse, Request, RequestState, Response, ResponseHead, ResponseHook, Variance,
};
use brocanth::plugin_order::{Order, Phase};
use brocanth::plugin_routes::BoxFuture;
use http::header::{HeaderMap, HeaderName, HeaderValue};

use crate::cache::Cache;
use crate::key::{Key, Namespace, MAX_KEY_BYTES};
use crate::tag::Tag;

/// The response header a handler sets to add tags to a cached response:
/// `brocanth-cache-tags: posts, posts:42`. Comma-separated. The hook removes
/// it from every response, cached or not.
pub const TAGS_HEADER: &str = "brocanth-cache-tags";

/// The response header that says what the route cache did: `hit` or `miss`.
///
/// `miss` is set when the store takes its copy. A later hook that says
/// `Cache-Control: private` still stops the write, so a `miss` is not
/// always stored.
pub const STATUS_HEADER: &str = "brocanth-cache";

/// The default namespace for stored responses.
pub const DEFAULT_NAMESPACE: &str = "routes";

/// How many stores may run at once by default. A store holds a copy of the
/// response, so this bounds the memory a burst of misses can pin.
pub const DEFAULT_MAX_PENDING_STORES: usize = 64;

/// How long a miss waits for the leader on its key by default: five
/// seconds, the same as [`FetchPolicy::wait_for`](crate::FetchPolicy).
pub const DEFAULT_SINGLE_FLIGHT_WAIT: Duration = Duration::from_secs(5);

/// The tag every stored response carries: `route:{path}`.
///
/// Invalidate it to drop every cached variant of one path, whatever its query
/// string and vary headers.
///
/// # Errors
/// [`CacheError::InvalidTag`](crate::CacheError::InvalidTag) for a path over
/// [`MAX_TAG_BYTES`](crate::MAX_TAG_BYTES).
pub fn path_tag(path: &str) -> crate::Result<Tag> {
    Tag::new(format!("route:{path}"))
}

// ---------------------------------------------------------------------------
// Configuration
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
enum PathMatch {
    Exact(String),
    Prefix(String),
}

impl PathMatch {
    fn matches(&self, path: &str) -> bool {
        match self {
            Self::Exact(p) => path == p,
            Self::Prefix(p) => path.starts_with(p.as_str()),
        }
    }
}

/// Which paths are cached, for how long, and under which tags.
#[derive(Clone, Debug)]
pub struct RouteRule {
    path: PathMatch,
    ttl: Duration,
    tags: Vec<Tag>,
    vary: Vec<HeaderName>,
    authenticated: bool,
    query: Query,
}

/// What of the query string goes into the key.
#[derive(Clone, Debug)]
enum Query {
    All,
    None,
    Only(Vec<String>),
    /// The named parameters, in the order of the list, not the request's.
    Search(Vec<String>),
}

impl RouteRule {
    fn with(path: PathMatch, ttl: Duration) -> Self {
        Self {
            path,
            ttl,
            tags: Vec::new(),
            vary: Vec::new(),
            authenticated: false,
            query: Query::All,
        }
    }

    /// One path, exactly.
    pub fn path(path: impl Into<String>, ttl: Duration) -> Self {
        Self::with(PathMatch::Exact(path.into()), ttl)
    }

    /// Every path that starts with `prefix`.
    pub fn prefix(prefix: impl Into<String>, ttl: Duration) -> Self {
        Self::with(PathMatch::Prefix(prefix.into()), ttl)
    }

    /// Stores every response under this rule with these tags.
    #[must_use]
    pub fn tags(mut self, tags: impl IntoIterator<Item = Tag>) -> Self {
        self.tags.extend(tags);
        self
    }

    /// Keys the response on the values of these request headers as well.
    ///
    /// `Accept-Language` for a translated page, `Accept-Encoding` when a
    /// hook before this one compresses.
    #[must_use]
    pub fn vary(mut self, headers: impl IntoIterator<Item = HeaderName>) -> Self {
        self.vary.extend(headers);
        self
    }

    /// Caches the response for a request with credentials too.
    ///
    /// Off by default. Turn it on only for a route whose response does not
    /// depend on who asks: every user is then served the first user's page.
    #[must_use]
    pub fn allow_authenticated(mut self) -> Self {
        self.authenticated = true;
        self
    }

    /// Leaves the query string out of the key, so `/?utm_source=x` and `/`
    /// share one entry.
    #[must_use]
    pub fn ignore_query(mut self) -> Self {
        self.query = Query::None;
        self
    }

    /// Keys on these query parameters only, in the order the request gives
    /// them. Every other parameter is left out, so `/?page=2&utm_source=x`
    /// and `/?page=2` share one entry, and a random parameter cannot make a
    /// new one.
    #[must_use]
    pub fn query_params(mut self, names: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.query = Query::Only(names.into_iter().map(Into::into).collect());
        self
    }

    /// Keys on the search params a page declares, and on nothing else of
    /// the query: `routes::posts::SEARCH_KEYS`, which `pages!` emits for a
    /// page with `pub type SearchParams = ..;` (`docs/tanstack.md`, T38).
    ///
    /// As [`RouteRule::query_params`], and the pairs go into the key in the
    /// order of `keys`, so `?page=2&tag=x` and `?tag=x&page=2` share one
    /// entry. Two pairs of one key keep their order: `tag=a&tag=b` is a
    /// list, and its order is part of the value.
    ///
    /// A page that reads more than its struct (a table's own keys) needs
    /// those keys too, or two different pages share one entry.
    #[must_use]
    pub fn search_keys(mut self, keys: impl IntoIterator<Item = impl AsRef<str>>) -> Self {
        self.query = Query::Search(
            keys.into_iter()
                .map(|key| key.as_ref().to_owned())
                .collect(),
        );
        self
    }
}

/// The route cache's configuration: the cache, the rules, and the order of
/// the two hooks.
pub struct RouteCacheConfig {
    cache: Arc<dyn Cache>,
    namespace: Namespace,
    rules: Vec<RouteRule>,
    session_cookies: Option<Vec<String>>,
    max_pending_stores: usize,
    single_flight_wait: Duration,
    request_order: Order,
    response_order: Order,
}

impl RouteCacheConfig {
    /// No rules, the [`DEFAULT_NAMESPACE`], and any cookie counted as a
    /// session.
    pub fn new(cache: Arc<dyn Cache>) -> Self {
        Self {
            cache,
            namespace: Namespace::new(DEFAULT_NAMESPACE).expect("a valid namespace literal"),
            rules: Vec::new(),
            session_cookies: None,
            max_pending_stores: DEFAULT_MAX_PENDING_STORES,
            single_flight_wait: DEFAULT_SINGLE_FLIGHT_WAIT,
            request_order: Order::new(),
            response_order: Order::new(),
        }
    }

    /// Stores responses in this namespace instead.
    #[must_use]
    pub fn namespace(mut self, namespace: Namespace) -> Self {
        self.namespace = namespace;
        self
    }

    /// Adds a rule. The first rule that matches a path wins.
    #[must_use]
    pub fn rule(mut self, rule: RouteRule) -> Self {
        self.rules.push(rule);
        self
    }

    /// Counts only these cookies as credentials.
    ///
    /// By default any `Cookie` header makes a request authenticated, which
    /// also stops caching for a visitor who carries an analytics cookie.
    /// Naming the session cookie lets those visitors share the cache.
    #[must_use]
    pub fn session_cookies(mut self, names: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.session_cookies = Some(names.into_iter().map(Into::into).collect());
        self
    }

    /// How many stores may run at once. A response that finds them all busy
    /// is served and not stored. [`DEFAULT_MAX_PENDING_STORES`] by default.
    #[must_use]
    pub fn max_pending_stores(mut self, max: usize) -> Self {
        self.max_pending_stores = max;
        self
    }

    /// How long a miss waits for the request that already runs the handler
    /// for its key (see [Single flight](self#single-flight)). When the wait
    /// runs out, the miss runs the handler itself.
    /// [`DEFAULT_SINGLE_FLIGHT_WAIT`] by default. `Duration::ZERO` turns
    /// single flight off: every miss runs the handler.
    ///
    /// Set it a little above the slowest handler under a cached rule. A
    /// shorter wait makes the waiters give up and run the handler anyway.
    #[must_use]
    pub fn single_flight_wait(mut self, wait: Duration) -> Self {
        self.single_flight_wait = wait;
        self
    }

    /// Where the lookup hook sits inside `Phase::Cache` of the request
    /// chain.
    #[must_use]
    pub fn request_order(mut self, order: Order) -> Self {
        self.request_order = order;
        self
    }

    /// Where the store hook sits inside `Phase::Cache` of the response
    /// chain. See the module documentation on order.
    #[must_use]
    pub fn response_order(mut self, order: Order) -> Self {
        self.response_order = order;
        self
    }
}

// ---------------------------------------------------------------------------
// The plugin
// ---------------------------------------------------------------------------

/// The route cache as a plugin. Register it with
/// `AppBuilder::plugin_hooking`.
pub struct RouteCache {
    inner: Arc<Inner>,
    request_order: Order,
    response_order: Order,
}

struct Inner {
    cache: Arc<dyn Cache>,
    namespace: Namespace,
    rules: Vec<RouteRule>,
    session_cookies: Option<Vec<String>>,
    max_pending_stores: usize,
    pending_stores: Arc<AtomicUsize>,
    single_flight_wait: Duration,
    flights: Arc<Flights>,
}

impl Plugin for RouteCache {
    type Config = RouteCacheConfig;
    type Provides = NoContext;
    const NAME: &'static str = "route_cache";
    const INSTALLS_HOOKS: bool = true;

    fn new(config: RouteCacheConfig) -> Self {
        Self {
            inner: Arc::new(Inner {
                cache: config.cache,
                namespace: config.namespace,
                rules: config.rules,
                session_cookies: config.session_cookies,
                max_pending_stores: config.max_pending_stores,
                pending_stores: Arc::new(AtomicUsize::new(0)),
                single_flight_wait: config.single_flight_wait,
                flights: Arc::default(),
            }),
            request_order: config.request_order,
            response_order: config.response_order,
        }
    }
}

impl HookSource for RouteCache {
    type Families = Both<OnAsyncRequest, OnResponse>;

    fn install_hooks(&self, registrar: &mut HookRegistrar<'_>) -> Result<(), PluginError> {
        // `Cache` both ways: the lookup runs after every guard, and on the
        // way out the store copies the handler's page before any other
        // phase writes into it. The lookup's `after_dispatch` writes the
        // copy once every hook has had its say.
        registrar.request_async(
            "lookup",
            Phase::Cache,
            self.request_order.clone(),
            Lookup(self.inner.clone()),
        );
        registrar.response(
            "store",
            Phase::Cache,
            self.response_order.clone(),
            Store(self.inner.clone()),
        );
        Ok(())
    }
}

/// What the lookup leaves for the store, on a miss that may be stored.
struct Pending {
    key: Key,
    ttl: Duration,
    tags: Vec<Tag>,
    /// The request headers the key holds besides the host: the rule's
    /// `vary` headers and those a hook's [`Variance`] input read.
    keyed: Vec<HeaderName>,
    /// The handler's response in its stored form, once the store hook has
    /// taken it. `after_dispatch` writes it, or drops it.
    copy: Option<Vec<u8>>,
}

/// One running store. Gives its place back when the store ends.
struct StoreSlot(Arc<AtomicUsize>);

impl StoreSlot {
    /// A place among `max` running stores, or `None` when all are taken.
    fn take(count: &Arc<AtomicUsize>, max: usize) -> Option<Self> {
        count
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < max).then_some(n + 1)
            })
            .ok()
            .map(|_| Self(count.clone()))
    }
}

impl Drop for StoreSlot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// What a leader hands its waiters: `None` while it runs, then its copy in
/// the stored form. A leader with nothing to share sends nothing, and the
/// channel closes when it goes away.
type Shared = Option<Arc<[u8]>>;

/// The keys whose handler runs now in this process, each with the channel
/// its waiters watch. Keyed by the full key text.
#[derive(Default)]
struct Flights(Mutex<HashMap<String, tokio::sync::watch::Receiver<Shared>>>);

/// Where a miss stands in the flight for its key.
enum Seat {
    /// The first miss: it runs the handler.
    Lead(Leader),
    /// A later miss: it waits on the leader's channel.
    Wait(tokio::sync::watch::Receiver<Shared>),
}

impl Flights {
    fn join(self: &Arc<Self>, key: &str) -> Seat {
        let mut map = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(rx) = map.get(key) {
            return Seat::Wait(rx.clone());
        }
        let (tx, rx) = tokio::sync::watch::channel(None);
        map.insert(key.to_owned(), rx);
        Seat::Lead(Leader {
            flights: self.clone(),
            key: key.to_owned(),
            tx,
        })
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.0.lock().map(|m| m.len()).unwrap_or(0)
    }
}

/// The leader's place in a flight, kept in the request state. Dropping it,
/// on any path (a response not stored, an error, a panic that unwinds, a
/// cancelled request), removes the flight and closes the channel, so no
/// waiter waits for a leader that is gone.
struct Leader {
    flights: Arc<Flights>,
    key: String,
    tx: tokio::sync::watch::Sender<Shared>,
}

impl Leader {
    /// Hands the copy to the waiters, and ends the flight.
    fn share(self, value: Arc<[u8]>) {
        self.tx.send_replace(Some(value));
    }
}

impl Drop for Leader {
    fn drop(&mut self) {
        let mut map = self
            .flights
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Only this leader's own flight: a later leader on the same key has
        // its own channel.
        if map
            .get(&self.key)
            .is_some_and(|rx| rx.same_channel(&self.tx.subscribe()))
        {
            map.remove(&self.key);
        }
    }
}

/// Ends this request's part in a store: nothing is copied, and the waiters
/// of a leader run the handler themselves.
fn give_up(state: &mut RequestState) {
    state.take::<Pending>();
    state.take::<Leader>();
}

impl Inner {
    fn rule_for(&self, path: &str) -> Option<&RouteRule> {
        self.rules.iter().find(|rule| rule.path.matches(path))
    }

    /// Whether the request carries credentials.
    fn is_authenticated(&self, headers: &HeaderMap) -> bool {
        if headers.contains_key(http::header::AUTHORIZATION) {
            return true;
        }
        let cookies = headers.get_all(http::header::COOKIE);
        match &self.session_cookies {
            None => cookies
                .iter()
                .any(|v| !v.as_bytes().trim_ascii().is_empty()),
            Some(names) => cookies.iter().any(|value| {
                value
                    .as_bytes()
                    .split(|b| *b == b';')
                    .filter_map(|pair| pair.split(|b| *b == b'=').next())
                    .any(|name| names.iter().any(|n| n.as_bytes() == name.trim_ascii()))
            }),
        }
    }
}

/// The key text for a request under a rule, before it becomes a [`Key`].
///
/// The path, the query and the host are the ones the client sent
/// ([`ClientUri`]): a hook that rewrote the URI (the `i18n` hook takes
/// `/fr` off `/fr/about`) must not make two URLs share one entry.
fn key_text(rule: &RouteRule, request: &Request, state: &RequestState) -> String {
    let client = ClientUri::of(request, state);
    let mut out = String::from("GET ");
    escape_into(&mut out, client.path().as_bytes());
    if let Some(query) = client.query() {
        match &rule.query {
            Query::All => {
                out.push('?');
                escape_into(&mut out, query.as_bytes());
            }
            Query::None => {}
            Query::Only(names) => {
                let kept: Vec<&str> = query
                    .split('&')
                    .filter(|pair| {
                        let name = pair_name(pair);
                        names.iter().any(|n| *n == name)
                    })
                    .collect();
                if !kept.is_empty() {
                    out.push('?');
                    escape_into(&mut out, kept.join("&").as_bytes());
                }
            }
            Query::Search(names) => {
                let pairs: Vec<(String, &str)> = query
                    .split('&')
                    .map(|pair| (pair_name(pair), pair))
                    .collect();
                let kept: Vec<&str> = names
                    .iter()
                    .flat_map(|name| {
                        pairs
                            .iter()
                            .filter(move |(decoded, _)| decoded == name)
                            .map(|(_, pair)| *pair)
                    })
                    .collect();
                if !kept.is_empty() {
                    out.push('?');
                    escape_into(&mut out, kept.join("&").as_bytes());
                }
            }
        }
    }
    // The host, always: one host's page must not answer for another.
    out.push_str(" | host=");
    if let Some(host) = request_host(request, client) {
        escape_into(&mut out, host.to_ascii_lowercase().as_bytes());
    }
    for name in &rule.vary {
        out.push_str(" | ");
        out.push_str(name.as_str());
        out.push('=');
        for (i, value) in request.headers().get_all(name).iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            escape_into(&mut out, value.as_bytes());
        }
    }
    // What the hooks that ran before the lookup handed the handler, in the
    // form they chose (`locale=fr`, not the whole `Accept-Language`). `@`
    // is in no header name, so an input cannot pass for a `vary` header.
    if let Some(inputs) = Variance::of(state).and_then(Variance::key) {
        for (name, value) in inputs {
            out.push_str(" | @");
            escape_into(&mut out, name.as_bytes());
            out.push('=');
            escape_into(&mut out, value.as_bytes());
        }
    }
    out
}

/// The request headers a key under `rule` holds besides the host: the
/// rule's `vary` headers, and every header a declared input read.
fn keyed_headers(rule: &RouteRule, state: &RequestState) -> Vec<HeaderName> {
    let mut keyed = rule.vary.clone();
    if let Some(variance) = Variance::of(state) {
        keyed.extend(variance.input_headers().cloned());
    }
    keyed
}

/// The host the request names: the client URI's authority (HTTP/2), else
/// `Host`.
fn request_host<'a>(request: &'a Request, client: &'a http::Uri) -> Option<&'a str> {
    client
        .authority()
        .map(http::uri::Authority::as_str)
        .or_else(|| {
            request
                .headers()
                .get(http::header::HOST)
                .and_then(|v| v.to_str().ok())
        })
}

/// Appends `bytes`, with `%`, `|` and every byte that is not printable ASCII
/// written as `%XX`. So the separators in [`key_text`] cannot appear inside a
/// part, and two different requests cannot spell one key.
fn escape_into(out: &mut String, bytes: &[u8]) {
    for &b in bytes {
        if b == b'%' || b == b'|' || !(0x20..0x7f).contains(&b) {
            out.push_str(&format!("%{b:02X}"));
        } else {
            out.push(char::from(b));
        }
    }
}

/// The name of one `name=value` pair, decoded as a page's reader decodes it
/// (`+` is a space, `%XX` a byte). Compared decoded, so `?pa%67e=5` is the
/// parameter `page`: kept raw, it would fall out of the key while the page
/// still read it, and page 5 would be stored as the page with no `page`.
fn pair_name(pair: &str) -> String {
    let raw = pair.split('=').next().unwrap_or("").as_bytes();
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        let hex = |b: u8| char::from(b).to_digit(16);
        match raw[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < raw.len() => match (hex(raw[i + 1]), hex(raw[i + 2])) {
                (Some(hi), Some(lo)) => {
                    out.push(u8::try_from(hi * 16 + lo).unwrap_or(b'%'));
                    i += 2;
                }
                _ => out.push(b'%'),
            },
            other => out.push(other),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

// ---------------------------------------------------------------------------
// The lookup
// ---------------------------------------------------------------------------

struct Lookup(Arc<Inner>);

impl AsyncRequestHook for Lookup {
    fn before_dispatch<'a>(
        &'a self,
        request: &'a mut Request,
        state: &'a mut RequestState,
    ) -> BoxFuture<'a, Result<Flow, PluginError>> {
        Box::pin(async move {
            let inner = &self.0;
            if request.method() != http::Method::GET {
                return Ok(Flow::Continue);
            }
            let Some(rule) = inner.rule_for(request.uri().path()) else {
                return Ok(Flow::Continue);
            };
            if !rule.authenticated && inner.is_authenticated(request.headers()) {
                return Ok(Flow::Continue);
            }
            // A hook said the answer depends on a header in a way no key
            // can hold: neither looked up nor stored.
            if Variance::of(state).is_some_and(|v| v.key().is_none()) {
                return Ok(Flow::Continue);
            }
            let text = key_text(rule, request, state);
            if text.len() > MAX_KEY_BYTES {
                return Ok(Flow::Continue);
            }
            let key = inner
                .namespace
                .key(text)
                .map_err(|e| {
                    PluginError::new(format!(
                        "route cache: {e}\n\
                         help: shorten the key the rule builds from the request, or leave the route out of the rule"
                    ))
                })?;

            let stored = match inner.cache.get(&key).await {
                Ok(stored) => stored,
                Err(e) => {
                    // A miss that is not stored: the handler serves the page.
                    eprintln!(
                        "warning: route cache: {e}; serving {} without the cache\n\
                         help: check that the cache backend answers; its readiness check shows it",
                        request.uri().path()
                    );
                    return Ok(Flow::Continue);
                }
            };
            if let Some(response) = stored.as_deref().and_then(decode) {
                return Ok(Flow::respond(response));
            }

            // Single flight: the first miss on the key leads, a later one
            // waits for the leader's copy. A waiter that gets none runs the
            // handler as a plain miss.
            if !inner.single_flight_wait.is_zero() {
                match inner.flights.join(key.as_str()) {
                    Seat::Lead(leader) => {
                        state.insert(leader);
                    }
                    Seat::Wait(mut rx) => {
                        let shared = tokio::time::timeout(
                            inner.single_flight_wait,
                            rx.wait_for(Option::is_some),
                        )
                        .await
                        .ok()
                        .and_then(Result::ok)
                        .and_then(|value| value.clone());
                        if let Some(response) = shared.as_deref().and_then(decode) {
                            return Ok(Flow::respond(response));
                        }
                    }
                }
            }

            let mut tags = rule.tags.clone();
            if let Ok(tag) = path_tag(request.uri().path()) {
                tags.push(tag);
            }
            state.insert(Pending {
                key,
                ttl: rule.ttl,
                tags,
                keyed: keyed_headers(rule, state),
                copy: None,
            });
            Ok(Flow::Continue)
        })
    }

    /// Writes the copy the store hook took, when the finished response
    /// still allows it. Here and not in the store hook, because a hook in
    /// a later phase may have said by now that the page is for one visitor
    /// only, or that it varies on a header the key does not hold (see
    /// [Order](self#order)).
    fn after_dispatch(&self, _request: &Request, response: &Response, state: &mut RequestState) {
        // Taken on every path: a leader that returns before `share` drops
        // here, and its waiters run the handler themselves.
        let leader = state.take::<Leader>();
        let Some(Pending {
            key,
            ttl,
            tags,
            keyed,
            copy: Some(value),
        }) = state.take::<Pending>()
        else {
            return;
        };
        if !committable(
            response.status(),
            response.headers(),
            &keyed,
            Variance::of(state),
        ) {
            return;
        }
        // The copy passed every rule a stored page passes, so the waiters
        // get what a hit would give them, and nothing more (decision C4).
        let value: Arc<[u8]> = value.into();
        if let Some(leader) = leader {
            // The flight ends here, not when the store lands: a store that
            // hangs must not keep serving this copy past an invalidation.
            leader.share(value.clone());
        }
        let inner = &self.0;
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        // Every place taken: this response is not stored, rather than one
        // more task holding one more copy of a response.
        let Some(slot) = StoreSlot::take(&inner.pending_stores, inner.max_pending_stores) else {
            return;
        };
        let cache = inner.cache.clone();
        runtime.spawn(async move {
            let _slot = slot;
            // Best effort: the response has already gone, and a failed store
            // is a later miss.
            let _ = cache.set_tagged(&key, &value, ttl, &tags).await;
        });
    }
}

// ---------------------------------------------------------------------------
// The store
// ---------------------------------------------------------------------------

struct Store(Arc<Inner>);

/// Whether the handler's response may be copied, judged on its head alone.
/// `keyed` is the request headers the key holds besides the host.
fn storable(head: &ResponseHead, keyed: &[HeaderName]) -> bool {
    if head.status != http::StatusCode::OK {
        return false;
    }
    if head.headers.contains_key(http::header::SET_COOKIE) {
        return false;
    }
    if !varies_only_on(&head.headers, |name| keyed.contains(name)) {
        return false;
    }
    !for_one_visitor(&head.headers)
}

/// Whether the copy may be written, judged on the response as it left,
/// after every hook. The handler's head already passed [`storable`]; what
/// is left to judge is what a later hook added.
///
/// A later hook's `Vary` passes when it names a header the key holds
/// (`keyed`, fixed at the lookup), or one a hook declared
/// [reapplied](Variance::reapplied): a header whose change that hook makes
/// again on every hit. Any other header may change the handler's bytes,
/// and the key cannot tell those requests apart (decision C2).
fn committable(
    status: http::StatusCode,
    headers: &HeaderMap,
    keyed: &[HeaderName],
    variance: Option<&Variance>,
) -> bool {
    // A 304 is conditional GET answering the client that has the page;
    // the copy holds the 200 the handler wrote. A 500 is a hook that
    // failed after the copy was taken.
    (status == http::StatusCode::OK || status == http::StatusCode::NOT_MODIFIED)
        && !for_one_visitor(headers)
        && varies_only_on(headers, |name| {
            keyed.contains(name) || variance.is_some_and(|v| v.is_reapplied(name))
        })
}

/// Whether `Cache-Control` says `no-store` or `private`, in any form: a
/// `private` that names fields is read as `private` for the whole response.
fn for_one_visitor(headers: &HeaderMap) -> bool {
    headers
        .get_all(http::header::CACHE_CONTROL)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(|directive| directive.split('=').next().unwrap_or("").trim())
        .any(|d| d.eq_ignore_ascii_case("no-store") || d.eq_ignore_ascii_case("private"))
}

/// Whether every header the response's `Vary` names is the host or passes
/// `allowed`. A response that varies on anything else (`*`, `Cookie`)
/// differs between requests that share one key, so it cannot be stored.
fn varies_only_on(headers: &HeaderMap, allowed: impl Fn(&HeaderName) -> bool) -> bool {
    headers.get_all(http::header::VARY).iter().all(|value| {
        let Ok(text) = value.to_str() else {
            return false;
        };
        text.split(',')
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .all(|name| match HeaderName::from_bytes(name.as_bytes()) {
                Ok(name) => name == http::header::HOST || allowed(&name),
                Err(_) => false,
            })
    })
}

/// Removes [`TAGS_HEADER`] and answers the tags it named.
fn take_header_tags(headers: &mut HeaderMap) -> Vec<Tag> {
    let name = HeaderName::from_static(TAGS_HEADER);
    let mut tags = Vec::new();
    // `remove` would drop every value after the first.
    if let http::header::Entry::Occupied(entry) = headers.entry(&name) {
        for value in entry.remove_entry_mult().1 {
            let Ok(text) = value.to_str() else { continue };
            tags.extend(
                text.split(',')
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                    .filter_map(|t| Tag::new(t).ok()),
            );
        }
    }
    tags
}

impl ResponseHook for Store {
    fn on_headers(
        &self,
        _request: &Request,
        head: &mut ResponseHead,
        body: BodyShape<'_>,
        state: &mut RequestState,
    ) -> Result<(), PluginError> {
        let header_tags = take_header_tags(&mut head.headers);
        if state.get::<Pending>().is_none() {
            // A hit, an uncached route, or a request this cache refused.
            return Ok(());
        }
        // A stream is never stored, and neither is anything the head rules
        // out. `on_body` finds nothing pending and does nothing.
        let head_ok = state
            .get::<Pending>()
            .is_some_and(|pending| storable(head, &pending.keyed));
        if body.is_streaming() || !head_ok {
            give_up(state);
            return Ok(());
        }
        if let Some(pending) = state.get_mut::<Pending>() {
            pending.tags.extend(header_tags);
        }
        head.headers
            .insert(STATUS_HEADER, HeaderValue::from_static("miss"));
        Ok(())
    }

    fn on_body(
        &self,
        _request: &Request,
        head: &mut ResponseHead,
        body: &mut Vec<u8>,
        state: &mut RequestState,
    ) -> Result<(), PluginError> {
        // The copy is taken here, before a later hook rewrites the body or
        // adds a header for this visitor. It is written, or dropped, in the
        // lookup's `after_dispatch`.
        if state.get::<Pending>().is_none() {
            return Ok(());
        }
        let value = encode(&head.headers, body);
        if value.len() > self.0.cache.max_value_bytes() {
            give_up(state);
            return Ok(());
        }
        if let Some(pending) = state.get_mut::<Pending>() {
            pending.copy = Some(value);
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// The stored form
// ---------------------------------------------------------------------------

const MAGIC: &[u8; 4] = b"BRC1";

/// Headers that describe one transfer, not the response. The transport sets
/// the framing ones again.
fn is_per_transfer(name: &HeaderName) -> bool {
    name == http::header::CONTENT_LENGTH
        || name == http::header::TRANSFER_ENCODING
        || name == http::header::CONNECTION
        || name == http::header::DATE
        || name.as_str() == STATUS_HEADER
}

/// `BRC1`, a header count, each header as a length-prefixed name and value,
/// then the body. The status is always 200, so it is not stored.
fn encode(headers: &HeaderMap, body: &[u8]) -> Vec<u8> {
    let kept: Vec<(&HeaderName, &HeaderValue)> = headers
        .iter()
        .filter(|(n, _)| !is_per_transfer(n))
        .collect();
    let mut out = Vec::with_capacity(body.len() + 64 * kept.len() + 8);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&(kept.len() as u32).to_be_bytes());
    for (name, value) in kept {
        out.extend_from_slice(&(name.as_str().len() as u32).to_be_bytes());
        out.extend_from_slice(name.as_str().as_bytes());
        out.extend_from_slice(&(value.as_bytes().len() as u32).to_be_bytes());
        out.extend_from_slice(value.as_bytes());
    }
    out.extend_from_slice(body);
    out
}

/// The response [`encode`] wrote, or `None` for bytes it did not write. A
/// value this cannot read is a miss, and the next store overwrites it.
fn decode(bytes: &[u8]) -> Option<Response> {
    let rest = bytes.strip_prefix(MAGIC)?;
    let (count, mut rest) = take_u32(rest)?;
    let mut headers = HeaderMap::new();
    for _ in 0..count {
        let (len, r) = take_u32(rest)?;
        let (name, r) = r.split_at_checked(len as usize)?;
        let (len, r) = take_u32(r)?;
        let (value, r) = r.split_at_checked(len as usize)?;
        headers.append(
            HeaderName::from_bytes(name).ok()?,
            HeaderValue::from_bytes(value).ok()?,
        );
        rest = r;
    }
    let mut response = Response::new(Body::from(rest.to_vec()));
    *response.headers_mut() = headers;
    response
        .headers_mut()
        .insert(STATUS_HEADER, HeaderValue::from_static("hit"));
    Some(response)
}

fn take_u32(bytes: &[u8]) -> Option<(u32, &[u8])> {
    let (head, rest) = bytes.split_at_checked(4)?;
    Some((u32::from_be_bytes(head.try_into().ok()?), rest))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(uri: &str, headers: &[(&str, &str)]) -> Request {
        let mut builder = http::Request::builder().uri(uri);
        for (n, v) in headers {
            builder = builder.header(*n, *v);
        }
        builder.body(Vec::new()).unwrap()
    }

    /// The key of a request no hook rewrote.
    fn key(rule: &RouteRule, request: &Request) -> String {
        key_text(rule, request, &RequestState::new())
    }

    #[test]
    fn the_key_is_the_uri_the_client_sent_not_the_rewritten_one() {
        let rule = RouteRule::prefix("/", Duration::from_secs(1));
        let mut state = RequestState::new();
        let mut fr = request("https://a.example/fr/about?page=2", &[]);
        ClientUri::record(&mut state, fr.uri());
        // As the `i18n` hook rewrites it: no segment, and no authority.
        *fr.uri_mut() = "/about?page=2".parse().unwrap();
        assert_eq!(
            key_text(&rule, &fr, &state),
            "GET /fr/about?page=2 | host=a.example"
        );
        assert_eq!(key(&rule, &fr), "GET /about?page=2 | host=");
    }

    fn head(status: u16, headers: &[(&str, &str)]) -> ResponseHead {
        let mut builder = http::Response::builder().status(status);
        for (n, v) in headers {
            builder = builder.header(*n, *v);
        }
        builder.body(()).unwrap().into_parts().0
    }

    fn inner(session_cookies: Option<Vec<String>>) -> Inner {
        struct Never;
        #[async_trait::async_trait]
        impl Cache for Never {
            fn max_value_bytes(&self) -> usize {
                0
            }
            async fn migrate(&self) -> crate::Result<()> {
                unreachable!()
            }
            async fn get(&self, _: &Key) -> crate::Result<Option<Vec<u8>>> {
                unreachable!()
            }
            async fn set(&self, _: &Key, _: &[u8], _: Duration) -> crate::Result<()> {
                unreachable!()
            }
            async fn set_tagged(
                &self,
                _: &Key,
                _: &[u8],
                _: Duration,
                _: &[Tag],
            ) -> crate::Result<()> {
                unreachable!()
            }
            async fn invalidate_tags(&self, _: &[Tag]) -> crate::Result<u64> {
                unreachable!()
            }
            async fn add(&self, _: &Key, _: &[u8], _: Duration) -> crate::Result<bool> {
                unreachable!()
            }
            async fn delete(&self, _: &Key) -> crate::Result<bool> {
                unreachable!()
            }
            async fn clear(&self, _: &Namespace) -> crate::Result<u64> {
                unreachable!()
            }
            async fn lease(&self, _: &Key, _: Duration) -> crate::Result<bool> {
                unreachable!()
            }
            async fn release_lease(&self, _: &Key) -> crate::Result<()> {
                unreachable!()
            }
            async fn purge_expired(&self, _: u64) -> crate::Result<u64> {
                unreachable!()
            }
        }
        Inner {
            cache: Arc::new(Never),
            namespace: Namespace::new("routes").unwrap(),
            rules: vec![
                RouteRule::path("/", Duration::from_secs(1)),
                RouteRule::prefix("/posts/", Duration::from_secs(1)),
            ],
            session_cookies,
            max_pending_stores: 2,
            pending_stores: Arc::new(AtomicUsize::new(0)),
            single_flight_wait: DEFAULT_SINGLE_FLIGHT_WAIT,
            flights: Arc::default(),
        }
    }

    #[test]
    fn a_leader_that_goes_away_ends_its_flight_and_closes_the_channel() {
        let flights = Arc::new(Flights::default());
        let Seat::Lead(leader) = flights.join("k") else {
            panic!("the first miss leads");
        };
        let Seat::Wait(rx) = flights.join("k") else {
            panic!("a second miss waits");
        };
        assert!(matches!(flights.join("other"), Seat::Lead(_)));
        drop(leader);
        assert_eq!(flights.len(), 0, "no flight is left behind");
        assert!(rx.has_changed().is_err(), "the waiter sees the leader gone");
        assert!(
            matches!(flights.join("k"), Seat::Lead(_)),
            "the next miss leads"
        );
    }

    #[test]
    fn a_shared_copy_reaches_a_waiter_after_the_leader_is_gone() {
        let flights = Arc::new(Flights::default());
        let Seat::Lead(leader) = flights.join("k") else {
            panic!("the first miss leads");
        };
        let Seat::Wait(rx) = flights.join("k") else {
            panic!("a second miss waits");
        };
        leader.share(Arc::from(&b"copy"[..]));
        assert_eq!(flights.len(), 0);
        assert_eq!(rx.borrow().as_deref(), Some(&b"copy"[..]));
    }

    #[test]
    fn the_first_matching_rule_wins_and_a_path_outside_every_rule_has_none() {
        let inner = inner(None);
        assert!(matches!(
            inner.rule_for("/").map(|r| &r.path),
            Some(PathMatch::Exact(_))
        ));
        assert!(matches!(
            inner.rule_for("/posts/1").map(|r| &r.path),
            Some(PathMatch::Prefix(_))
        ));
        assert!(inner.rule_for("/about").is_none());
    }

    #[test]
    fn a_header_value_cannot_impersonate_another_part_of_the_key() {
        let rule = RouteRule::path("/", Duration::from_secs(1))
            .vary([HeaderName::from_static("a"), HeaderName::from_static("b")]);
        let one = key(&rule, &request("/", &[("a", "x | b=y"), ("b", "")]));
        let two = key(&rule, &request("/", &[("a", "x"), ("b", "y | b=")]));
        assert_ne!(one, two);
        assert!(one.contains("%7C"), "{one}");
    }

    #[test]
    fn the_query_is_in_the_key_unless_the_rule_ignores_it() {
        let keep = RouteRule::path("/", Duration::from_secs(1));
        let drop = keep.clone().ignore_query();
        let r = request("/?page=2", &[]);
        assert_eq!(key(&keep, &r), "GET /?page=2 | host=");
        assert_eq!(key(&drop, &r), "GET / | host=");
    }

    #[test]
    fn only_the_named_query_params_are_in_the_key() {
        let rule = RouteRule::path("/", Duration::from_secs(1)).query_params(["page"]);
        assert_eq!(
            key(&rule, &request("/?utm=1&page=2&x=9", &[])),
            "GET /?page=2 | host="
        );
        assert_eq!(key(&rule, &request("/?x=9", &[])), "GET / | host=");
    }

    #[test]
    fn only_the_search_keys_vary_the_key_in_their_declared_order() {
        // As `routes::posts::SEARCH_KEYS` gives them.
        const SEARCH_KEYS: &[&str] = &["tag", "page"];
        let rule = RouteRule::path("/posts", Duration::from_secs(1)).search_keys(SEARCH_KEYS);
        let canonical = key(&rule, &request("/posts?tag=rust&page=2", &[]));
        assert_eq!(canonical, "GET /posts?tag=rust&page=2 | host=");
        // Another order, and keys the page does not read: one entry.
        for other in [
            "/posts?page=2&tag=rust",
            "/posts?utm_source=x&page=2&fbclid=y&tag=rust",
        ] {
            assert_eq!(key(&rule, &request(other, &[])), canonical, "{other}");
        }
        // A value of a declared key is a new entry.
        assert_ne!(
            key(&rule, &request("/posts?tag=rust&page=3", &[])),
            canonical
        );
        // A list keeps its order; only declared keys.
        assert_eq!(
            key(&rule, &request("/posts?page=1&tag=b&x=1&tag=a", &[])),
            "GET /posts?tag=b&tag=a&page=1 | host="
        );
        assert_eq!(
            key(&rule, &request("/posts?x=9", &[])),
            "GET /posts | host="
        );
        // An encoded name is the name the page reads, so it stays in the
        // key: page 5 is never stored as the page with no `page`.
        assert_eq!(
            key(&rule, &request("/posts?pa%67e=5", &[])),
            "GET /posts?pa%2567e=5 | host="
        );
    }

    #[test]
    fn a_named_query_param_is_matched_by_its_decoded_name() {
        let rule = RouteRule::path("/", Duration::from_secs(1)).query_params(["page"]);
        assert_eq!(
            key(&rule, &request("/?pa%67e=2&x=1", &[])),
            "GET /?pa%2567e=2 | host="
        );
    }

    #[test]
    fn the_host_is_in_the_key() {
        let rule = RouteRule::path("/", Duration::from_secs(1));
        let a = key(&rule, &request("/", &[("host", "a.example")]));
        let b = key(&rule, &request("/", &[("host", "B.example")]));
        assert_eq!(a, "GET / | host=a.example");
        assert_eq!(b, "GET / | host=b.example");
        // A host cannot borrow part of the path: the separator is escaped.
        let c = key(&rule, &request("/x", &[("host", "a.example | host=")]));
        assert!(c.contains("%7C"), "{c}");
    }

    #[test]
    fn stores_beyond_the_bound_are_refused_until_one_ends() {
        let count = Arc::new(AtomicUsize::new(0));
        let one = StoreSlot::take(&count, 2).expect("a first place");
        let _two = StoreSlot::take(&count, 2).expect("a second place");
        assert!(StoreSlot::take(&count, 2).is_none());
        drop(one);
        assert!(StoreSlot::take(&count, 2).is_some());
    }

    #[test]
    fn authorization_or_any_cookie_counts_as_credentials_by_default() {
        let inner = inner(None);
        assert!(inner.is_authenticated(request("/", &[("authorization", "Bearer x")]).headers()));
        assert!(inner.is_authenticated(request("/", &[("cookie", "_ga=1")]).headers()));
        assert!(!inner.is_authenticated(request("/", &[]).headers()));
    }

    #[test]
    fn named_session_cookies_let_other_cookies_share_the_cache() {
        let inner = inner(Some(vec!["sid".into()]));
        assert!(!inner.is_authenticated(request("/", &[("cookie", "_ga=1; theme=dark")]).headers()));
        assert!(inner.is_authenticated(request("/", &[("cookie", "_ga=1; sid=abc")]).headers()));
    }

    #[test]
    fn only_a_plain_200_without_cookies_or_private_directives_is_storable() {
        assert!(storable(&head(200, &[("content-type", "text/html")]), &[]));
        assert!(storable(
            &head(200, &[("cache-control", "public, max-age=60")]),
            &[]
        ));
        assert!(!storable(&head(404, &[]), &[]));
        assert!(!storable(&head(302, &[]), &[]));
        assert!(!storable(&head(200, &[("set-cookie", "a=b")]), &[]));
        assert!(!storable(&head(200, &[("cache-control", "no-store")]), &[]));
        assert!(!storable(
            &head(200, &[("cache-control", "max-age=0, Private")]),
            &[]
        ));
    }

    #[test]
    fn a_hook_that_says_private_or_fails_after_the_copy_stops_the_write() {
        let ok = http::StatusCode::OK;
        let commits = |status, headers: &[(&str, &str)]| {
            committable(status, &head(200, headers).headers, &[], None)
        };
        assert!(commits(ok, &[]));
        assert!(commits(http::StatusCode::NOT_MODIFIED, &[]));
        // A hook's own cookie is not in the copy.
        assert!(commits(ok, &[("set-cookie", "a=b")]));
        assert!(!commits(ok, &[("cache-control", "private")]));
        assert!(!commits(ok, &[("cache-control", "max-age=0, no-store")]));
        assert!(!commits(http::StatusCode::INTERNAL_SERVER_ERROR, &[]));
    }

    #[test]
    fn a_late_vary_commits_only_when_the_key_holds_it_or_a_hook_reapplies_it() {
        use http::header::{ACCEPT_ENCODING, ACCEPT_LANGUAGE};
        let ok = http::StatusCode::OK;
        let headers = |vary| head(200, &[("vary", vary)]).headers;
        let mut state = RequestState::new();
        Variance::reapplied(&mut state, [ACCEPT_ENCODING]);
        let variance = Variance::of(&state);

        // Undeclared: the handler's bytes may differ by it.
        assert!(!committable(ok, &headers("Cookie"), &[], None));
        assert!(!committable(
            ok,
            &headers("*"),
            &[ACCEPT_LANGUAGE],
            variance
        ));
        // In the key, or reapplied by the hook that wrote it.
        assert!(committable(
            ok,
            &headers("Accept-Language"),
            &[ACCEPT_LANGUAGE],
            None
        ));
        assert!(committable(ok, &headers("accept-encoding"), &[], variance));
        assert!(committable(
            ok,
            &headers("Accept-Language, Accept-Encoding"),
            &[ACCEPT_LANGUAGE],
            variance
        ));
        // One header outside both is enough to refuse.
        assert!(!committable(
            ok,
            &headers("Accept-Encoding, Cookie"),
            &[ACCEPT_LANGUAGE],
            variance
        ));
    }

    #[test]
    fn a_declared_input_is_in_the_key_and_an_unkeyed_one_has_no_key() {
        let rule = RouteRule::path("/", Duration::from_secs(1));
        let mut state = RequestState::new();
        Variance::input(&mut state, "locale", "fr", [http::header::ACCEPT_LANGUAGE]);
        Variance::input(
            &mut state,
            "dp",
            "1",
            [HeaderName::from_static("dp-partial")],
        );
        let r = request("/", &[("accept-language", "fr-CH, fr;q=0.9")]);
        // The value the hook chose, not the header, and sorted by name.
        assert_eq!(
            key_text(&rule, &r, &state),
            "GET / | host= | @dp=1 | @locale=fr"
        );
        assert_eq!(
            keyed_headers(&rule, &state),
            [
                http::header::ACCEPT_LANGUAGE,
                HeaderName::from_static("dp-partial")
            ]
        );
    }

    #[test]
    fn a_response_that_varies_on_a_header_outside_the_key_is_not_storable() {
        let lang = [http::header::ACCEPT_LANGUAGE];
        let varies = head(200, &[("vary", "Accept-Language")]);
        assert!(!storable(&varies, &[]), "the rule has no vary");
        assert!(storable(&varies, &lang), "the rule varies on it");
        assert!(!storable(&head(200, &[("vary", "Cookie")]), &lang));
        assert!(!storable(&head(200, &[("vary", "*")]), &lang));
        assert!(!storable(
            &head(200, &[("vary", "accept-language, cookie")]),
            &lang
        ));
        assert!(storable(&head(200, &[("vary", "Host")]), &[]));
    }

    #[test]
    fn a_stored_response_comes_back_with_its_headers_and_body_and_says_hit() {
        let mut headers = HeaderMap::new();
        headers.insert("content-type", HeaderValue::from_static("text/html"));
        headers.append("link", HeaderValue::from_static("</a.css>"));
        headers.append("link", HeaderValue::from_static("</b.css>"));
        headers.insert("content-length", HeaderValue::from_static("5"));
        let bytes = encode(&headers, b"hello");

        let response = decode(&bytes).expect("decodes");
        assert_eq!(response.status(), http::StatusCode::OK);
        assert_eq!(response.headers()["content-type"], "text/html");
        assert_eq!(response.headers().get_all("link").iter().count(), 2);
        assert!(!response.headers().contains_key("content-length"));
        assert_eq!(response.headers()[STATUS_HEADER], "hit");
        assert_eq!(response.body().buffered(), Some(&b"hello"[..]));
    }

    #[test]
    fn bytes_the_encoder_did_not_write_are_a_miss() {
        assert!(decode(b"").is_none());
        assert!(decode(b"BRC1\x00\x00\x00\x01\x00").is_none());
        assert!(decode(b"<html>").is_none());
    }

    #[test]
    fn the_tags_header_is_read_and_removed() {
        let mut h = head(
            200,
            &[(TAGS_HEADER, "posts, posts:1"), (TAGS_HEADER, "users:2")],
        );
        let tags = take_header_tags(&mut h.headers);
        let names: Vec<&str> = tags.iter().map(Tag::as_str).collect();
        assert_eq!(names, ["posts", "posts:1", "users:2"]);
        assert!(!h.headers.contains_key(TAGS_HEADER));
    }
}
