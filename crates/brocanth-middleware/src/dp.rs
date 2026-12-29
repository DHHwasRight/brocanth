//! The server half of dp-swap's mutating verbs.
//!
//! dp-swap fetches with GET. `assets/dpmutate.js` ([`SCRIPT`]) adds
//! `dp-post`, `dp-put`, `dp-patch` and `dp-delete` on the client. This
//! module is what a handler answering one of those requests needs:
//!
//! - [`DpRequest`]: what the request says about itself — that it came
//!   from dp-swap, how many layout layers the client already holds
//!   (`DP-Partial`), and which element it will swap (`DP-Target`).
//! - [`Directive`]: the response headers that steer the client. Typed, so
//!   a handler cannot ask for a redirect and a retarget at once.
//! - [`Oob`]: an out-of-band fragment, "and also replace the cart badge".
//! - [`DpSwap`]: a plugin that puts [`DpRequest`] on the request state and
//!   sets `Vary`, because a page that answers `DP-Partial` with less than
//!   the whole document must not be cached as the whole document.
//! - [`Region`], [`Key`] and [`Directive::invalidate`]: dp-query
//!   ([`QUERY`]). A region of the page names its keys; a write names the
//!   keys it changed; the browser refetches the regions that hold them
//!   (`docs/tanstack.md` §5).
//!
//! The CSRF token rides in a header that [`Csrf`](crate::Csrf) already
//! reads. [`CsrfToken::meta_tag`](crate::CsrfToken::meta_tag) writes the
//! tag the script reads it from. The 422 re-render is
//! `brocanth_input::rerender`, which is where a form's faults are.

use std::fmt;
use std::time::Duration;

use brocanth::plugin_api::{Plugin, PluginError};
use brocanth::plugin_context::NoContext;
use brocanth::plugin_hooks::{
    BodyShape, Both, Flow, HookRegistrar, HookSource, OnRequest, OnResponse, Request, RequestHook,
    RequestState, ResponseHead, ResponseHook, Variance,
};

/// The client script, to inline in a `<script>` after dp-swap's or to
/// serve beside it.
///
/// It does nothing until dp-swap is on the page, and then it intercepts
/// only elements that carry a `dp-<verb>` attribute. It holds no
/// `</script>`, so it can go inline as it is.
pub const SCRIPT: &str = include_str!("../assets/dpmutate.js");

/// The prefetch script: `dp-prefetch` on a link fetches the page before
/// the click, on `hover`, `tap`, `viewport` or `load`, as Astro's prefetch
/// does.
///
/// Same-origin GET links only, and nothing when the browser asks to save
/// data. It needs no dp-swap and no server half: the request is a plain
/// `<link rel="prefetch">`. It holds no `</script>`, so it can go inline,
/// and it guards against a second copy on the page as [`SCRIPT`] does.
pub const PREFETCH: &str = include_str!("../assets/dpprefetch.js");

/// The morph script: `dp-swap="morph"` merges the response into the
/// target instead of replacing it, so focus, the caret, a typed value, an
/// open `<details>` and scroll positions survive the swap. Inline it after
/// dp-swap's script and [`SCRIPT`].
///
/// The handler sends the same HTML for a morph as for a replace; the
/// choice is the element's. Without this script, dp-swap and [`SCRIPT`]
/// swap `morph` as `innerHTML`. It holds no `</script>`, and it guards
/// against a second copy on the page as [`SCRIPT`] does. The rules are in
/// the file's header and in `docs/middleware.md` §9.
pub const MORPH: &str = include_str!("../assets/dpmorph.js");

/// The query script: a region with `dp-key` and `dp-refetch` refetches on
/// focus, on reconnect, on an interval and when a write invalidates one
/// of its keys. [`Region`] writes the attributes.
///
/// Inline it after [`MORPH`]. It needs dp-swap and nothing else; dp-mutate
/// ([`SCRIPT`]) is what turns `DP-Invalidate` into a refetch. It also
/// marks every request's target `aria-busy`, shares one GET per URL, and
/// keeps a background refetch away from a region the user is typing in.
/// A write's keys reach the user's other tabs through a
/// `BroadcastChannel`, and `dp-live="/realtime/events"` follows the
/// regions' keys as realtime topics (`docs/tanstack.md` §24).
/// It holds no `</script>`, and it guards against a second copy on the
/// page as [`SCRIPT`] does. The rules are in the file's header.
pub const QUERY: &str = include_str!("../assets/dpquery.js");

/// The window script: a `<table data-table-window>`, which
/// `brocanth-table` draws for a table declared with `Window`, keeps a few
/// windows of rows in the DOM as it scrolls, with spacer rows for the rest,
/// so the scrollbar means the whole count (`docs/tanstack.md` §7). Its
/// second block, dp-select, shows a table's select-all box and keeps it in
/// step with the row boxes (`docs/tanstack.md` §27).
///
/// Serve it, or inline it, after dp-swap's script; a generated project
/// serves it in `public/dpswap.min.js`, after [`QUERY`], so a page reached
/// by a `dp-boost` click has it too. It does nothing on a page with no
/// such table. It works without dp-swap, and processes the rows it brings
/// in when dp-swap is there. It holds no `</script>`, and it guards against a
/// second copy on the page as [`SCRIPT`] does. The rules are in the file's
/// header.
pub const WINDOW: &str = include_str!("../assets/dpwindow.js");

/// The request header dp-swap sends on every request it makes.
pub const REQUEST: &str = "dp-request";
/// How many layout layers the client already holds.
pub const PARTIAL: &str = "dp-partial";
/// The id of the element the client will swap, when it has one. Sent only
/// with a mutating verb; [`DpSwap`] drops it from a GET or a HEAD.
pub const TARGET: &str = "dp-target";

/// The deepest `DP-Partial` a store of whole responses keys on. A deeper
/// one is served and not stored: no layout nests this deep, and a key per
/// number a client can send would let it fill the cache.
pub const KEYED_DEPTH: u32 = 16;

/// What a dp-swap request says about itself.
///
/// On the request state when [`DpSwap`] is installed. Absent for a plain
/// browser request, a crawler and a client with JavaScript off.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DpRequest {
    /// How many layout layers to leave out, counted from the root. Zero
    /// sends the whole document.
    pub partial: u32,
    /// The id of the element the client will swap, if it has one. Always
    /// `None` on a GET or a HEAD when [`DpSwap`] is installed: the cache
    /// keys on neither (`docs/cache.md`, decision C3).
    pub target: Option<String>,
}

impl DpRequest {
    /// The request's dp-swap headers, or `None` when it carries none.
    pub fn from_headers(headers: &http::HeaderMap) -> Option<DpRequest> {
        let read = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
        if read(REQUEST).is_none() && read(PARTIAL).is_none() {
            return None;
        }
        Some(DpRequest {
            partial: partial_depth(read(PARTIAL)),
            target: read(TARGET)
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(str::to_string),
        })
    }
}

/// How many layout layers a `DP-Partial` value asks to leave out.
///
/// `true` is dp-swap's word for "a fragment, I did not count", which is one
/// layer. Absent, or anything that does not parse, is zero: a client that
/// cannot say what it holds gets everything, which is always correct and
/// only slower.
pub fn partial_depth(value: Option<&str>) -> u32 {
    match value.map(str::trim) {
        None => 0,
        Some("true") => 1,
        Some(raw) => raw.parse().unwrap_or(0),
    }
}

/// How the client puts the response into the page. dp-swap's eight, and
/// [`MORPH`]'s merge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    /// Replace the target's children.
    InnerHtml,
    /// Replace the target.
    OuterHtml,
    /// Insert before the target.
    BeforeBegin,
    /// Insert as the target's first child.
    AfterBegin,
    /// Insert as the target's last child.
    BeforeEnd,
    /// Insert after the target.
    AfterEnd,
    /// Remove the target and ignore the body.
    Delete,
    /// Swap nothing. Out-of-band fragments still apply.
    None,
    /// Merge into the target's children and keep what the browser holds
    /// on the nodes that stay. Needs [`MORPH`] on the page; without it the
    /// client swaps `innerHTML`.
    Morph,
}

impl Style {
    /// The word dp-swap reads.
    pub const fn as_str(self) -> &'static str {
        match self {
            Style::InnerHtml => "innerHTML",
            Style::OuterHtml => "outerHTML",
            Style::BeforeBegin => "beforebegin",
            Style::AfterBegin => "afterbegin",
            Style::BeforeEnd => "beforeend",
            Style::AfterEnd => "afterend",
            Style::Delete => "delete",
            Style::None => "none",
            Style::Morph => "morph",
        }
    }
}

impl fmt::Display for Style {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What the client does with the response, as response headers.
///
/// Three shapes, and they exclude each other: leaving the page makes a
/// retarget meaningless, and a reload replaces everything a swap would
/// have touched. An enum is what makes "redirect and also swap" a thing a
/// handler cannot write.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Directive {
    /// Leave this page for another: `DP-Redirect`. The client does a full
    /// navigation, because a new URL means new layouts.
    Redirect(String),
    /// Reload this page: `DP-Refresh`.
    Refresh,
    /// Swap the body, steered.
    Swap(Steer),
}

/// How a swap is steered. Every part is optional.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Steer {
    retarget: Option<String>,
    reswap: Option<Style>,
    trigger: Vec<String>,
    invalidate: Vec<Key>,
}

impl Directive {
    /// Leave for `location`.
    pub fn redirect(location: impl Into<String>) -> Directive {
        Directive::Redirect(location.into())
    }

    /// A swap with nothing changed yet.
    pub fn swap() -> Directive {
        Directive::Swap(Steer::default())
    }

    /// Swap into this selector, not the one the element named:
    /// `DP-Retarget`. A 422 uses it to put the form back where the form is.
    ///
    /// On a redirect or a refresh this is ignored: there is nothing to
    /// retarget.
    #[must_use]
    pub fn retarget(mut self, selector: impl Into<String>) -> Directive {
        if let Directive::Swap(steer) = &mut self {
            steer.retarget = Some(selector.into());
        }
        self
    }

    /// Swap in this style, not the one the element named: `DP-Reswap`.
    #[must_use]
    pub fn reswap(mut self, style: Style) -> Directive {
        if let Directive::Swap(steer) = &mut self {
            steer.reswap = Some(style);
        }
        self
    }

    /// Fire this event on the element that made the request, after the
    /// swap: `DP-Trigger`. Repeatable.
    #[must_use]
    pub fn trigger(mut self, event: impl Into<String>) -> Directive {
        if let Directive::Swap(steer) = &mut self {
            steer.trigger.push(event.into());
        }
        self
    }

    /// Tell the page which keys this write changed: `DP-Invalidate`.
    /// Repeatable; a key named twice is sent once.
    ///
    /// dp-mutate fires `dp:invalidate` with the keys, and dp-query
    /// ([`QUERY`]) refetches each region whose `dp-key` holds one. With a
    /// route cache, use `brocanth_cache::dp::invalidate`, which drops the
    /// stored pages first: a refetch sent at once must not read the old
    /// page (`docs/tanstack.md`, T12).
    ///
    /// ```
    /// use brocanth_middleware::dp::{Directive, Key};
    ///
    /// let changed = Directive::swap()
    ///     .invalidate(Key::new("posts:42")?)
    ///     .invalidate(Key::new("posts")?);
    /// assert_eq!(changed.headers(), [("dp-invalidate", "posts:42, posts".to_string())]);
    /// # Ok::<(), brocanth_middleware::dp::KeyError>(())
    /// ```
    ///
    /// On a redirect or a refresh this is ignored: the page the keys were
    /// for goes away.
    #[must_use]
    pub fn invalidate(mut self, key: impl Into<Key>) -> Directive {
        if let Directive::Swap(steer) = &mut self {
            let key = key.into();
            if !steer.invalidate.contains(&key) {
                steer.invalidate.push(key);
            }
        }
        self
    }

    /// The headers, as names and values.
    ///
    /// For a response type that takes headers one by one, such as
    /// `brocanth_server::Response::with_header`.
    pub fn headers(&self) -> Vec<(&'static str, String)> {
        match self {
            Directive::Redirect(location) => vec![("dp-redirect", location.clone())],
            Directive::Refresh => vec![("dp-refresh", "true".to_string())],
            Directive::Swap(steer) => {
                let mut out = Vec::new();
                if let Some(selector) = &steer.retarget {
                    out.push(("dp-retarget", selector.clone()));
                }
                if let Some(style) = steer.reswap {
                    out.push(("dp-reswap", style.as_str().to_string()));
                }
                if !steer.trigger.is_empty() {
                    out.push(("dp-trigger", steer.trigger.join(",")));
                }
                if !steer.invalidate.is_empty() {
                    let keys: Vec<&str> = steer.invalidate.iter().map(Key::as_str).collect();
                    out.push(("dp-invalidate", keys.join(", ")));
                }
                out
            }
        }
    }

    /// Write the headers onto a response.
    ///
    /// # Errors
    ///
    /// When a value cannot be a header value: a selector or a URL with a
    /// line break in it.
    pub fn apply(
        &self,
        headers: &mut http::HeaderMap,
    ) -> Result<(), http::header::InvalidHeaderValue> {
        for (name, value) in self.headers() {
            headers.insert(name, http::HeaderValue::from_str(&value)?);
        }
        Ok(())
    }
}

/// A fragment the client puts somewhere other than the target.
///
/// It goes in the same body as the main fragment, before or after it.
/// dp-swap finds it by its `dp-swap-oob` attribute, removes it from the
/// body, and swaps it in by selector.
///
/// ```
/// use brocanth_middleware::dp::Oob;
///
/// let badge = Oob::replace(r#"<span id="cart-count">3</span>"#);
/// assert_eq!(
///     badge.to_string(),
///     r#"<span dp-swap-oob="outerHTML" id="cart-count">3</span>"#,
/// );
/// ```
///
/// The wrapped forms put the markup in a `<div>`, which the browser's
/// parser rejects for table parts: an `Oob::append` of a `<tr>` arrives
/// empty. Replace the `<tbody>` instead.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Oob(String);

impl Oob {
    /// Replace the element with the same id as the root of `html`.
    ///
    /// The root must carry an `id`: that is how the client finds what it
    /// replaces. `html` is trusted markup, as every rendered fragment is.
    pub fn replace(html: &str) -> Oob {
        Oob::marked(Style::OuterHtml, html)
    }

    /// Merge `html` into the element with the same id as its root, and keep
    /// that element's state: focus, the caret, a typed value, an open
    /// `<details>`. `docs/middleware.md` §9 has the rules (M9).
    ///
    /// ```
    /// use brocanth_middleware::dp::Oob;
    ///
    /// let note = Oob::morph(r#"<div id="note">saved</div>"#);
    /// assert_eq!(note.to_string(), r#"<div dp-swap-oob="morph" id="note">saved</div>"#);
    /// ```
    ///
    /// The root must carry an `id`. dp-mutate morphs it when the page has
    /// [`MORPH`]; a dp-swap GET response and a page without [`MORPH`]
    /// replace it, as [`Oob::replace`] does.
    pub fn morph(html: &str) -> Oob {
        Oob::marked(Style::Morph, html)
    }

    /// `html` with `dp-swap-oob="<style>"` on its root element.
    fn marked(style: Style, html: &str) -> Oob {
        let trimmed = html.trim_start();
        let name_end = trimmed
            .char_indices()
            .skip(1)
            .find(|(_, c)| c.is_whitespace() || *c == '>' || *c == '/')
            .map(|(at, _)| at);
        match (trimmed.starts_with('<'), name_end) {
            (true, Some(at)) => Oob(format!(
                r#"{} dp-swap-oob="{}"{}"#,
                &trimmed[..at],
                style.as_str(),
                &trimmed[at..]
            )),
            // Not an element. Wrapped, so it still reaches the page.
            _ => Oob::wrapped(style, "", html),
        }
    }

    /// Replace the children of `selector`.
    pub fn inner(selector: &str, html: &str) -> Oob {
        Oob::wrapped(Style::InnerHtml, selector, html)
    }

    /// Add to the end of `selector`.
    pub fn append(selector: &str, html: &str) -> Oob {
        Oob::wrapped(Style::BeforeEnd, selector, html)
    }

    /// Add to the start of `selector`.
    pub fn prepend(selector: &str, html: &str) -> Oob {
        Oob::wrapped(Style::AfterBegin, selector, html)
    }

    /// Remove `selector`.
    pub fn delete(selector: &str) -> Oob {
        Oob::wrapped(Style::Delete, selector, "")
    }

    fn wrapped(style: Style, selector: &str, html: &str) -> Oob {
        let how = if selector.is_empty() {
            style.as_str().to_string()
        } else {
            format!("{}:{}", style.as_str(), selector)
        };
        Oob(format!(
            r#"<div dp-swap-oob="{}">{}</div>"#,
            escape_attribute(&how),
            html
        ))
    }

    /// The markup.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Oob {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Enough escaping for a value between double quotes.
fn escape_attribute(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for c in raw.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            other => out.push(other),
        }
    }
    out
}

/// The most bytes a [`Key`] may be: a cache tag's limit.
pub const MAX_KEY_BYTES: usize = 256;

/// A name for a piece of the page's data: `posts`, `posts:42`.
///
/// The same spelling as a cache tag (`brocanth_cache::Tag`, which converts
/// into one), so a region and the server cache say one thing with one
/// word (`docs/tanstack.md`, T10). A key is a name, not authority: a
/// refetch runs through the region's own handler and policy.
///
/// From 1 to [`MAX_KEY_BYTES`] bytes, with no whitespace, no comma and
/// no control character: a region lists its keys with spaces, and
/// `DP-Invalidate` with commas.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Key(String);

/// Why a text is not a [`Key`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyError {
    key: String,
    reason: &'static str,
}

impl fmt::Display for KeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "`{}` is not a dp-query key: {}\nhelp: spell a key as a cache tag, `posts` or `posts:42`",
            self.key.escape_debug(),
            self.reason
        )
    }
}

impl std::error::Error for KeyError {}

impl Key {
    /// Checks `key`.
    ///
    /// # Errors
    ///
    /// When it is empty, longer than [`MAX_KEY_BYTES`], or holds
    /// whitespace, a comma or a control character.
    pub fn new(key: impl Into<String>) -> Result<Key, KeyError> {
        let key = key.into();
        let reason = if key.is_empty() {
            Some("it is empty")
        } else if key.len() > MAX_KEY_BYTES {
            Some("it is longer than 256 bytes")
        } else if key.chars().any(char::is_whitespace) {
            Some("it holds whitespace, which separates the keys of a region")
        } else if key.contains(',') {
            Some("it holds a comma, which separates the keys of `DP-Invalidate`")
        } else if key.chars().any(char::is_control) {
            Some("it holds a control character")
        } else {
            None
        };
        match reason {
            Some(reason) => Err(KeyError { key, reason }),
            None => Ok(Key(key)),
        }
    }

    /// A key written in the source.
    ///
    /// # Panics
    ///
    /// When `key` breaks [`Key::new`]'s rule: a typo in a literal, which a
    /// test of the page finds.
    pub fn from_static(key: &'static str) -> Key {
        match Key::new(key) {
            Ok(key) => key,
            Err(error) => panic!("{error}"),
        }
    }

    /// The key as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl AsRef<str> for Key {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

/// What makes a [`Region`] refetch besides an invalidation. Combine with
/// `|`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Refetch(u8);

impl Refetch {
    /// Only an invalidation.
    pub const NONE: Refetch = Refetch(0);
    /// The tab becomes visible again, when the region is older than its
    /// stale time.
    pub const FOCUS: Refetch = Refetch(1);
    /// The browser goes back online, when the region is older than its
    /// stale time.
    pub const RECONNECT: Refetch = Refetch(2);

    /// Whether every trigger of `other` is in `self`.
    pub const fn contains(self, other: Refetch) -> bool {
        self.0 & other.0 == other.0
    }
}

impl std::ops::BitOr for Refetch {
    type Output = Refetch;

    fn bitor(self, rhs: Refetch) -> Refetch {
        Refetch(self.0 | rhs.0)
    }
}

/// The shortest interval [`Region::every`] takes. dp-query clamps a
/// hand-written `every:` to it as well.
pub const MIN_EVERY: Duration = Duration::from_secs(5);

/// An interval under [`MIN_EVERY`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegionError {
    every: Duration,
}

impl fmt::Display for RegionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "a region refetches every {:?}, under the 5 s floor\nhelp: poll every 5 s or more, or answer the write with `Oob` or `Directive::invalidate`, which refetch only when the data changed",
            self.every
        )
    }
}

impl std::error::Error for RegionError {}

/// A region of the page that stays fresh: an element with an `id`, a URL
/// that renders it, and the keys of what it shows.
///
/// [`Region::attrs`] writes the attributes dp-swap and dp-query
/// ([`QUERY`]) read. Spread them on the element in rsx:
/// `<section { ...inbox.attrs() }>`.
///
/// ```
/// use std::time::Duration;
/// use brocanth_middleware::dp::{Key, Refetch, Region};
///
/// let inbox = Region::new("inbox", "/inbox")
///     .key(Key::new("messages")?)
///     .stale(Duration::from_secs(30))
///     .refetch(Refetch::FOCUS | Refetch::RECONNECT)
///     .every(Duration::from_secs(60))?
///     .morph();
/// assert_eq!(
///     inbox.attrs(),
///     [
///         ("id", "inbox".to_string()),
///         ("dp-get", "/inbox".to_string()),
///         ("dp-select", "#inbox > *".to_string()),
///         ("dp-trigger", "dp:refetch".to_string()),
///         ("dp-target", "this".to_string()),
///         ("dp-swap", "morph".to_string()),
///         ("dp-key", "messages".to_string()),
///         ("dp-stale", "30s".to_string()),
///         ("dp-refetch", "focus reconnect every:60s".to_string()),
///     ]
/// );
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// The region is rendered with the page, so it needs no `load` trigger.
/// By default its URL is a page that holds it, cut to the region's
/// children with `dp-select`; [`Region::whole`] is for a URL that renders
/// the children alone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Region {
    id: String,
    url: String,
    select: Option<String>,
    keys: Vec<Key>,
    stale: Option<Duration>,
    refetch: Refetch,
    every: Option<Duration>,
    style: Style,
}

impl Region {
    /// The region with this element `id`, fetched from `url`.
    pub fn new(id: impl Into<String>, url: impl Into<String>) -> Region {
        let id = id.into();
        Region {
            select: Some(format!("#{id} > *")),
            id,
            url: url.into(),
            keys: Vec::new(),
            stale: None,
            refetch: Refetch::NONE,
            every: None,
            style: Style::InnerHtml,
        }
    }

    /// Take this subtree of the response, not `#<id> > *`.
    #[must_use]
    pub fn select(mut self, selector: impl Into<String>) -> Region {
        self.select = Some(selector.into());
        self
    }

    /// The URL renders the region's children alone: no `dp-select`.
    #[must_use]
    pub fn whole(mut self) -> Region {
        self.select = None;
        self
    }

    /// One key of what the region shows. Repeatable.
    #[must_use]
    pub fn key(mut self, key: impl Into<Key>) -> Region {
        let key = key.into();
        if !self.keys.contains(&key) {
            self.keys.push(key);
        }
        self
    }

    /// Several keys.
    #[must_use]
    pub fn keys<K: Into<Key>>(self, keys: impl IntoIterator<Item = K>) -> Region {
        keys.into_iter().fold(self, Region::key)
    }

    /// The age after which a focus or a reconnect refetches. Zero, the
    /// default, refetches on every one.
    #[must_use]
    pub fn stale(mut self, age: Duration) -> Region {
        self.stale = Some(age);
        self
    }

    /// Refetch on these triggers too.
    #[must_use]
    pub fn refetch(mut self, on: Refetch) -> Region {
        self.refetch = on;
        self
    }

    /// Refetch on an interval, while the tab is visible.
    ///
    /// # Errors
    ///
    /// An interval under [`MIN_EVERY`]. Polling that fast is a load on the
    /// server that a write can replace: answer it with `Oob` or
    /// [`Directive::invalidate`].
    pub fn every(mut self, interval: Duration) -> Result<Region, RegionError> {
        if interval < MIN_EVERY {
            return Err(RegionError { every: interval });
        }
        self.every = Some(interval);
        Ok(self)
    }

    /// Merge each refetch into the region with dp-morph, so focus, typed
    /// values and open `<details>` stay.
    #[must_use]
    pub fn morph(mut self) -> Region {
        self.style = Style::Morph;
        self
    }

    /// The element's `id`.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The attributes, in a fixed order, for an rsx spread.
    pub fn attrs(&self) -> Vec<(&'static str, String)> {
        let mut out = vec![("id", self.id.clone()), ("dp-get", self.url.clone())];
        if let Some(select) = &self.select {
            out.push(("dp-select", select.clone()));
        }
        out.push(("dp-trigger", "dp:refetch".to_string()));
        out.push(("dp-target", "this".to_string()));
        out.push(("dp-swap", self.style.as_str().to_string()));
        if !self.keys.is_empty() {
            let keys: Vec<&str> = self.keys.iter().map(Key::as_str).collect();
            out.push(("dp-key", keys.join(" ")));
        }
        if let Some(stale) = self.stale {
            out.push(("dp-stale", duration(stale)));
        }
        let mut on = Vec::new();
        if self.refetch.contains(Refetch::FOCUS) {
            on.push("focus".to_string());
        }
        if self.refetch.contains(Refetch::RECONNECT) {
            on.push("reconnect".to_string());
        }
        if let Some(every) = self.every {
            on.push(format!("every:{}", duration(every)));
        }
        if !on.is_empty() {
            out.push(("dp-refetch", on.join(" ")));
        }
        out
    }
}

/// A duration as dp-query reads one: whole seconds as `30s`, else `ms`.
fn duration(d: Duration) -> String {
    if d.subsec_millis() == 0 {
        format!("{}s", d.as_secs())
    } else {
        format!("{}ms", d.as_millis())
    }
}

/// Puts [`DpRequest`] on the request state and sets `Vary`.
///
/// Optional. A handler can call [`DpRequest::from_headers`] itself. The
/// plugin is what makes `Vary: DP-Request, DP-Partial` impossible to
/// forget: the same URL answers a whole document to a browser and a
/// fragment to dp-swap, and a shared cache that does not know that serves
/// one to the other.
///
/// The `Vary` goes on in `Identify`, after the route cache took its copy,
/// so the request hook also declares what it read as a [`Variance`]
/// input: `none`, or the partial depth. The route cache keys on it, so the
/// whole page and each partial are separate entries (`docs/cache.md`,
/// decision C2). A depth over [`KEYED_DEPTH`] is not stored.
pub struct DpSwap;

impl Plugin for DpSwap {
    type Config = ();
    type Provides = NoContext;
    const NAME: &'static str = "dp-swap";
    const INSTALLS_HOOKS: bool = true;

    fn new(_config: Self::Config) -> Self {
        DpSwap
    }
}

impl HookSource for DpSwap {
    type Families = Both<OnRequest, OnResponse>;

    fn install_hooks(&self, registrar: &mut HookRegistrar<'_>) -> Result<(), PluginError> {
        use brocanth::plugin_order::{Order, Phase};
        registrar.request("read", Phase::Identify, Order::new(), Hook);
        registrar.response("vary", Phase::Identify, Order::new(), Hook);
        Ok(())
    }
}

struct Hook;

impl RequestHook for Hook {
    fn before_dispatch(
        &self,
        request: &mut Request,
        state: &mut RequestState,
    ) -> Result<Flow, PluginError> {
        // dp-swap sends `DP-Target` only with a mutating verb, and a store
        // of whole responses keeps only a GET. On a GET or a HEAD the
        // header is crafted, and is in neither the key nor `Vary`: a
        // handler that drew it would let one client write the copy every
        // other visitor gets. So it goes before the handler sees it
        // (`docs/cache.md`, decision C3).
        if matches!(*request.method(), http::Method::GET | http::Method::HEAD) {
            request.headers_mut().remove(TARGET);
        }
        let dp = DpRequest::from_headers(request.headers());
        let read = [
            http::HeaderName::from_static(REQUEST),
            http::HeaderName::from_static(PARTIAL),
        ];
        match &dp {
            None => Variance::input(state, "dp", "none", read),
            Some(dp) if dp.partial <= KEYED_DEPTH => {
                Variance::input(state, "dp", dp.partial.to_string(), read);
            }
            Some(_) => Variance::unkeyed(state, "dp", read),
        }
        if let Some(dp) = dp {
            state.insert(dp);
        }
        Ok(Flow::Continue)
    }
}

impl ResponseHook for Hook {
    fn on_headers(
        &self,
        _request: &Request,
        head: &mut ResponseHead,
        _body: BodyShape<'_>,
        _state: &mut RequestState,
    ) -> Result<(), PluginError> {
        // Merged, so a handler's own `Vary` stays and no token repeats.
        crate::add_vary(&mut head.headers, "DP-Request, DP-Partial");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&'static str, &'static str)]) -> http::HeaderMap {
        let mut map = http::HeaderMap::new();
        for (name, value) in pairs {
            map.insert(*name, http::HeaderValue::from_static(value));
        }
        map
    }

    #[test]
    fn a_plain_request_is_not_a_dp_request() {
        assert_eq!(DpRequest::from_headers(&headers(&[])), None);
    }

    #[test]
    fn the_partial_depth_is_read_as_dp_swap_writes_it() {
        assert_eq!(partial_depth(None), 0);
        assert_eq!(partial_depth(Some("true")), 1);
        assert_eq!(partial_depth(Some("3")), 3);
        assert_eq!(partial_depth(Some("lots")), 0);
        let dp = DpRequest::from_headers(&headers(&[
            ("dp-request", "true"),
            ("dp-partial", "2"),
            ("dp-target", "cart"),
        ]))
        .expect("a dp request");
        assert_eq!(dp.partial, 2);
        assert_eq!(dp.target.as_deref(), Some("cart"));
    }

    #[test]
    fn a_redirect_cannot_carry_a_retarget() {
        let directive = Directive::redirect("/done")
            .retarget("#form")
            .trigger("saved");
        assert_eq!(directive.headers(), [("dp-redirect", "/done".to_string())]);
    }

    #[test]
    fn a_swap_carries_every_part_it_was_given() {
        let directive = Directive::swap()
            .retarget("#form")
            .reswap(Style::OuterHtml)
            .trigger("saved")
            .trigger("cart:changed");
        let mut map = http::HeaderMap::new();
        directive.apply(&mut map).expect("valid values");
        assert_eq!(map["dp-retarget"], "#form");
        assert_eq!(map["dp-reswap"], "outerHTML");
        assert_eq!(map["dp-trigger"], "saved,cart:changed");
    }

    #[test]
    fn a_value_with_a_line_break_is_an_error_not_a_split_header() {
        let mut map = http::HeaderMap::new();
        assert!(Directive::redirect("/a\r\nset-cookie: x=1")
            .apply(&mut map)
            .is_err());
    }

    #[test]
    fn an_oob_replace_marks_the_root_element() {
        assert_eq!(
            Oob::replace(r#"<li id="n">1</li>"#).as_str(),
            r#"<li dp-swap-oob="outerHTML" id="n">1</li>"#
        );
        assert_eq!(
            Oob::replace("<hr/>").as_str(),
            r#"<hr dp-swap-oob="outerHTML"/>"#
        );
    }

    #[test]
    fn an_oob_morph_marks_the_root_element() {
        assert_eq!(
            Oob::morph(r#"<li id="n">1</li>"#).as_str(),
            r#"<li dp-swap-oob="morph" id="n">1</li>"#
        );
    }

    #[test]
    fn a_wrapped_oob_names_its_selector_escaped() {
        assert_eq!(
            Oob::append(r#"[data-x="1"]"#, "<b>hi</b>").as_str(),
            r#"<div dp-swap-oob="beforeend:[data-x=&quot;1&quot;]"><b>hi</b></div>"#
        );
        assert_eq!(
            Oob::delete("#gone").as_str(),
            r#"<div dp-swap-oob="delete:#gone"></div>"#
        );
    }

    #[test]
    fn a_key_refuses_what_would_split_a_list() {
        assert!(Key::new("posts:42").is_ok());
        let long = "x".repeat(257);
        for bad in ["", "two words", "a,b", "tab\there", long.as_str()] {
            let error = Key::new(bad).expect_err(bad);
            assert!(error.to_string().contains("help: "), "{error}");
        }
    }

    #[test]
    fn invalidate_writes_each_key_once_and_only_on_a_swap() {
        let posts = Key::from_static("posts");
        let directive = Directive::swap()
            .invalidate(posts.clone())
            .invalidate(Key::from_static("posts:7"))
            .invalidate(posts.clone());
        let mut map = http::HeaderMap::new();
        directive.apply(&mut map).expect("valid values");
        assert_eq!(map["dp-invalidate"], "posts, posts:7");
        assert_eq!(
            Directive::Refresh.invalidate(posts).headers(),
            [("dp-refresh", "true".to_string())]
        );
    }

    #[test]
    fn a_region_refuses_an_interval_under_five_seconds() {
        let error = Region::new("feed", "/feed")
            .every(Duration::from_secs(1))
            .expect_err("1 s");
        assert!(error.to_string().contains("help: "), "{error}");
        assert!(Region::new("feed", "/feed").every(MIN_EVERY).is_ok());
    }

    #[test]
    fn a_plain_region_writes_the_least() {
        let region = Region::new("feed", "/feed.html").whole();
        assert_eq!(
            region.attrs(),
            [
                ("id", "feed".to_string()),
                ("dp-get", "/feed.html".to_string()),
                ("dp-trigger", "dp:refetch".to_string()),
                ("dp-target", "this".to_string()),
                ("dp-swap", "innerHTML".to_string()),
            ]
        );
        let half = Region::new("x", "/").stale(Duration::from_millis(1500));
        assert!(half.attrs().contains(&("dp-stale", "1500ms".to_string())));
    }

    #[test]
    fn the_query_script_can_be_inlined() {
        assert!(!QUERY.contains("</script"));
        assert!(QUERY.contains("if (!doc || g.dpquery) return;"));
        assert!(SCRIPT.contains("DP-Invalidate"));
    }

    #[test]
    fn the_script_can_be_inlined() {
        assert!(!SCRIPT.contains("</script"));
        for verb in ["dp-post", "dp-put", "dp-patch", "dp-delete"] {
            assert!(SCRIPT.contains(&verb[3..]), "{verb}");
        }
        for header in [
            "DP-Redirect",
            "DP-Retarget",
            "DP-Reswap",
            "DP-Trigger",
            "DP-Refresh",
        ] {
            assert!(SCRIPT.contains(header), "{header}");
        }
    }
}
