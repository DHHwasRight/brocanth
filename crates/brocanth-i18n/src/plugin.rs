//! The two plugins.
//!
//! Two and not one, because they need two different registrations and an
//! application may want only the first:
//!
//! - [`I18n`] puts a [`Negotiator`] on the context. A handler reads it with
//!   `ctx.provided::<Negotiator<Locale>, _>()` and negotiates from the
//!   headers and query the context already carries. Registered with
//!   `.plugin(..)`.
//! - [`I18nHook`] negotiates once per request in a request hook, puts the
//!   [`Negotiated`] in the request's extensions and in the request state, and
//!   writes `Content-Language` and `Vary` on the way out. It also puts the
//!   [`Negotiated`] on the context, so a page reads it with
//!   `ctx.provided::<Negotiated<Locale>, _>()`. Registered with
//!   `.plugin_hooking(..)`, which widens the application's hook record.
//!
//! A single plugin that did both would force `.plugin_hooking` on an
//! application that only wants the context value. A generated project
//! registers [`I18nHook`]: it runs the hook pipeline, and a hook in another
//! crate (the `gtag` banner) needs the locale before the page is rendered.

use brocanth::plugin_api::{Lifecycle, Plugin, PluginError};
use brocanth::plugin_context::{ContextBuilder, ContextItem, ProvidesContext};
use brocanth::plugin_hooks::{
    BodyShape, Both, ClientUri, Flow, HookRegistrar, HookSource, OnRequest, OnResponse, Request,
    RequestHook, RequestState, ResponseHead, ResponseHook, Variance,
};
use brocanth::plugin_order::{Order, Phase};
use http::header::{
    HeaderValue, ACCEPT, CONTENT_LANGUAGE, COOKIE, LOCATION, SET_COOKIE, UPGRADE, VARY,
};
use http::Method;

use crate::negotiate::{
    prefixed, Current, Locales, Negotiated, Negotiator, NegotiatorConfig, Source,
};

impl<L: Locales> ContextItem for Negotiator<L> {}

impl<L: Locales> ContextItem for Negotiated<L> {}

impl<L: Locales> Negotiator<L> {
    /// The locale for an `http` request: its query string, every `Cookie`
    /// header and every `Accept-Language` header.
    pub fn negotiate_request<B>(&self, request: &http::Request<B>) -> Negotiated<L> {
        let headers = request.headers();
        self.negotiate_all(
            request.uri().query().unwrap_or(""),
            headers.get_all(COOKIE).iter().filter_map(text),
            headers
                .get_all(http::header::ACCEPT_LANGUAGE)
                .iter()
                .filter_map(text),
        )
    }
}

fn text(value: &HeaderValue) -> Option<&str> {
    value.to_str().ok()
}

/// Puts a [`Negotiator`] on the per-request context.
pub struct I18n<L> {
    negotiator: Negotiator<L>,
}

impl<L: Locales> Plugin for I18n<L> {
    type Config = NegotiatorConfig;
    type Provides = ProvidesContext<Negotiator<L>>;
    /// Not `i18n`: that is the hook's name, the one a generated project
    /// registers and the `[i18n]` section it reads.
    const NAME: &'static str = "i18n-context";

    fn new(config: NegotiatorConfig) -> Self {
        Self {
            negotiator: Negotiator::new(config),
        }
    }

    fn configure(&mut self, _lc: &mut Lifecycle<'_>) -> Result<(), PluginError> {
        self.negotiator.check().map_err(PluginError::new)
    }

    fn provide(&self, cx: &mut ContextBuilder) {
        // An `Arc` clone: the configuration is shared, not copied.
        cx.insert(self.negotiator.clone());
    }
}

/// Negotiates in a request hook, and says which language the response is in.
pub struct I18nHook<L> {
    negotiator: Negotiator<L>,
}

impl<L: Locales> Plugin for I18nHook<L> {
    type Config = NegotiatorConfig;
    /// The locale of the request, on the typed context. A hook cannot read
    /// the context, which is built after the hooks ran: a hook in another
    /// crate reads [`Current`] from the request state.
    type Provides = ProvidesContext<Negotiated<L>>;
    /// Also the configuration section and the flag prefix:
    /// `--i18n.default=fr`. Another crate's hook that reads [`Current`]
    /// orders itself after `i18n.negotiate`.
    const NAME: &'static str = "i18n";
    const INSTALLS_HOOKS: bool = true;

    fn new(config: NegotiatorConfig) -> Self {
        Self {
            negotiator: Negotiator::new(config),
        }
    }

    /// Also puts the [`Negotiator`] in the services, so a plugin that
    /// writes URLs at startup (the sitemap, robots.txt) writes one per
    /// locale with [`Negotiator::localized`]. Register it before them.
    fn configure(&mut self, lc: &mut Lifecycle<'_>) -> Result<(), PluginError> {
        self.negotiator.check().map_err(PluginError::new)?;
        lc.services_mut().insert(self.negotiator.clone());
        Ok(())
    }

    /// A context with no request (`announce!`, a test) gets the default
    /// locale.
    fn provide(&self, cx: &mut ContextBuilder) {
        cx.insert(Negotiated {
            locale: self.negotiator.default_locale(),
            source: Source::Default,
        });
    }

    /// The locale the `negotiate` hook chose. Without it (the hook is off),
    /// the request's own query, cookie and header decide here.
    fn provide_for_request(
        &self,
        request: &Request,
        state: &RequestState,
        cx: &mut ContextBuilder,
    ) {
        let negotiated = state
            .get::<Negotiated<L>>()
            .copied()
            .unwrap_or_else(|| self.negotiator.negotiate_request(request));
        cx.insert(negotiated);
    }
}

impl<L: Locales> HookSource for I18nHook<L> {
    type Families = Both<OnRequest, OnResponse>;

    fn install_hooks(&self, registrar: &mut HookRegistrar<'_>) -> Result<(), PluginError> {
        registrar.request(
            "negotiate",
            Phase::Identify,
            Order::new(),
            Negotiate {
                negotiator: self.negotiator.clone(),
            },
        );
        let config = self.negotiator.config();
        // Only a choice the query or the path made is written: a cookie the
        // request already carried needs no answer, and `Accept-Language` is
        // not a choice the visitor made on this site.
        let remember = match (&config.query, &config.cookie) {
            (Some(_), Some(cookie)) if config.remember => Some(cookie.clone()),
            _ => None,
        };
        registrar.response(
            "content-language",
            Phase::Identify,
            Order::new(),
            Stamp::<L> {
                vary_cookie: config.cookie.is_some(),
                remember,
                negotiator: self.negotiator.clone(),
            },
        );
        Ok(())
    }
}

struct Negotiate<L> {
    negotiator: Negotiator<L>,
}

impl<L: Locales> RequestHook for Negotiate<L> {
    fn before_dispatch(
        &self,
        request: &mut Request,
        state: &mut RequestState,
    ) -> Result<Flow, PluginError> {
        if self.negotiator.config().paths {
            return self.locale_from_path(request, state);
        }
        let negotiated = self.negotiator.negotiate_request(request);
        record(request, state, negotiated);
        self.declare(state, negotiated);
        Ok(Flow::Continue)
    }
}

impl<L: Locales> Negotiate<L> {
    /// Declares the locale as a [`Variance`] input, for a locale the URL
    /// did not name. The `content-language` hook says `Vary` for it on the
    /// way out, after the route cache took its copy; this tells the cache
    /// before the lookup, so it keys on the locale (`fr`), not on the
    /// whole `Accept-Language` (`docs/cache.md`, decision C2). The headers
    /// are the ones that hook names in `Vary`.
    fn declare(&self, state: &mut RequestState, negotiated: Negotiated<L>) {
        if negotiated.source == Source::Path {
            return;
        }
        let mut read = vec![http::header::ACCEPT_LANGUAGE];
        if self.negotiator.config().cookie.is_some() {
            read.push(COOKIE);
        }
        Variance::input(state, "locale", negotiated.locale.tag(), read);
    }

    /// With `paths`: the locale segment decides, and comes off the path. A
    /// GET with no segment is sent to the negotiated locale's, with a 307,
    /// because which locale it gets depends on who asks.
    fn locale_from_path(
        &self,
        request: &mut Request,
        state: &mut RequestState,
    ) -> Result<Flow, PluginError> {
        let path = request.uri().path().to_string();
        if let Some((locale, rest)) = self.negotiator.split_path(&path) {
            let mut target = rest.to_string();
            if let Some(query) = request.uri().query() {
                target.push('?');
                target.push_str(query);
            }
            // A hook that keys on what the client asked for (the route
            // cache) reads the URI before the rewrite: `/fr/about` and
            // `/en/about` are two pages, though one route answers both.
            ClientUri::record(state, request.uri());
            *request.uri_mut() = target.parse().map_err(|_| {
                PluginError::new(format!(
                    "i18n: `{target}`, the path without its locale, is not a URI\n\
                     help: this is a bug in brocanth-i18n; report it with this path"
                ))
            })?;
            record(
                request,
                state,
                Negotiated {
                    locale,
                    source: Source::Path,
                },
            );
            state.insert(self.negotiator.path_locale(locale));
            return Ok(Flow::Continue);
        }
        let negotiated = self.negotiator.negotiate_request(request);
        record(request, state, negotiated);
        self.declare(state, negotiated);
        let read = matches!(*request.method(), Method::GET | Method::HEAD);
        if !(read && !socket_or_stream(request) && self.negotiator.redirects(&path)) {
            // A form posts where it was told to: with no segment, the
            // query, the cookie or the browser chooses, as without `paths`.
            return Ok(Flow::Continue);
        }
        let mut location = prefixed(negotiated.locale.tag(), &path);
        // The parameter that chose the locale has done its work, and the
        // cookie keeps the choice: `/about?locale=fr&page=2` goes to
        // `/fr/about?page=2`, so one page keeps one URL.
        let query = request.uri().query().map(|query| {
            let name = self.negotiator.config().query.as_deref();
            query
                .split('&')
                .filter(|pair| name.is_none_or(|name| pair.split('=').next() != Some(name)))
                .collect::<Vec<_>>()
                .join("&")
        });
        if let Some(query) = query.filter(|query| !query.is_empty()) {
            location.push('?');
            location.push_str(&query);
        }
        let response = http::Response::builder()
            .status(307)
            .header(LOCATION, location)
            .body(Vec::new().into())
            .map_err(|e| {
                PluginError::new(format!(
                    "i18n: the redirect is not a response: {e}\n\
                     help: this is a bug in brocanth-i18n; report it with this message"
                ))
            })?;
        Ok(Flow::respond(response))
    }
}

/// Whether the request opens a WebSocket or an event stream. Neither gets
/// the locale redirect, wherever its route is: a socket does not follow a
/// redirect, and a stream has no locale.
fn socket_or_stream(request: &Request) -> bool {
    let headers = request.headers();
    headers.contains_key(UPGRADE)
        || headers
            .get_all(ACCEPT)
            .iter()
            .filter_map(text)
            .flat_map(|value| value.split(','))
            .filter_map(|range| range.split(';').next())
            .any(|kind| kind.trim().eq_ignore_ascii_case("text/event-stream"))
}

/// Puts the locale where the pages and the other hooks read it.
///
/// Both places: the state for the response hook below and for a page
/// (`ctx.hooked`), the extensions for a handler that is given the request.
/// `Current` beside it, for a hook in a crate that cannot name `L`.
fn record<L: Locales>(request: &mut Request, state: &mut RequestState, negotiated: Negotiated<L>) {
    request.extensions_mut().insert(negotiated);
    state.insert(negotiated);
    state.insert(Current::of(negotiated));
}

struct Stamp<L> {
    vary_cookie: bool,
    /// The cookie a `?locale=` choice is written to, when `remember` is on.
    remember: Option<String>,
    /// For the `Location` rewrite: which paths keep no segment.
    negotiator: Negotiator<L>,
}

impl<L: Locales> Stamp<L> {
    /// A redirect to a bare path of this site, with `paths` on, goes to the
    /// prefixed path at once: `/users/7` on a French request is
    /// `/fr/users/7`, the URL the locale redirect would send the browser
    /// to one round trip later. An absolute URL, a path that keeps no
    /// segment (a kept prefix, a file) and a path with a segment already
    /// stay as they are, by the rule of [`PathLocale::href`](crate::PathLocale::href).
    fn localize_location(&self, head: &mut ResponseHead, locale: L) {
        if !self.negotiator.config().paths || !head.status.is_redirection() {
            return;
        }
        let Some(location) = head.headers.get(LOCATION).and_then(|v| v.to_str().ok()) else {
            return;
        };
        // A relative reference (`edit`) resolves against the request's own
        // path, which has the segment already.
        if !location.starts_with('/') {
            return;
        }
        let Some(target) = self.negotiator.path_locale(locale).localize(location) else {
            return;
        };
        if let Ok(value) = HeaderValue::from_str(&target) {
            head.headers.insert(LOCATION, value);
        }
    }
}

impl<L: Locales> ResponseHook for Stamp<L> {
    fn on_headers(
        &self,
        request: &Request,
        head: &mut ResponseHead,
        _body: BodyShape<'_>,
        state: &mut RequestState,
    ) -> Result<(), PluginError> {
        let Some(negotiated) = state.get::<Negotiated<L>>().copied() else {
            return Ok(());
        };
        self.localize_location(head, negotiated.locale);
        // A handler that set its own language knows better: an English
        // legal notice served on a French page stays English.
        if !head.headers.contains_key(CONTENT_LANGUAGE) {
            let tag = HeaderValue::from_str(negotiated.locale.tag()).map_err(|_| {
                PluginError::new(format!(
                    "i18n: the locale tag `{}` is not a header value\n\
                     help: name the locale with a BCP 47 tag, such as `fr` or `pt-BR`, in the catalog",
                    negotiated.locale.tag()
                ))
            })?;
            head.headers.insert(CONTENT_LANGUAGE, tag);
        }
        // The answer depends on these headers, so a shared cache must key on
        // them. Appended, never inserted, so a handler's own `Vary` stays.
        // The query string needs no `Vary`: it is part of the URL already,
        // and so is a locale segment: a page under `/fr/` is French
        // whatever the cookie and the browser say, so it can be cached by
        // its URL. The route cache keys on the URL the client sent
        // (`ClientUri`, recorded by the `negotiate` hook), so `/fr/about`
        // and `/en/about` are two entries. Another hook that reads a
        // cookie (sessions, CSRF) adds its own `Vary`.
        if negotiated.source != Source::Path {
            vary(head, "accept-language");
            if self.vary_cookie {
                vary(head, "cookie");
            }
        }
        let chosen = match negotiated.source {
            Source::Query => true,
            // A path names the locale on every page, so write the cookie
            // only when it says something else: a visitor who follows a
            // link to `/fr/` is sent there again from `/`.
            Source::Path => self.remember.as_deref().is_some_and(|name| {
                !request
                    .headers()
                    .get_all(COOKIE)
                    .iter()
                    .filter_map(text)
                    .flat_map(|header| header.split(';'))
                    .filter_map(|pair| pair.trim().split_once('='))
                    .any(|(key, value)| {
                        key.trim() == name && value.trim() == negotiated.locale.tag()
                    })
            }),
            _ => false,
        };
        if let (Some(name), true) = (&self.remember, chosen) {
            // A year, the whole site, and no script access: a language
            // switcher is a link, and the server reads the answer.
            let cookie = format!(
                "{name}={}; Path=/; Max-Age=31536000; SameSite=Lax; HttpOnly",
                negotiated.locale.tag()
            );
            if let Ok(value) = HeaderValue::from_str(&cookie) {
                head.headers.append(SET_COOKIE, value);
            }
        }
        Ok(())
    }
}

fn vary(head: &mut ResponseHead, name: &'static str) {
    let already = head
        .headers
        .get_all(VARY)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .any(|token| {
            let token = token.trim();
            token == "*" || token.eq_ignore_ascii_case(name)
        });
    if !already {
        head.headers.append(VARY, HeaderValue::from_static(name));
    }
}
