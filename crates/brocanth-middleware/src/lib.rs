#![cfg_attr(feature = "runtime", doc = include_str!("../README.md"))]
//!
//! ---
//!
//! The middleware every application rewrites.
//!
//! Six hooks, taken from the Gorilla toolkit because that set has been
//! argued over by a lot of people for a long time, and because each one is
//! a thing somebody writes badly in week two: trusting `X-Forwarded-For`
//! from anywhere, answering a preflight by hand, spelling a canonical-host
//! redirect as a 302 when it wanted a 301.
//!
//! | Hook | Gorilla | Answers |
//! |---|---|---|
//! | [`ProxyHeaders`] | `ProxyHeaders` | who the client is, behind a proxy |
//! | [`MethodOverride`] | `HTTPMethodOverrideHandler` | a `DELETE` sent from an HTML form |
//! | [`CanonicalHost`] | `CanonicalHost` | one host, so cookies and caches agree |
//! | [`ContentTypes`] | `ContentTypeHandler` | 415 before a handler parses nonsense |
//! | [`Cors`] | `CORS` | a browser on another origin |
//! | [`Csrf`] | `gorilla/csrf` | a form post this application handed out |
//!
//! And one that is not Gorilla's: [`DpSwap`], with the rest of [`dp`], is
//! the server half of dp-swap's mutating verbs. It reads the `DP-*`
//! request headers, sets `Vary`, and gives a handler typed response
//! headers and out-of-band fragments.
//!
//! And two for the day after launch:
//!
//! | Hook | Answers |
//! |---|---|
//! | [`SecurityHeaders`] | HSTS, `nosniff`, `Referrer-Policy`, framing, a CSP that lets dp-swap's inline scripts run by hash, `Permissions-Policy` |
//! | [`RateLimit`] / [`SharedRateLimit`] | a fixed window per address, session or user, per group of routes; 429 with `Retry-After` |
//!
//! And two for the bytes on the wire:
//!
//! | Hook | Answers |
//! |---|---|
//! | [`ConditionalGet`] | a weak `ETag` over the body, and `304` for `If-None-Match` or `If-Modified-Since` |
//! | [`Compression`] | gzip or brotli per `Accept-Encoding`, with `Vary`; never a stream (feature `compression`) |
//!
//! Under the `config` feature their configuration types deserialise, so
//! `config.section::<SecurityHeadersConfig>("security_headers")` builds
//! one from a brocanth-config file. Under `postgres`,
//! [`rate_limit::PgStore`] shares the rate limiter's counts across
//! processes in one `UNLOGGED` table.
//!
//! # The one that is on by default
//!
//! Five of the six encode a fact about somebody else's network: which
//! proxy to trust, which host is canonical, which origins may call. The
//! scaffold writes those commented out, at the place somebody who knows
//! the fact uncomments one.
//!
//! [`Csrf`] is not one of those. It encodes a fact about browsers -- any
//! page anywhere can post a form here, and the cookies ride along -- and
//! that fact is the same in every deployment. "Unprotected until you opt
//! in" is the wrong default for it, so it is a choice of its own that
//! arrives ticked, with the configuration a generated project needs
//! already written. `scaffold::Csrf` says what is still in the way of the
//! line being live rather than commented.
//!
//! # Why hooks and not layers
//!
//! `brocanth::routing_middleware` is a pattern-scoped chain that looks like
//! the place for this. It is not: nothing mounts a layer, and a layer that
//! awaits does not compile, for reasons its own header sets out in full.
//! `docs/middleware.md` §1 has the comparison. Everything here is a
//! [`RequestHook`] or a [`ResponseHook`].
//!
//! # Each one is its own plugin
//!
//! Not one `MiddlewarePlugin` with six switches. An application that wants
//! a canonical host and nothing else registers one plugin, and
//! `brocanth routes` names that plugin rather than a flag inside another
//! one. The cost is six `Plugin` impls, which is fifteen lines each.
//!
//! # What is not here
//!
//! The three logging handlers, because `logging` already writes a line and
//! Common Log Format is a format choice on it rather than a second hook;
//! and recovery, because catching a panic around the application's handler
//! is a change to the core rather than a hook. `docs/middleware.md` §2 says
//! what each of those costs.
//!
//! [`RequestHook`]: brocanth::plugin_hooks::RequestHook
//! [`ResponseHook`]: brocanth::plugin_hooks::ResponseHook

#[cfg(feature = "runtime")]
mod canonical_host;
#[cfg(feature = "compression")]
mod compression;
#[cfg(feature = "runtime")]
mod conditional_get;
#[cfg(feature = "runtime")]
mod content_types;
#[cfg(feature = "runtime")]
mod cors;
#[cfg(feature = "runtime")]
mod csrf;
#[cfg(feature = "runtime")]
pub mod dp;
#[cfg(feature = "runtime")]
mod flash;
#[cfg(feature = "runtime")]
mod method_override;
#[cfg(feature = "runtime")]
mod proxy_headers;
#[cfg(feature = "runtime")]
pub mod rate_limit;
#[cfg(feature = "runtime")]
mod security_headers;

#[cfg(feature = "scaffold")]
pub mod scaffold;

#[cfg(feature = "runtime")]
pub use canonical_host::{CanonicalHost, CanonicalHostConfig};
#[cfg(feature = "compression")]
pub use compression::{Compression, CompressionConfig};
#[cfg(feature = "runtime")]
pub use conditional_get::{etag_for, http_date, ConditionalGet, ConditionalGetConfig};
#[cfg(feature = "runtime")]
pub use content_types::{ContentTypes, ContentTypesConfig};
#[cfg(feature = "runtime")]
pub use cors::{Cors, CorsConfig, Origins, RouteVerbs};
#[cfg(feature = "runtime")]
pub use csrf::{Csrf, CsrfConfig, CsrfExempt, CsrfToken};
#[cfg(feature = "runtime")]
pub use dp::{Directive, DpRequest, DpSwap, Oob};
#[cfg(feature = "runtime")]
pub use flash::{
    default_render, Flash, FlashConfig, FlashMessage, FlashPlugin, Level, Render, FLASH_MARKER,
    MIN_KEY_BYTES as MIN_FLASH_KEY_BYTES,
};
#[cfg(feature = "runtime")]
pub use method_override::{MethodOverride, MethodOverrideConfig};
#[cfg(feature = "runtime")]
pub use proxy_headers::{
    ClientInfo, ForwardedHeader, PeerAddress, ProxyHeaders, ProxyHeadersConfig,
};
#[cfg(feature = "runtime")]
pub use rate_limit::{RateLimit, RateLimitConfig, Rule, SharedRateLimit};
#[cfg(feature = "runtime")]
pub use security_headers::{
    script_hash, Csp, Frames, Hsts, SecurityHeaders, SecurityHeadersConfig, ONE_YEAR,
};

/// Reads one header as UTF-8, or `None` when it is absent or not text.
///
/// A header value is bytes. Every header this crate reads is a token or a
/// host name, so one that is not UTF-8 is malformed rather than exotic, and
/// treating it as absent is the same answer with less code than refusing it.
#[cfg(feature = "runtime")]
fn text(headers: &http::HeaderMap, name: http::header::HeaderName) -> Option<&str> {
    headers.get(name)?.to_str().ok()
}

#[cfg(feature = "runtime")]
/// Adds the tokens in `add` to the response's `Vary`, keeping the ones
/// already there.
///
/// The result is one `Vary` line that names each token once. Several hooks
/// add to `Vary` (CORS on the preflight and again on the response, CSRF,
/// DP), and a plain `append` gave a preflight two `Vary: Origin` lines. A
/// cache reads all the lines as one list, so this changes no caching; it
/// stops the response from looking broken. A `*` already there stays alone,
/// because it varies by everything.
fn add_vary(headers: &mut http::HeaderMap, add: &str) {
    let old: Vec<String> = headers
        .get_all(http::header::VARY)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .map(str::to_string)
        .collect();
    let mut tokens: Vec<&str> = Vec::new();
    for part in old
        .iter()
        .flat_map(|v| v.split(','))
        .chain(add.split(','))
        .map(str::trim)
        .filter(|p| !p.is_empty())
    {
        if !tokens.iter().any(|t| t.eq_ignore_ascii_case(part)) {
            tokens.push(part);
        }
    }
    if tokens.contains(&"*") {
        tokens = vec!["*"];
    }
    if let Ok(value) = http::HeaderValue::from_str(&tokens.join(", ")) {
        headers.insert(http::header::VARY, value);
    }
}

#[cfg(feature = "runtime")]
/// [`add_vary`] for a hook that changes the response itself on the way out
/// and does so again on every response, a stored one too: compression,
/// CORS, CSRF, the flash message.
///
/// It also declares the tokens [reapplied](brocanth::plugin_hooks::Variance::reapplied),
/// so the route cache knows the handler's bytes do not differ by them and
/// still stores the page (`docs/cache.md`, decision C2). A hook whose
/// `Vary` names a header the handler's bytes depend on uses
/// [`Variance::input`](brocanth::plugin_hooks::Variance::input) in its
/// request hook instead.
fn add_reapplied_vary(
    headers: &mut http::HeaderMap,
    state: &mut brocanth::plugin_hooks::RequestState,
    add: &str,
) {
    add_vary(headers, add);
    brocanth::plugin_hooks::Variance::reapplied(
        state,
        add.split(',')
            .filter_map(|t| http::HeaderName::from_bytes(t.trim().as_bytes()).ok()),
    );
}

#[cfg(feature = "runtime")]
/// The first comma-separated element of a header, trimmed.
fn first(value: &str) -> &str {
    value.split(',').next().unwrap_or(value).trim()
}

#[cfg(feature = "runtime")]
/// One field out of an `application/x-www-form-urlencoded` body.
///
/// `None` for a body of any other media type, which is the answer a
/// `multipart/form-data` upload gets: reading a field out of one means
/// parsing an upload, in a hook, on every request. Two hooks read a form
/// field -- the method override and the CSRF check -- and both refuse
/// multipart for that reason, so the rule is written once here.
fn form_field(request: &brocanth::plugin_hooks::Request, field: &str) -> Option<String> {
    let kind = text(request.headers(), http::header::CONTENT_TYPE)?;
    // `application/x-www-form-urlencoded; charset=utf-8` is the same type.
    if !kind
        .split(';')
        .next()
        .unwrap_or(kind)
        .trim()
        .eq_ignore_ascii_case("application/x-www-form-urlencoded")
    {
        return None;
    }
    let body = std::str::from_utf8(request.body()).ok()?;
    body.split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=')?;
        (decode(key) == field).then(|| decode(value))
    })
}

#[cfg(feature = "runtime")]
/// Percent and plus decoding, enough for a field name and a short value.
///
/// A full form decoder belongs in the crate that fills a struct from a
/// body. This reads a field name and a token beside it, and a dependency
/// for that would be the whole cost of this crate.
fn decode(raw: &str) -> String {
    // On bytes, not on `str`: a `%` before a multibyte character must not
    // slice inside it, and `%C3%A9` is two bytes of one character.
    let bytes = raw.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'+' => {
                out.push(b' ');
                at += 1;
            }
            b'%' if at + 2 < bytes.len() => match (hex(bytes[at + 1]), hex(bytes[at + 2])) {
                (Some(high), Some(low)) => {
                    out.push(high * 16 + low);
                    at += 3;
                }
                _ => {
                    out.push(b'%');
                    at += 1;
                }
            },
            byte => {
                out.push(byte);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(feature = "runtime")]
fn hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(all(test, feature = "runtime"))]
mod decode_tests {
    use super::decode;

    #[test]
    fn a_percent_before_a_multibyte_character_does_not_panic() {
        assert_eq!(decode("%a\u{e9}"), "%a\u{e9}");
        assert_eq!(decode("%\u{e9}x"), "%\u{e9}x");
    }

    #[test]
    fn an_encoded_multibyte_character_decodes_to_itself() {
        assert_eq!(decode("%C3%A9t%C3%A9"), "\u{e9}t\u{e9}");
        assert_eq!(decode("a+b%2Bc"), "a b+c");
    }
}
