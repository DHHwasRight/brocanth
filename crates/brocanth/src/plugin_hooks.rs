//! The request, response and error seams, and the type-level record of which
//! of them an application installed.
//!
//! # Free when nobody asks
//!
//! The constraint is the whole design here: **a hook nobody registers must
//! cost nothing** — no allocation, no dynamic dispatch, and no branch on an
//! empty list in the hot path. A `Vec` that is empty still has to be looked at
//! to find that out, so emptiness cannot be a run-time fact. It is a fact
//! about the application's *type*.
//!
//! [`AppBuilder`](crate::plugin_app::AppBuilder) carries a second type
//! parameter beside the context provider list: a [`HookFamilies`] record,
//! starting at [`NoHooks`] and widened by
//! [`plugin_hooking`](crate::plugin_app::AppBuilder::plugin_hooking). Every
//! entry point here is generic over that
//! record and opens with `if !H::REQUEST { return … }`, which is a constant
//! after monomorphisation. `tests/hooks_cost_nothing.rs` reads the generated
//! LLVM IR and fails if the empty pipeline is anything other than a `ret`.
//!
//! The price is one extra builder method. `.plugin(p)` registers a plugin;
//! `.plugin_hooking(p)` registers a plugin **and** installs its hooks, and a
//! plugin that hooks declares `const INSTALLS_HOOKS: bool = true` so that
//! reaching for the wrong one fails the build with the line to write instead.
//! See ADR 1 in PLAN.md.
//!
//! # When each one fires
//!
//! ```text
//! before_dispatch   request hooks, declared order           may short-circuit
//!     dispatch      the application's handler
//!     on_error      error hooks, declared order             first answer wins
//! on_headers        response hooks, reverse declared order  every response
//! on_body           response hooks, reverse declared order  buffered only
//! after_dispatch    request hooks, reverse declared order   read-only
//! ```
//!
//! "Declared order" is the order of the phases first, then the [`Order`]
//! inside each phase: request hooks run `Identify`, `Guard`, `Cache`, and
//! response hooks run `Cache`, `Guard`, `Identify`, `Encode`. See
//! [`Phase`].
//!
//! Response hooks run inside-out, like an onion, so a hook declared *after*
//! another sees the response *first*. That is what compression needs: an ETag
//! hook ordered before it computes the tag over the body the client will
//! actually be able to verify, and compression, declared last, wraps the
//! result.
//!
//! One hook's `on_headers` and `on_body` run together, in that order, before
//! the next hook is asked anything. `on_body` does not run at all when the
//! body is a [`Body::Streaming`]: see [`ResponseHook`] for what each of
//! compression, the partial-navigation headers and `ETag` does about that.
//!
//! `after_dispatch` runs whatever happened — a short-circuit, a handler error,
//! a response hook failure — because a logger that only logs the happy path is
//! not a logger.
//!
//! # The request hook that waits
//!
//! [`AsyncRequestHook`] is a fifth family, for the hook that must read a
//! session store before the handler runs. It is a second **trait**, because
//! its `before_dispatch` returns a future, and a second **marker**
//! ([`OnAsyncRequest`]), because the record has to say whether the chain
//! survives compilation. It is **not** a second phase and **not** a second
//! list.
//!
//! One list, one [`sort`](crate::plugin_order::sort), one declared order.
//! `after("auth.session")` means the same thing whichever kind
//! `auth.session` is, and a cycle across the two kinds is the same build
//! error as a cycle within one. The cost of that decision is stated once and
//! loudly:
//!
//! > **An application that installs an async request hook cannot use
//! > [`Pipeline::run`], [`Pipeline::begin`] or `App::run`.** They are a
//! > compile error for it, not a silent skip. It calls
//! > [`Pipeline::begin_async`], awaits the handler, and calls
//! > [`Pipeline::finish`].
//!
//! The alternative — two lists, the sync one drained before the async one —
//! was rejected. It makes `after("auth.session")` true or false depending on
//! a property of `auth.session` that its author never wrote down, and it
//! cannot express "load the session, then stamp the request id" at all if the
//! two hooks land in the wrong lists. A seam that cannot be declared is a
//! seam that gets discovered in production.
//!
//! `after_dispatch` has no async twin. It cannot fail, cannot change the
//! response, and runs after the response is final, so waiting there holds the
//! connection open for work the client is not waiting for. An async hook's
//! `after_dispatch` is the ordinary synchronous one, in the ordinary reverse
//! order, among the ordinary hooks.

use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::marker::PhantomData;

use crate::plugin_api::{Plugin, PluginError};
use crate::plugin_body::{Body, Streaming};
use crate::plugin_model::{ModelEvent, ModelHook, ModelHooks};
use crate::plugin_order::{HookId, Order, Ordered, Phase};
use crate::plugin_routes::BoxFuture;

/// The request a hook sees. Buffered, because the framework buffers: PLAN.md
/// §3, *"Buffered render, clean 500 — no half-written responses."*
pub type Request = http::Request<Vec<u8>>;

/// The response a hook sees.
///
/// The body is a [`Body`] rather than a `Vec<u8>`, because an SSE endpoint, a
/// streamed shell and a large download all have to answer before the last
/// byte exists. [`Body::Buffered`] is still what a rendered page is, and
/// still what PLAN.md §3's clean 500 depends on.
pub type Response = http::Response<Body>;

/// A response without its body: the status, the version, the headers and the
/// extensions.
///
/// What [`ResponseHook::on_headers`] rewrites. It is `http`'s own type, so a
/// hook writes `head.headers.insert(..)` and `head.status` with no wrapper in
/// the way.
pub type ResponseHead = http::response::Parts;

// ---------------------------------------------------------------------------
// The type-level record of installed families
// ---------------------------------------------------------------------------

/// Which hook families an application installed, as a fact the compiler knows.
///
/// A plugin names one of these as its [`HookSource::Families`]; the builder
/// unions them with [`Both`] as plugins are registered. Nothing implementing
/// this trait has a value — they are markers, and every one of them is
/// zero-sized.
pub trait HookFamilies: 'static {
    const REQUEST: bool;
    const RESPONSE: bool;
    const ERROR: bool;
    const MODEL: bool;

    /// The plugin installed an [`AsyncRequestHook`].
    ///
    /// Defaulted, so a record written before this family existed still
    /// compiles. A record that says `true` here makes the **synchronous**
    /// request entry points a compile error for that application: see
    /// [`Pipeline::before_dispatch`].
    const ASYNC_REQUEST: bool = false;

    /// Whether any family at all is installed.
    const ANY: bool =
        Self::REQUEST || Self::RESPONSE || Self::ERROR || Self::MODEL || Self::ASYNC_REQUEST;
}

/// No hooks. Where every application starts, and where most of them stay.
pub struct NoHooks;

/// The plugin hooks the request: before dispatch, after dispatch, or both.
pub struct OnRequest;

/// The plugin hooks the request and waits while it does.
///
/// A separate marker from [`OnRequest`] because the two traits have different
/// signatures, **not** because the two run in separate phases. Both land in
/// one chain and one declared order: see [`Pipeline::before_dispatch_async`].
pub struct OnAsyncRequest;

/// The plugin rewrites responses.
pub struct OnResponse;

/// The plugin turns errors into responses.
pub struct OnError;

/// The plugin hooks model events an ORM emits.
pub struct OnModel;

/// Both of two records. A plugin that hooks two families writes
/// `Both<OnRequest, OnResponse>`.
pub struct Both<A, B>(PhantomData<fn() -> (A, B)>);

impl HookFamilies for NoHooks {
    const REQUEST: bool = false;
    const RESPONSE: bool = false;
    const ERROR: bool = false;
    const MODEL: bool = false;
    const ASYNC_REQUEST: bool = false;
}

impl HookFamilies for OnRequest {
    const REQUEST: bool = true;
    const RESPONSE: bool = false;
    const ERROR: bool = false;
    const MODEL: bool = false;
    const ASYNC_REQUEST: bool = false;
}

impl HookFamilies for OnAsyncRequest {
    const REQUEST: bool = false;
    const RESPONSE: bool = false;
    const ERROR: bool = false;
    const MODEL: bool = false;
    const ASYNC_REQUEST: bool = true;
}

impl HookFamilies for OnResponse {
    const REQUEST: bool = false;
    const RESPONSE: bool = true;
    const ERROR: bool = false;
    const MODEL: bool = false;
    const ASYNC_REQUEST: bool = false;
}

impl HookFamilies for OnError {
    const REQUEST: bool = false;
    const RESPONSE: bool = false;
    const ERROR: bool = true;
    const MODEL: bool = false;
    const ASYNC_REQUEST: bool = false;
}

impl HookFamilies for OnModel {
    const REQUEST: bool = false;
    const RESPONSE: bool = false;
    const ERROR: bool = false;
    const MODEL: bool = true;
    const ASYNC_REQUEST: bool = false;
}

impl<A: HookFamilies, B: HookFamilies> HookFamilies for Both<A, B> {
    const REQUEST: bool = A::REQUEST || B::REQUEST;
    const RESPONSE: bool = A::RESPONSE || B::RESPONSE;
    const ERROR: bool = A::ERROR || B::ERROR;
    const MODEL: bool = A::MODEL || B::MODEL;
    const ASYNC_REQUEST: bool = A::ASYNC_REQUEST || B::ASYNC_REQUEST;
}

// ---------------------------------------------------------------------------
// Per-request scratch
// ---------------------------------------------------------------------------

/// What hooks hand each other inside one request.
///
/// A `before`/`after` pair needs somewhere to put a timer, and the context is
/// sealed once built. This is that place: typed by the key's own type, so
/// there is no string to misspell, and empty until somebody writes — an empty
/// `HashMap` does not allocate.
#[derive(Default)]
pub struct RequestState {
    map: HashMap<TypeId, Box<dyn Any + Send + Sync>>,
}

impl RequestState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Stores a value, returning what it replaced.
    pub fn insert<T: Send + Sync + 'static>(&mut self, value: T) -> Option<T> {
        self.map
            .insert(TypeId::of::<T>(), Box::new(value))
            .and_then(|b| b.downcast::<T>().ok().map(|b| *b))
    }

    pub fn get<T: Send + Sync + 'static>(&self) -> Option<&T> {
        self.map
            .get(&TypeId::of::<T>())
            .and_then(|b| b.downcast_ref::<T>())
    }

    pub fn get_mut<T: Send + Sync + 'static>(&mut self) -> Option<&mut T> {
        self.map
            .get_mut(&TypeId::of::<T>())
            .and_then(|b| b.downcast_mut::<T>())
    }

    /// Takes a value out.
    pub fn take<T: Send + Sync + 'static>(&mut self) -> Option<T> {
        self.map
            .remove(&TypeId::of::<T>())
            .and_then(|b| b.downcast::<T>().ok().map(|b| *b))
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }
}

impl std::fmt::Debug for RequestState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RequestState")
            .field("len", &self.len())
            .finish()
    }
}

/// The request URI as the client sent it, before a hook rewrote it.
///
/// A hook that changes the URI (the `i18n` hook takes `/fr` off
/// `/fr/about`) records the original here with [`ClientUri::record`]. A
/// hook that must key on what the client asked for (the route cache, the
/// analytics count) reads it with [`ClientUri::of`]. Absent when nothing
/// rewrote the URI. A general type, so the reader needs no dependency on
/// the crate that rewrote, and a later rewrite (a base path, a host
/// mapping) records the same value.
///
/// ```
/// use brocanth::plugin_hooks::{ClientUri, RequestState};
///
/// let mut request = http::Request::builder().uri("/fr/about").body(Vec::new()).unwrap();
/// let mut state = RequestState::new();
/// ClientUri::record(&mut state, request.uri());
/// *request.uri_mut() = "/about".parse().unwrap();
/// assert_eq!(ClientUri::of(&request, &state).path(), "/fr/about");
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClientUri(pub http::Uri);

impl ClientUri {
    /// Records `uri` as the client's, unless an earlier hook recorded one:
    /// the first rewrite holds the URI the client sent.
    pub fn record(state: &mut RequestState, uri: &http::Uri) {
        if state.get::<ClientUri>().is_none() {
            state.insert(ClientUri(uri.clone()));
        }
    }

    /// The URI the client sent: the recorded one, else the request's own.
    pub fn of<'a>(request: &'a Request, state: &'a RequestState) -> &'a http::Uri {
        state
            .get::<ClientUri>()
            .map_or_else(|| request.uri(), |client| &client.0)
    }
}

/// What a response depends on besides its URL, as the hooks that know say.
///
/// A hook that writes `Vary` writes it for one of two reasons, and a store
/// of whole responses (the route cache) must tell them apart:
///
/// - **An input.** The hook reads a request header and hands what it read
///   to the handler: the `i18n` hook's locale, dp-swap's partial depth.
///   The handler's bytes then differ by that header. The hook declares the
///   value it read with [`Variance::input`] **before the handler runs**, in
///   a small, normal form (`fr`, not the whole `Accept-Language`). A store
///   keys on it, and a lookup that runs after the hook builds the same key.
/// - **A rewrite.** The hook changes the response on the way out and does
///   so again on every response, a stored one too: compression
///   (`Accept-Encoding`), CORS (`Origin`), the flash message (`Cookie`).
///   The handler's bytes do not differ by that header. The hook says so
///   with [`Variance::reapplied`].
///
/// A store refuses a response whose `Vary` names a header that is neither
/// an input it keyed on nor reapplied: it cannot know what the header
/// changes. A hook that does neither costs a cache miss, never a wrong
/// page. See `docs/cache.md`, decision C2.
///
/// ```
/// use brocanth::plugin_hooks::{RequestState, Variance};
/// use http::header::{ACCEPT_ENCODING, ACCEPT_LANGUAGE};
///
/// let mut state = RequestState::new();
/// // A request hook, before the handler: the locale it chose.
/// Variance::input(&mut state, "locale", "fr", [ACCEPT_LANGUAGE]);
/// // A response hook: compression varies, and compresses a hit again.
/// Variance::reapplied(&mut state, [ACCEPT_ENCODING]);
///
/// let variance = Variance::of(&state).unwrap();
/// assert_eq!(variance.key(), Some(vec![("locale", "fr")]));
/// assert!(variance.input_headers().any(|h| h == ACCEPT_LANGUAGE));
/// assert!(variance.is_reapplied(&ACCEPT_ENCODING));
/// ```
#[derive(Clone, Debug, Default)]
pub struct Variance {
    inputs: Vec<VaryInput>,
    reapplied: Vec<http::HeaderName>,
}

#[derive(Clone, Debug)]
struct VaryInput {
    name: &'static str,
    /// `None`: the answer depends on the headers in a way no small value
    /// holds ([`Variance::unkeyed`]).
    value: Option<String>,
    headers: Vec<http::HeaderName>,
}

impl Variance {
    /// Declares that the handler's answer depends on `value`, which the
    /// hook read from the request headers `headers`. `name` names the
    /// input (`locale`); a second declaration of one name replaces the
    /// first.
    pub fn input(
        state: &mut RequestState,
        name: &'static str,
        value: impl Into<String>,
        headers: impl IntoIterator<Item = http::HeaderName>,
    ) {
        Self::declare(state, name, Some(value.into()), headers);
    }

    /// Declares that the handler's answer depends on `headers` in a way no
    /// small value holds. A store keeps nothing for this request.
    pub fn unkeyed(
        state: &mut RequestState,
        name: &'static str,
        headers: impl IntoIterator<Item = http::HeaderName>,
    ) {
        Self::declare(state, name, None, headers);
    }

    /// Declares that the hook's own `Vary: headers` describes a change it
    /// makes on the way out, on every response. The handler's bytes do not
    /// differ by these headers.
    pub fn reapplied(
        state: &mut RequestState,
        headers: impl IntoIterator<Item = http::HeaderName>,
    ) {
        let variance = Self::get_or_insert(state);
        for header in headers {
            if !variance.reapplied.contains(&header) {
                variance.reapplied.push(header);
            }
        }
    }

    /// What the hooks declared for this request, if anything.
    pub fn of(state: &RequestState) -> Option<&Variance> {
        state.get::<Variance>()
    }

    /// The inputs as `(name, value)`, sorted by name, so two requests with
    /// the same inputs give the same list. `None` when an input is
    /// [`unkeyed`](Self::unkeyed).
    pub fn key(&self) -> Option<Vec<(&'static str, &str)>> {
        let mut key = self
            .inputs
            .iter()
            .map(|input| Some((input.name, input.value.as_deref()?)))
            .collect::<Option<Vec<_>>>()?;
        key.sort_unstable_by_key(|(name, _)| *name);
        Some(key)
    }

    /// Every header an input read. A store whose key holds the inputs may
    /// answer a response that varies on these.
    pub fn input_headers(&self) -> impl Iterator<Item = &http::HeaderName> {
        self.inputs.iter().flat_map(|i| i.headers.iter())
    }

    /// Whether a hook declared its `Vary` on `header` reapplied.
    pub fn is_reapplied(&self, header: &http::HeaderName) -> bool {
        self.reapplied.contains(header)
    }

    fn declare(
        state: &mut RequestState,
        name: &'static str,
        value: Option<String>,
        headers: impl IntoIterator<Item = http::HeaderName>,
    ) {
        let input = VaryInput {
            name,
            value,
            headers: headers.into_iter().collect(),
        };
        let variance = Self::get_or_insert(state);
        variance.inputs.retain(|i| i.name != name);
        variance.inputs.push(input);
    }

    fn get_or_insert(state: &mut RequestState) -> &mut Variance {
        if state.get::<Variance>().is_none() {
            state.insert(Variance::default());
        }
        state
            .get_mut::<Variance>()
            .expect("inserted on the line above")
    }
}

// ---------------------------------------------------------------------------
// The error a handler can fail with
// ---------------------------------------------------------------------------

/// Anything a handler or a hook failed with, carried without being understood.
///
/// The core cannot know what a validation failure is, or an authorisation
/// failure, so it does not try: it carries the error and lets an
/// [`ErrorHook`] recognise its own type through [`HandlerError::downcast_ref`]
/// and answer. An error nobody recognises becomes a bare 500.
#[derive(Debug)]
pub struct HandlerError {
    inner: Box<dyn std::error::Error + Send + Sync + 'static>,
}

impl HandlerError {
    pub fn new<E: std::error::Error + Send + Sync + 'static>(error: E) -> Self {
        Self {
            inner: Box::new(error),
        }
    }

    /// For the error that is only a sentence.
    pub fn message(message: impl Into<String>) -> Self {
        Self::new(PluginError::new(message))
    }

    /// The error as its own type, when this is the hook that owns it.
    pub fn downcast_ref<E: std::error::Error + 'static>(&self) -> Option<&E> {
        self.inner.downcast_ref::<E>()
    }

    /// Whether the error is an `E`.
    pub fn is<E: std::error::Error + 'static>(&self) -> bool {
        self.inner.is::<E>()
    }

    pub fn as_error(&self) -> &(dyn std::error::Error + Send + Sync + 'static) {
        self.inner.as_ref()
    }
}

impl std::fmt::Display for HandlerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.inner.fmt(f)
    }
}

impl std::error::Error for HandlerError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.inner.source()
    }
}

impl From<PluginError> for HandlerError {
    fn from(e: PluginError) -> Self {
        Self::new(e)
    }
}

// ---------------------------------------------------------------------------
// The three hot-path traits
// ---------------------------------------------------------------------------

/// What `before_dispatch` decided.
pub enum Flow {
    /// Carry on to the next hook, and then to the handler.
    Continue,
    /// Answer now. No later request hook runs, and neither does the handler;
    /// response hooks and `after_dispatch` still do.
    Respond(Box<Response>),
}

impl Flow {
    /// Answer now with this response.
    pub fn respond(response: Response) -> Self {
        Flow::Respond(Box::new(response))
    }

    pub fn is_continue(&self) -> bool {
        matches!(self, Flow::Continue)
    }
}

impl std::fmt::Debug for Flow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Flow::Continue => f.write_str("Continue"),
            Flow::Respond(r) => write!(f, "Respond({})", r.status()),
        }
    }
}

/// Around dispatch.
///
/// `before_dispatch` runs in declared order and may short-circuit;
/// `after_dispatch` runs in reverse declared order, sees the finished
/// response, and cannot change it.
///
/// `after_dispatch` runs for every hook in the chain, for every response:
/// also for the hooks after one that stopped the chain, whose
/// `before_dispatch` never ran. A request log needs that: it sees the 401 or
/// the 429 that an earlier hook answered, wherever it sits in the chain. So
/// a hook that reads, in `after_dispatch`, a value its own `before_dispatch`
/// put on the [`RequestState`] must handle its absence. A logger implements both; a metrics plugin
/// implements both; a request-id plugin implements only the first.
pub trait RequestHook: Send + Sync + 'static {
    /// Before the handler. Returning [`Flow::Respond`] stops the chain and the
    /// handler; returning `Err` stops them too and goes to the error hooks.
    fn before_dispatch(
        &self,
        request: &mut Request,
        state: &mut RequestState,
    ) -> Result<Flow, PluginError> {
        let _ = (request, state);
        Ok(Flow::Continue)
    }

    /// After the response is final. Cannot fail, because there is nothing left
    /// to fail into.
    fn after_dispatch(&self, request: &Request, response: &Response, state: &mut RequestState) {
        let _ = (request, response, state);
    }
}

/// Around dispatch, for a hook that waits.
///
/// The same seam as [`RequestHook`], with one difference: `before_dispatch`
/// returns a future, so the hook may read a session store, a cache or an HTTP
/// service before the handler runs. Everything else is the same, and that is
/// deliberate.
///
/// # One chain, not two
///
/// `OnRequest` and [`OnAsyncRequest`] are two families, two traits and two
/// shapes of `before_dispatch`. They are **not** two phases. Both kinds go
/// into one list, sorted once by [`sort`](crate::plugin_order::sort), so
/// `after("auth.session")` means the same thing whichever kind
/// `auth.session` is and whichever kind declared it. See
/// [`Pipeline::before_dispatch_async`] for what that costs.
///
/// # `after_dispatch` is not async, on purpose
///
/// It cannot fail, cannot change the response, and runs after the response is
/// final. Waiting there holds the connection open to do work the client is not
/// waiting for; a plugin that wants that wants a job queue. So the signature
/// here is the synchronous one, byte for byte the same as
/// [`RequestHook::after_dispatch`], and an async hook that started a timer in
/// `before_dispatch` still stops it in the right place and the right order.
///
/// # Writing one without `async_trait`
///
/// The core has no dependencies to spend on that, so the method returns a
/// [`BoxFuture`] and the body is an `async move` block:
///
/// ```
/// use brocanth::plugin_api::PluginError;
/// use brocanth::plugin_hooks::{AsyncRequestHook, Flow, Request, RequestState};
/// use brocanth::plugin_routes::BoxFuture;
///
/// struct LoadSession;
///
/// impl AsyncRequestHook for LoadSession {
///     fn before_dispatch<'a>(
///         &'a self,
///         request: &'a mut Request,
///         state: &'a mut RequestState,
///     ) -> BoxFuture<'a, Result<Flow, PluginError>> {
///         Box::pin(async move {
///             let _ = (request, state);
///             Ok(Flow::Continue)
///         })
///     }
/// }
/// ```
pub trait AsyncRequestHook: Send + Sync + 'static {
    /// Before the handler, with an `.await` available.
    ///
    /// [`Flow::Respond`] and `Err` mean exactly what they mean on
    /// [`RequestHook::before_dispatch`]: the rest of the chain does not run,
    /// the handler does not run, and response hooks and `after_dispatch`
    /// still do. "The rest of the chain" is the whole chain, sync hooks
    /// included, because there is only one.
    fn before_dispatch<'a>(
        &'a self,
        request: &'a mut Request,
        state: &'a mut RequestState,
    ) -> BoxFuture<'a, Result<Flow, PluginError>>;

    /// After the response is final. Synchronous, for the reason in the trait
    /// header.
    fn after_dispatch(&self, request: &Request, response: &Response, state: &mut RequestState) {
        let _ = (request, response, state);
    }
}

/// One step of the request chain: a hook that returns, or a hook that waits.
///
/// Private to the crate because it is a representation, not a seam. A plugin
/// implements [`RequestHook`] or [`AsyncRequestHook`]; this is only how the
/// pipeline keeps them in one order.
pub(crate) enum RequestStep {
    Sync(Box<dyn RequestHook>),
    Async(Box<dyn AsyncRequestHook>),
}

impl RequestStep {
    fn after_dispatch(&self, request: &Request, response: &Response, state: &mut RequestState) {
        match self {
            Self::Sync(hook) => hook.after_dispatch(request, response, state),
            Self::Async(hook) => hook.after_dispatch(request, response, state),
        }
    }
}

/// What the body is, to a hook that runs before the first byte.
///
/// A [`ResponseHook::on_headers`] gets one of these, so a hook cannot rewrite
/// a header on a claim about bytes it has not seen. Matching on it is how
/// every response hook states what it does about a stream, instead of being
/// silently skipped for one.
pub enum BodyShape<'a> {
    /// Every byte is in memory. [`ResponseHook::on_body`] runs next, over
    /// exactly these bytes.
    Buffered {
        /// How many bytes there are.
        len: usize,
    },
    /// The body has not been produced. [`ResponseHook::on_body`] will **not**
    /// run: there is nothing to hash and nothing to rewrite in place.
    ///
    /// A hook that must act on the bytes anyway wraps the stream with
    /// [`Streaming::wrap`], which is what compression does here. A hook that
    /// cannot — `ETag` is the example, because a tag over a body nobody has
    /// read yet would be a tag over nothing — does nothing and says so.
    Streaming(&'a mut Streaming),
}

impl BodyShape<'_> {
    /// Whether the body has still to be produced.
    pub fn is_streaming(&self) -> bool {
        matches!(self, Self::Streaming(_))
    }

    /// How many bytes the body is, when that is knowable. [`None`] for a
    /// stream, which is also the answer to "what `content-length` do I set".
    pub fn len(&self) -> Option<usize> {
        match self {
            Self::Buffered { len } => Some(*len),
            Self::Streaming(_) => None,
        }
    }

    /// Whether the body is known to carry no bytes. `false` for a stream.
    pub fn is_empty(&self) -> bool {
        self.len() == Some(0)
    }
}

impl std::fmt::Debug for BodyShape<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Buffered { len } => f.debug_struct("Buffered").field("len", len).finish(),
            Self::Streaming(_) => f.write_str("Streaming"),
        }
    }
}

/// Rewriting a response, in two halves, because a response has two moments.
///
/// Runs in **reverse** declared order, so the hook declared last is the
/// outermost and sees the response first. Compression, partial-navigation
/// headers and ETag all live here.
///
/// # Why there are two methods and not one
///
/// `on_response(&mut Response)` was one method, and it could only be honest
/// about a body that was already complete. A streaming body has two different
/// moments and the old signature collapsed them:
///
/// | | runs for a buffered body | runs for a stream |
/// |---|---|---|
/// | [`on_headers`](ResponseHook::on_headers) | yes | **yes**, before the first byte |
/// | [`on_body`](ResponseHook::on_body) | yes | **no**, there is no body yet |
///
/// `on_headers` is required rather than defaulted on purpose. The failure
/// being designed out is a stream that quietly skips compression, the
/// `DP-Partial` headers and `ETag`; a hook author who has to write
/// `on_headers` has to look at [`BodyShape`] and decide what a stream gets.
///
/// # What each of the three hooks §8 names does here
///
/// * **Partial-navigation headers** (`DP-Partial`) are headers. They go in
///   `on_headers` and they work for a stream unchanged.
/// * **Compression** sets a header *and* rewrites bytes. For a buffered body
///   it does both, in `on_headers` and `on_body`. For a stream it sets the
///   header and calls [`Streaming::wrap`] in `on_headers`, putting a
///   compressing stream around the one the handler built — announcing an
///   encoding without wrapping would be the silent skip.
/// * **`ETag`** is a hash of the whole body, so for a stream it is simply
///   **unavailable**. There is nothing to hash, and a weak tag over the
///   headers would be a tag that two different bodies share. The hook
///   computes nothing and sets nothing; `on_headers` is where it says so, in
///   one `BodyShape::Streaming => {}` arm somebody can read.
///
/// ```
/// use brocanth::plugin_api::PluginError;
/// use brocanth::plugin_hooks::{
///     BodyShape, Request, RequestState, ResponseHead, ResponseHook,
/// };
///
/// /// A tag over the body, which a stream does not have.
/// struct ETag;
///
/// impl ResponseHook for ETag {
///     fn on_headers(
///         &self,
///         _request: &Request,
///         _head: &mut ResponseHead,
///         body: BodyShape<'_>,
///         _state: &mut RequestState,
///     ) -> Result<(), PluginError> {
///         match body {
///             // Nothing to do yet; the bytes arrive in `on_body`.
///             BodyShape::Buffered { .. } => Ok(()),
///             // Unavailable, and said rather than skipped: there is no
///             // body to hash and there never will be one in hand.
///             BodyShape::Streaming(_) => Ok(()),
///         }
///     }
///
///     fn on_body(
///         &self,
///         _request: &Request,
///         head: &mut ResponseHead,
///         body: &mut Vec<u8>,
///         _state: &mut RequestState,
///     ) -> Result<(), PluginError> {
///         let tag = format!("\"{}\"", body.len());
///         let value = http::HeaderValue::from_str(&tag).expect("digits and quotes");
///         head.headers.insert(http::header::ETAG, value);
///         Ok(())
///     }
/// }
/// ```
pub trait ResponseHook: Send + Sync + 'static {
    /// The status and the headers, before the first byte, for **every**
    /// response — a stream included.
    ///
    /// Returning `Err` replaces the response with a 500 and skips the
    /// remaining response hooks. `after_dispatch` still runs.
    fn on_headers(
        &self,
        request: &Request,
        head: &mut ResponseHead,
        body: BodyShape<'_>,
        state: &mut RequestState,
    ) -> Result<(), PluginError>;

    /// The whole body, for a **buffered** response only.
    ///
    /// Runs straight after this hook's own
    /// [`on_headers`](ResponseHook::on_headers), so one hook still sees the
    /// head and the body together and the reverse declared order is the order
    /// it always was. It does not run at all for a stream, which is the point
    /// of the split: a hook can never be handed a body that is not finished.
    ///
    /// `head` is here too, because the things that rewrite a body then have
    /// something to say about it: `ETag` sets a tag, compression sets
    /// `content-encoding`. Framing headers are not a hook's business —
    /// `content-length` and `transfer-encoding` are set by the transport
    /// after every hook has run.
    ///
    /// Defaulted to doing nothing, so a hook that only touches headers writes
    /// nothing here.
    fn on_body(
        &self,
        request: &Request,
        head: &mut ResponseHead,
        body: &mut Vec<u8>,
        state: &mut RequestState,
    ) -> Result<(), PluginError> {
        let _ = (request, head, body, state);
        Ok(())
    }
}

/// Turning an error into a response.
///
/// Runs in declared order; the **first** hook that answers `Some` wins and the
/// rest do not run. A validation plugin recognises its own `ValidationErrors`
/// and re-renders the form; an auth plugin recognises `Unauthorized` and
/// redirects; the core recognises neither and falls back to a bare 500.
pub trait ErrorHook: Send + Sync + 'static {
    fn on_error(
        &self,
        error: &HandlerError,
        request: &Request,
        state: &mut RequestState,
    ) -> Option<Response>;
}

// ---------------------------------------------------------------------------
// Registration
// ---------------------------------------------------------------------------

/// Where a plugin puts its hooks.
///
/// Handed to [`HookSource::install_hooks`]. Each call takes a name, which is
/// qualified with the instance name so that two instances of one plugin get
/// two distinguishable hooks, and an [`Order`].
///
/// A name that the application turned off with
/// [`AppBuilder::hooks_off`](crate::plugin_app::AppBuilder::hooks_off) is
/// dropped here: the hook never enters a chain, so it costs nothing per
/// request, and [`Pipeline::skipped`] lists it. The plugin does not see the
/// difference, so it needs no code for the toggle.
pub struct HookRegistrar<'a> {
    instance: &'a str,
    request: &'a mut Vec<Ordered<RequestStep>>,
    response: &'a mut Vec<Ordered<Box<dyn ResponseHook>>>,
    error: &'a mut Vec<Ordered<Box<dyn ErrorHook>>>,
    model: &'a mut ModelHooks,
    toggles: Option<Toggles<'a>>,
}

/// The `hooks_off` part of a registrar: what to drop, and where to say so.
pub(crate) struct Toggles<'a> {
    /// The instance, as `hooks_off` received it.
    pub(crate) instance: &'static str,
    /// The names to drop.
    pub(crate) off: &'a [&'static str],
    /// Every name the plugin registered, dropped or not, in order.
    pub(crate) seen: &'a mut Vec<String>,
    /// The hooks dropped so far, for every instance.
    pub(crate) skipped: &'a mut Vec<Skipped>,
}

/// One hook that `hooks_off` dropped, and the chain it would have joined.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Skipped {
    pub(crate) instance: &'static str,
    pub(crate) name: &'static str,
    pub(crate) chain: Chain,
}

/// A list of hooks that sort together. An `Order` resolves inside one chain
/// only, so a skipped hook matters only to its own chain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Chain {
    /// The sync and the async request hooks share one chain.
    Request,
    Response,
    Error,
    /// One chain per model event type.
    Model(TypeId),
}

impl<'a> HookRegistrar<'a> {
    pub(crate) fn new(
        instance: &'a str,
        request: &'a mut Vec<Ordered<RequestStep>>,
        response: &'a mut Vec<Ordered<Box<dyn ResponseHook>>>,
        error: &'a mut Vec<Ordered<Box<dyn ErrorHook>>>,
        model: &'a mut ModelHooks,
    ) -> Self {
        Self {
            instance,
            request,
            response,
            error,
            model,
            toggles: None,
        }
    }

    /// Drops the hooks named in `toggles` instead of installing them.
    pub(crate) fn with_toggles(mut self, toggles: Toggles<'a>) -> Self {
        self.toggles = Some(toggles);
        self
    }

    /// The instance registering. The core fills this in; a plugin cannot claim
    /// another instance's name.
    pub fn instance(&self) -> &str {
        self.instance
    }

    /// Records `name`, and says whether `hooks_off` turned it off.
    fn is_off(&mut self, name: &str, chain: Chain) -> bool {
        let Some(toggles) = self.toggles.as_mut() else {
            return false;
        };
        toggles.seen.push(name.to_string());
        let Some(&off) = toggles.off.iter().find(|off| **off == name) else {
            return false;
        };
        toggles.skipped.push(Skipped {
            instance: toggles.instance,
            name: off,
            chain,
        });
        true
    }

    /// A request hook, in `phase`. The [`Order`] places it inside that
    /// phase; see [`Phase`] for the order of the phases.
    pub fn request(
        &mut self,
        name: &str,
        phase: Phase,
        order: Order,
        hook: impl RequestHook,
    ) -> &mut Self {
        if self.is_off(name, Chain::Request) {
            return self;
        }
        self.request.push(
            Ordered::new(
                HookId::new(self.instance, name),
                order,
                RequestStep::Sync(Box::new(hook)),
            )
            .in_phase(phase),
        );
        self
    }

    /// A request hook that waits. See [`AsyncRequestHook`].
    ///
    /// It goes into the **same** list as [`HookRegistrar::request`], so an
    /// `Order` may name a sync hook of its phase and be obeyed, and a sync
    /// hook may name this one and be obeyed. The plugin must also name
    /// [`OnAsyncRequest`] in its [`HookSource::Families`]; it is the record
    /// that decides whether the chain survives compilation at all, so a hook
    /// registered here and missing from there fails the build rather than
    /// going quiet.
    pub fn request_async(
        &mut self,
        name: &str,
        phase: Phase,
        order: Order,
        hook: impl AsyncRequestHook,
    ) -> &mut Self {
        if self.is_off(name, Chain::Request) {
            return self;
        }
        self.request.push(
            Ordered::new(
                HookId::new(self.instance, name),
                order,
                RequestStep::Async(Box::new(hook)),
            )
            .in_phase(phase),
        );
        self
    }

    /// A response hook, in `phase`. Response hooks run outward: `Cache`,
    /// `Guard`, `Identify`, then `Encode`, so `Encode` sees the bytes the
    /// client gets.
    pub fn response(
        &mut self,
        name: &str,
        phase: Phase,
        order: Order,
        hook: impl ResponseHook,
    ) -> &mut Self {
        if self.is_off(name, Chain::Response) {
            return self;
        }
        self.response.push(
            Ordered::new(
                HookId::new(self.instance, name),
                order,
                Box::new(hook) as Box<dyn ResponseHook>,
            )
            .in_phase(phase),
        );
        self
    }

    pub fn error(&mut self, name: &str, order: Order, hook: impl ErrorHook) -> &mut Self {
        if self.is_off(name, Chain::Error) {
            return self;
        }
        self.error.push(Ordered::new(
            HookId::new(self.instance, name),
            order,
            Box::new(hook) as Box<dyn ErrorHook>,
        ));
        self
    }

    /// A hook on a model event the ORM defines. See [`crate::plugin_model`].
    pub fn model<Ev: ModelEvent>(
        &mut self,
        name: &str,
        order: Order,
        hook: impl ModelHook<Ev>,
    ) -> &mut Self {
        if self.is_off(name, Chain::Model(TypeId::of::<Ev>())) {
            return self;
        }
        self.model
            .register::<Ev>(HookId::new(self.instance, name), order, hook);
        self
    }
}

/// A plugin that installs hooks.
///
/// Implemented *in addition to* [`Plugin`], and the application registers it
/// with [`AppBuilder::plugin_hooking`] rather than `plugin`, which is what
/// widens the application's [`HookFamilies`] record. Set
/// `Plugin::INSTALLS_HOOKS` to `true` in the same `impl Plugin` so that
/// registering it the other way is a build error rather than silence.
///
/// [`AppBuilder::plugin_hooking`]: crate::plugin_app::AppBuilder::plugin_hooking
pub trait HookSource: Plugin {
    /// Which families this plugin hooks. `OnRequest`, `Both<OnRequest,
    /// OnResponse>`, and so on.
    type Families: HookFamilies;

    /// Every name [`install_hooks`](HookSource::install_hooks) may pass to
    /// the registrar, whatever the configuration. Empty by default.
    ///
    /// Declare it when a hook depends on the configuration: `analytics`
    /// installs `count` only while `enabled` is true. Then
    /// [`AppBuilder::hooks_off`](crate::plugin_app::AppBuilder::hooks_off)
    /// accepts a name in this list that the configuration did not
    /// install, and [`Pipeline::skipped`] lists it. Without the list, a
    /// name that this install did not register stops the build, because
    /// it is a typo as far as the core can tell.
    const HOOKS: &'static [&'static str] = &[];

    /// The hooks [`AppBuilder::hooks_off`](crate::plugin_app::AppBuilder::hooks_off)
    /// may not turn off. Empty by default.
    ///
    /// List a hook the plugin is not safe without: a CSRF check, a session
    /// that authorization reads. Turning one off is then a
    /// [`BuildError::HooksOffRequired`](crate::plugin_app::BuildError::HooksOffRequired),
    /// not a quiet hole. The application can still leave the whole plugin
    /// out; that is a decision it makes in plain sight.
    const REQUIRED: &'static [&'static str] = &[];

    fn install_hooks(&self, registrar: &mut HookRegistrar<'_>) -> Result<(), PluginError>;
}

/// The names `plugin` registers, in registration order, without the
/// instance: `["count", "headers"]`.
///
/// It installs the hooks into a registrar that keeps nothing, so a test
/// can hold a crate's hook names to the list its scaffold manifest
/// declares (`Manifest::hook`). A hook that depends on the configuration
/// is in the list only when `plugin` was built with a configuration that
/// installs it.
pub fn hook_names<P: HookSource>(plugin: &P) -> Result<Vec<String>, PluginError> {
    let mut request = Vec::new();
    let mut response = Vec::new();
    let mut error = Vec::new();
    let mut model = ModelHooks::new();
    let mut seen = Vec::new();
    let mut skipped = Vec::new();
    let mut registrar =
        HookRegistrar::new(P::NAME, &mut request, &mut response, &mut error, &mut model)
            .with_toggles(Toggles {
                instance: P::NAME,
                off: &[],
                seen: &mut seen,
                skipped: &mut skipped,
            });
    plugin.install_hooks(&mut registrar)?;
    Ok(seen)
}

/// The phase of each request and response hook `plugin` registers, in
/// registration order: `[("count", Phase::Guard), ("headers",
/// Phase::Encode)]`. An error or model hook has no phase and is not listed.
///
/// A test holds these to the phases the crate's scaffold manifest declares
/// (`Hook::phase`), so `explain` cannot print a phase that does not run.
pub fn hook_phases<P: HookSource>(plugin: &P) -> Result<Vec<(String, Phase)>, PluginError> {
    let mut request = Vec::new();
    let mut response = Vec::new();
    let mut error = Vec::new();
    let mut model = ModelHooks::new();
    let mut registrar =
        HookRegistrar::new(P::NAME, &mut request, &mut response, &mut error, &mut model);
    plugin.install_hooks(&mut registrar)?;
    let request = request.iter().map(|o| (o.id.name(), o.phase));
    let response = response.iter().map(|o| (o.id.name(), o.phase));
    Ok(request
        .chain(response)
        .filter_map(|(name, phase)| phase.map(|phase| (name.to_string(), phase)))
        .collect())
}

// ---------------------------------------------------------------------------
// The pipeline
// ---------------------------------------------------------------------------

/// The sorted hooks of one application.
///
/// Built once, at the end of `AppBuilder::build`, and read-only after that.
/// It is a plain field of the [`App`](crate::plugin_app::App): two
/// applications in one process have two pipelines and cannot reach each
/// other's.
#[derive(Default)]
pub struct Pipeline {
    /// The sync and the async request hooks, in one declared order. The kind
    /// of each step is a property of the step, never of its position.
    request: Vec<RequestStep>,
    response: Vec<Box<dyn ResponseHook>>,
    error: Vec<Box<dyn ErrorHook>>,
    /// The hooks `hooks_off` dropped, as (instance, hook name).
    skipped: Vec<(&'static str, &'static str)>,
    /// The qualified name of each installed hook, chain by chain, in the
    /// order the chain runs them.
    names: HookNames,
}

/// The qualified names of the installed hooks (`instance.hook`), one list
/// per chain, each in the order its chain runs.
///
/// For a report: the routes command, a development panel. A name here is a
/// hook that runs for every request its chain reaches, unless an earlier
/// request hook answered.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct HookNames {
    /// The request hooks, sync and async, in declared order.
    pub request: Vec<String>,
    /// The response hooks.
    pub response: Vec<String>,
    /// The error hooks.
    pub error: Vec<String>,
}

impl Pipeline {
    pub(crate) fn from_parts(
        request: Vec<(String, RequestStep)>,
        response: Vec<(String, Box<dyn ResponseHook>)>,
        error: Vec<(String, Box<dyn ErrorHook>)>,
        skipped: Vec<(&'static str, &'static str)>,
    ) -> Self {
        let (request_names, request) = request.into_iter().unzip();
        let (response_names, response) = response.into_iter().unzip();
        let (error_names, error) = error.into_iter().unzip();
        Self {
            request,
            response,
            error,
            skipped,
            names: HookNames {
                request: request_names,
                response: response_names,
                error: error_names,
            },
        }
    }

    /// The qualified name of every installed hook, per chain, in run order.
    pub fn hook_names(&self) -> &HookNames {
        &self.names
    }

    /// The hooks that the application turned off with
    /// [`AppBuilder::hooks_off`](crate::plugin_app::AppBuilder::hooks_off),
    /// as `(instance, hook name)`, in registration order.
    ///
    /// A skipped hook is in no chain and never runs. This list is for a
    /// report: the settings report and the routes command print it, so a
    /// reader sees why `analytics.count` does not count.
    pub fn skipped(&self) -> &[(&'static str, &'static str)] {
        &self.skipped
    }

    /// How many [`RequestHook`]s are installed.
    pub fn request_hooks(&self) -> usize {
        self.request
            .iter()
            .filter(|s| matches!(s, RequestStep::Sync(_)))
            .count()
    }

    /// How many [`AsyncRequestHook`]s are installed.
    pub fn async_request_hooks(&self) -> usize {
        self.request
            .iter()
            .filter(|s| matches!(s, RequestStep::Async(_)))
            .count()
    }

    /// Whether any installed request hook waits.
    ///
    /// A value, not a type, so a server layer can log it. The decision that
    /// matters is the type-level one on [`HookFamilies::ASYNC_REQUEST`].
    pub fn has_async_request_hooks(&self) -> bool {
        self.async_request_hooks() > 0
    }

    pub fn response_hooks(&self) -> usize {
        self.response.len()
    }

    pub fn error_hooks(&self) -> usize {
        self.error.len()
    }

    pub fn is_empty(&self) -> bool {
        self.request.is_empty() && self.response.is_empty() && self.error.is_empty()
    }

    /// Runs the request hooks in declared order, for a caller that cannot
    /// wait.
    ///
    /// `H` is the application's family record, so when no plugin installed a
    /// request hook the whole body folds away to `Ok(Flow::Continue)`.
    ///
    /// # It does not compile when an async request hook is installed
    ///
    /// An application whose record says `H::ASYNC_REQUEST` has a chain this
    /// function cannot walk: one of the steps returns a future, and there is
    /// nothing here to drive it. Skipping that step would skip a session
    /// lookup or an authorisation check and answer the request anyway, so the
    /// const block below refuses at compile time instead, naming
    /// [`Pipeline::before_dispatch_async`] as the call to write. The error
    /// arrives at the line that called it — `App::run`, `App::begin` or this
    /// — and not at run time.
    ///
    /// ```compile_fail
    /// # use brocanth::plugin_api::{Plugin, PluginError};
    /// # use brocanth::plugin_app::AppBuilder;
    /// # use brocanth::plugin_context::NoContext;
    /// # use brocanth::plugin_body::Body;
    /// # use brocanth::plugin_hooks::{
    /// #     AsyncRequestHook, Flow, HookRegistrar, HookSource, OnAsyncRequest, Request,
    /// #     RequestState, Response,
    /// # };
    /// # use brocanth::plugin_order::{Order, Phase};
    /// # use brocanth::plugin_routes::BoxFuture;
    /// # struct Session;
    /// # impl Plugin for Session {
    /// #     type Config = ();
    /// #     type Provides = NoContext;
    /// #     const NAME: &'static str = "session";
    /// #     const INSTALLS_HOOKS: bool = true;
    /// #     fn new(_: ()) -> Self { Self }
    /// # }
    /// # impl AsyncRequestHook for Session {
    /// #     fn before_dispatch<'a>(
    /// #         &'a self,
    /// #         _request: &'a mut Request,
    /// #         _state: &'a mut RequestState,
    /// #     ) -> BoxFuture<'a, Result<Flow, PluginError>> {
    /// #         Box::pin(async { Ok(Flow::Continue) })
    /// #     }
    /// # }
    /// # impl HookSource for Session {
    /// #     type Families = OnAsyncRequest;
    /// #     fn install_hooks(&self, r: &mut HookRegistrar<'_>) -> Result<(), PluginError> {
    /// #         r.request_async("load", Phase::Identify, Order::new(), Session);
    /// #         Ok(())
    /// #     }
    /// # }
    /// let app = AppBuilder::new().plugin_hooking(Session).build().unwrap();
    /// let mut request = Request::new(Vec::new());
    /// let mut state = RequestState::new();
    ///
    /// // The chain holds a step this call cannot run, so it does not build.
    /// app.run(&mut request, &mut state, |_, _| Ok(Response::new(Body::empty())));
    /// ```
    ///
    /// The same application with the same hook, through the entry point that
    /// can run it. This one builds, which is what makes the refusal above a
    /// statement about the const block and not about a typo:
    ///
    /// ```
    /// # use brocanth::plugin_api::{Plugin, PluginError};
    /// # use brocanth::plugin_app::AppBuilder;
    /// # use brocanth::plugin_context::NoContext;
    /// # use brocanth::plugin_body::Body;
    /// # use brocanth::plugin_hooks::{
    /// #     AsyncRequestHook, Flow, HookRegistrar, HookSource, OnAsyncRequest, Request,
    /// #     RequestState, Response,
    /// # };
    /// # use brocanth::plugin_order::{Order, Phase};
    /// # use brocanth::plugin_routes::BoxFuture;
    /// # struct Session;
    /// # impl Plugin for Session {
    /// #     type Config = ();
    /// #     type Provides = NoContext;
    /// #     const NAME: &'static str = "session";
    /// #     const INSTALLS_HOOKS: bool = true;
    /// #     fn new(_: ()) -> Self { Self }
    /// # }
    /// # impl AsyncRequestHook for Session {
    /// #     fn before_dispatch<'a>(
    /// #         &'a self,
    /// #         _request: &'a mut Request,
    /// #         _state: &'a mut RequestState,
    /// #     ) -> BoxFuture<'a, Result<Flow, PluginError>> {
    /// #         Box::pin(async { Ok(Flow::Continue) })
    /// #     }
    /// # }
    /// # impl HookSource for Session {
    /// #     type Families = OnAsyncRequest;
    /// #     fn install_hooks(&self, r: &mut HookRegistrar<'_>) -> Result<(), PluginError> {
    /// #         r.request_async("load", Phase::Identify, Order::new(), Session);
    /// #         Ok(())
    /// #     }
    /// # }
    /// let app = AppBuilder::new().plugin_hooking(Session).build().unwrap();
    /// let mut request = Request::new(Vec::new());
    /// let mut state = RequestState::new();
    ///
    /// // A future for the caller's own executor to drive. Building it is
    /// // what this example checks; `tests/async_request_hooks.rs` awaits it.
    /// let _begin = app.begin_async(&mut request, &mut state);
    /// ```
    #[inline]
    pub fn before_dispatch<H: HookFamilies>(
        &self,
        request: &mut Request,
        state: &mut RequestState,
    ) -> Result<Flow, PluginError> {
        const {
            assert!(
                !H::ASYNC_REQUEST,
                "this application installed an async request hook, and the synchronous \
                 request-hook entry points cannot run one. Replace `App::run` with \
                 `App::begin_async`, the handler, and `App::finish`."
            );
        }
        if !H::REQUEST {
            return Ok(Flow::Continue);
        }
        for step in &self.request {
            // `H::ASYNC_REQUEST` is false here, so the chain holds no async
            // step and this arm is dead. It is written as a skip rather than
            // an `unreachable!` so the hot path carries no panic landing pad.
            let RequestStep::Sync(hook) = step else {
                continue;
            };
            match hook.before_dispatch(request, state)? {
                Flow::Continue => {}
                stop => return Ok(stop),
            }
        }
        Ok(Flow::Continue)
    }

    /// Runs the request hooks in declared order, waiting where a hook waits.
    ///
    /// This is the entry point for a caller that has a runtime. It walks the
    /// **whole** chain — the [`RequestHook`]s and the [`AsyncRequestHook`]s,
    /// in the one order [`sort`](crate::plugin_order::sort) produced — so
    /// `after("auth.session")` is obeyed whichever kind each hook is. A sync
    /// hook in this chain is called, not awaited; it costs the call and
    /// nothing else.
    ///
    /// [`Flow::Respond`] and `Err` mean here exactly what they mean in
    /// [`Pipeline::before_dispatch`]: no later hook of either kind runs, the
    /// handler does not run, and [`Pipeline::finish`] still runs the response
    /// hooks and `after_dispatch`.
    ///
    /// When neither request family is installed the body folds away to
    /// `Ok(Flow::Continue)` and the future is ready on its first poll:
    /// `tests/hooks_cost_nothing.rs` reads the generated code for it.
    #[inline]
    pub async fn before_dispatch_async<H: HookFamilies>(
        &self,
        request: &mut Request,
        state: &mut RequestState,
    ) -> Result<Flow, PluginError> {
        if !H::REQUEST && !H::ASYNC_REQUEST {
            return Ok(Flow::Continue);
        }
        for step in &self.request {
            let flow = match step {
                RequestStep::Sync(hook) => hook.before_dispatch(request, state)?,
                RequestStep::Async(hook) => hook.before_dispatch(request, state).await?,
            };
            match flow {
                Flow::Continue => {}
                stop => return Ok(stop),
            }
        }
        Ok(Flow::Continue)
    }

    /// Runs the request hooks in reverse declared order, read-only.
    ///
    /// Both kinds, and synchronously for both: `after_dispatch` has nothing
    /// to wait for. So a caller that used the async entry point still
    /// finishes the request with no runtime in hand.
    #[inline]
    pub fn after_dispatch<H: HookFamilies>(
        &self,
        request: &Request,
        response: &Response,
        state: &mut RequestState,
    ) {
        if !H::REQUEST && !H::ASYNC_REQUEST {
            return;
        }
        for step in self.request.iter().rev() {
            step.after_dispatch(request, response, state);
        }
    }

    /// Runs the response hooks in reverse declared order.
    ///
    /// Each hook sees [`ResponseHook::on_headers`] and then, for a buffered
    /// body only, [`ResponseHook::on_body`]. Per hook rather than in two
    /// passes, so that one hook still sees the head and the body together and
    /// the declared order means what it always meant.
    ///
    /// The early return is the whole of this function for an application that
    /// installed no response hook: `tests/hooks_cost_nothing.rs` reads the
    /// generated code and fails if anything below it survives. That is why
    /// the body is a second function — taking the response apart costs two
    /// moves, and they must not be in the empty path.
    #[inline]
    pub fn on_response<H: HookFamilies>(
        &self,
        request: &Request,
        response: &mut Response,
        state: &mut RequestState,
    ) -> Result<(), PluginError> {
        if !H::RESPONSE {
            return Ok(());
        }
        self.walk_response_hooks(request, response, state)
    }

    fn walk_response_hooks(
        &self,
        request: &Request,
        response: &mut Response,
        state: &mut RequestState,
    ) -> Result<(), PluginError> {
        // Taken apart once rather than once per hook: `on_headers` needs the
        // head and the body at the same time, and `http::Response` will not
        // lend both.
        let taken = std::mem::replace(response, Response::new(Body::empty()));
        let (mut head, mut body) = taken.into_parts();

        let outcome = (|| {
            for hook in self.response.iter().rev() {
                match &mut body {
                    Body::Buffered(bytes) => {
                        let shape = BodyShape::Buffered { len: bytes.len() };
                        hook.on_headers(request, &mut head, shape, state)?;
                        hook.on_body(request, &mut head, bytes, state)?;
                    }
                    Body::Streaming(stream) => {
                        let shape = BodyShape::Streaming(stream);
                        hook.on_headers(request, &mut head, shape, state)?;
                    }
                }
            }
            Ok(())
        })();

        // Put back whatever we have, failure included: `finish` replaces a
        // failed response with a bare 500, and a caller that calls this
        // directly should not be left holding an empty one.
        *response = Response::from_parts(head, body);
        outcome
    }

    /// Asks each error hook, in declared order, until one answers.
    ///
    /// Falls back to a bare 500 with no body, which is the only thing the core
    /// can say about an error it does not understand.
    #[inline]
    pub fn render_error<H: HookFamilies>(
        &self,
        error: &HandlerError,
        request: &Request,
        state: &mut RequestState,
    ) -> Response {
        if H::ERROR {
            for hook in &self.error {
                if let Some(response) = hook.on_error(error, request, state) {
                    return response;
                }
            }
        }
        bare_500()
    }

    /// One request, end to end.
    ///
    /// With `H = NoHooks` this is `dispatch(request, state)` and the error
    /// path, and nothing else survives compilation.
    pub fn run<H, F>(
        &self,
        request: &mut Request,
        state: &mut RequestState,
        dispatch: F,
    ) -> Response
    where
        H: HookFamilies,
        F: FnOnce(&mut Request, &mut RequestState) -> Result<Response, HandlerError>,
    {
        let outcome = match self.begin::<H>(request, state) {
            Begin::Dispatch => dispatch(request, state),
            Begin::Answered(outcome) => outcome,
        };
        self.finish::<H>(request, state, outcome)
    }

    /// The first half of [`Pipeline::run`]: the request hooks, and what they
    /// decided.
    ///
    /// This exists so that an **async** caller can put its own `.await`
    /// between the two halves without the core ever holding a future. The
    /// alternative was a `run_async` taking a higher-ranked closure that
    /// returns a boxed future, and that costs a second `Box::pin` per request
    /// on top of the handler's own, and an error message nobody can read. The
    /// caller writes:
    ///
    /// ```ignore
    /// // `ignore` rather than `no_run`: running this needs an executor, and
    /// // the core does not have one. That is the point of the split.
    /// let outcome = match app.begin(&mut request, &mut state) {
    ///     Begin::Dispatch => handler.call(&mut cx).await,
    ///     Begin::Answered(outcome) => outcome,
    /// };
    /// let response = app.finish(&mut request, &mut state, outcome);
    /// ```
    ///
    /// With `H = NoHooks` this is `Begin::Dispatch` and nothing else survives
    /// compilation, exactly as before. See `docs/async-handlers.md` §2.4.
    #[inline]
    pub fn begin<H: HookFamilies>(&self, request: &mut Request, state: &mut RequestState) -> Begin {
        match self.before_dispatch::<H>(request, state) {
            Ok(Flow::Continue) => Begin::Dispatch,
            Ok(Flow::Respond(response)) => Begin::Answered(Ok(*response)),
            Err(e) => Begin::Answered(Err(HandlerError::from(e))),
        }
    }

    /// [`Pipeline::begin`] for a caller that has a runtime.
    ///
    /// The one entry point that can run an [`AsyncRequestHook`], and the one
    /// an application that installed one must use. It runs the sync hooks
    /// too, in the single declared order, so a caller never needs both.
    ///
    /// [`Pipeline::finish`] is unchanged and still synchronous: nothing after
    /// dispatch waits.
    #[inline]
    pub async fn begin_async<H: HookFamilies>(
        &self,
        request: &mut Request,
        state: &mut RequestState,
    ) -> Begin {
        match self.before_dispatch_async::<H>(request, state).await {
            Ok(Flow::Continue) => Begin::Dispatch,
            Ok(Flow::Respond(response)) => Begin::Answered(Ok(*response)),
            Err(e) => Begin::Answered(Err(HandlerError::from(e))),
        }
    }

    /// The second half of [`Pipeline::run`]: error hooks, response hooks and
    /// `after_dispatch`, over whatever the handler produced.
    #[inline]
    pub fn finish<H: HookFamilies>(
        &self,
        request: &mut Request,
        state: &mut RequestState,
        outcome: Result<Response, HandlerError>,
    ) -> Response {
        let mut response = match outcome {
            Ok(response) => response,
            Err(error) => self.render_error::<H>(&error, request, state),
        };

        if self
            .on_response::<H>(request, &mut response, state)
            .is_err()
        {
            response = bare_500();
        }

        self.after_dispatch::<H>(request, &response, state);
        response
    }
}

/// What the request hooks left for the caller to do.
///
/// Not a `Result<Flow, _>`, because by this point a hook's error and a hook's
/// short-circuit are the same thing to the caller: an outcome to hand to
/// [`Pipeline::finish`].
pub enum Begin {
    /// No hook answered. Run the handler.
    Dispatch,
    /// A hook answered, or failed. Hand this to [`Pipeline::finish`].
    Answered(Result<Response, HandlerError>),
}

impl std::fmt::Debug for Begin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Dispatch => f.write_str("Dispatch"),
            Self::Answered(Ok(r)) => write!(f, "Answered({})", r.status()),
            Self::Answered(Err(e)) => write!(f, "Answered(Err({e}))"),
        }
    }
}

impl std::fmt::Debug for Pipeline {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pipeline")
            .field("request", &self.request_hooks())
            .field("async_request", &self.async_request_hooks())
            .field("response", &self.response.len())
            .field("error", &self.error.len())
            .field("skipped", &self.skipped)
            .finish()
    }
}

// ---------------------------------------------------------------------------
// The evidence
// ---------------------------------------------------------------------------

/// Named entry points that exist only so a test can read the code the compiler
/// generated for them.
///
/// `tests/hooks_cost_nothing.rs` asks `rustc` for the LLVM IR of this crate
/// and asserts that the `empty_*` functions below contain no call, no
/// allocation and no loop, while the `populated_*` ones do. That is the proof
/// of the claim in this module's header, and it is checked rather than
/// asserted in prose.
///
/// Not part of the public contract. `#[inline(never)]` so the symbol survives
/// to be read; nothing else in the crate calls them.
#[doc(hidden)]
pub mod probe {
    use std::future::Future;
    use std::task::{Context, Poll, Waker};

    use super::{
        Flow, HookFamilies, NoHooks, OnAsyncRequest, OnModel, OnRequest, OnResponse, Pipeline,
        Request, RequestState, Response,
    };
    use crate::plugin_api::PluginError;
    use crate::plugin_model::{ModelDispatch, ModelEvent};

    /// An event kind nobody hooks, for the model probe.
    pub struct Unhooked;
    impl ModelEvent for Unhooked {
        type Payload<'a> = ();
    }

    #[inline(never)]
    pub fn empty_before_dispatch(
        pipeline: &Pipeline,
        request: &mut Request,
        state: &mut RequestState,
    ) -> bool {
        before::<NoHooks>(pipeline, request, state)
    }

    #[inline(never)]
    pub fn populated_before_dispatch(
        pipeline: &Pipeline,
        request: &mut Request,
        state: &mut RequestState,
    ) -> bool {
        before::<OnRequest>(pipeline, request, state)
    }

    #[inline(never)]
    pub fn empty_async_before_dispatch(
        pipeline: &Pipeline,
        request: &mut Request,
        state: &mut RequestState,
    ) -> bool {
        before_async::<NoHooks>(pipeline, request, state)
    }

    #[inline(never)]
    pub fn populated_async_before_dispatch(
        pipeline: &Pipeline,
        request: &mut Request,
        state: &mut RequestState,
    ) -> bool {
        before_async::<OnAsyncRequest>(pipeline, request, state)
    }

    #[inline(never)]
    pub fn empty_on_response(
        pipeline: &Pipeline,
        request: &Request,
        response: &mut Response,
        state: &mut RequestState,
    ) -> bool {
        pipeline
            .on_response::<NoHooks>(request, response, state)
            .is_ok()
    }

    #[inline(never)]
    pub fn populated_on_response(
        pipeline: &Pipeline,
        request: &Request,
        response: &mut Response,
        state: &mut RequestState,
    ) -> bool {
        pipeline
            .on_response::<OnResponse>(request, response, state)
            .is_ok()
    }

    #[inline(never)]
    pub fn empty_after_dispatch(
        pipeline: &Pipeline,
        request: &Request,
        response: &Response,
        state: &mut RequestState,
    ) {
        pipeline.after_dispatch::<NoHooks>(request, response, state);
    }

    #[inline(never)]
    pub fn empty_model_emit(dispatch: &ModelDispatch<NoHooks>) -> bool {
        dispatch.emit::<Unhooked>(&mut ()).is_ok()
    }

    #[inline(never)]
    pub fn populated_model_emit(dispatch: &ModelDispatch<OnModel>) -> bool {
        dispatch.emit::<Unhooked>(&mut ()).is_ok()
    }

    fn before<H: HookFamilies>(
        pipeline: &Pipeline,
        request: &mut Request,
        state: &mut RequestState,
    ) -> bool {
        matches!(
            pipeline.before_dispatch::<H>(request, state),
            Ok(Flow::Continue)
        )
    }

    /// The async chain, polled once with a no-op waker.
    ///
    /// Polling once is enough for the measurement: with no family installed
    /// the future is ready on its first poll, which is the thing being
    /// proved. With one installed the first poll reaches the loop, which is
    /// the thing being proved there.
    fn before_async<H: HookFamilies>(
        pipeline: &Pipeline,
        request: &mut Request,
        state: &mut RequestState,
    ) -> bool {
        poll_once(pipeline.before_dispatch_async::<H>(request, state))
    }

    fn poll_once(future: impl Future<Output = Result<Flow, PluginError>>) -> bool {
        let mut cx = Context::from_waker(Waker::noop());
        matches!(
            std::pin::pin!(future).poll(&mut cx),
            Poll::Ready(Ok(Flow::Continue))
        )
    }
}

/// What the core says about an error nobody claimed.
fn bare_500() -> Response {
    let mut response = Response::new(Body::empty());
    *response.status_mut() = http::StatusCode::INTERNAL_SERVER_ERROR;
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_rewrite_records_the_client_uri_and_a_later_one_keeps_it() {
        let mut request: Request = http::Request::builder()
            .uri("/fr/docs/intro?page=2")
            .body(Vec::new())
            .unwrap();
        let mut state = RequestState::new();
        assert_eq!(ClientUri::of(&request, &state), "/fr/docs/intro?page=2");
        ClientUri::record(&mut state, request.uri());
        *request.uri_mut() = "/docs/intro?page=2".parse().unwrap();
        // A second rewrite (a base path) records nothing new.
        ClientUri::record(&mut state, request.uri());
        *request.uri_mut() = "/intro?page=2".parse().unwrap();
        assert_eq!(ClientUri::of(&request, &state), "/fr/docs/intro?page=2");
        assert_eq!(request.uri(), "/intro?page=2");
    }

    #[test]
    fn variance_keys_on_sorted_inputs_and_an_unkeyed_input_has_no_key() {
        use http::header::{ACCEPT_LANGUAGE, COOKIE, ORIGIN};
        let mut state = RequestState::new();
        assert!(Variance::of(&state).is_none());
        Variance::input(&mut state, "locale", "en", [ACCEPT_LANGUAGE]);
        Variance::input(&mut state, "dp", "1", []);
        // A second declaration of one name replaces the first.
        Variance::input(&mut state, "locale", "fr", [ACCEPT_LANGUAGE, COOKIE]);
        Variance::reapplied(&mut state, [ORIGIN]);
        Variance::reapplied(&mut state, [ORIGIN]);
        let variance = Variance::of(&state).unwrap();
        assert_eq!(variance.key(), Some(vec![("dp", "1"), ("locale", "fr")]));
        let read: Vec<_> = variance.input_headers().collect();
        assert_eq!(read, [ACCEPT_LANGUAGE, COOKIE]);
        assert!(variance.is_reapplied(&ORIGIN));
        assert!(!variance.is_reapplied(&COOKIE));

        Variance::unkeyed(&mut state, "dp", []);
        assert_eq!(Variance::of(&state).unwrap().key(), None);
    }

    #[test]
    fn the_family_record_unions() {
        // In `const` blocks, because the whole point of the record is that
        // these are facts the compiler has before the program runs.
        const {
            assert!(!NoHooks::ANY);
            assert!(<Both<OnRequest, OnResponse>>::REQUEST);
            assert!(<Both<OnRequest, OnResponse>>::RESPONSE);
            assert!(!<Both<OnRequest, OnResponse>>::ERROR);
            assert!(<Both<OnRequest, Both<OnError, OnModel>>>::MODEL);
            assert!(!<Both<NoHooks, NoHooks>>::ANY);
        }
    }

    #[test]
    fn every_family_marker_is_zero_sized() {
        assert_eq!(std::mem::size_of::<NoHooks>(), 0);
        assert_eq!(std::mem::size_of::<OnRequest>(), 0);
        assert_eq!(std::mem::size_of::<Both<OnRequest, OnError>>(), 0);
    }

    #[test]
    fn an_empty_request_state_has_not_allocated() {
        let state = RequestState::new();
        assert!(state.is_empty());
    }

    #[test]
    fn request_state_is_keyed_by_type() {
        struct Started(u64);
        let mut state = RequestState::new();
        assert!(state.get::<Started>().is_none());
        state.insert(Started(7));
        assert_eq!(state.get::<Started>().unwrap().0, 7);
        assert_eq!(state.take::<Started>().unwrap().0, 7);
        assert!(state.get::<Started>().is_none());
    }

    #[test]
    fn a_handler_error_can_be_recognised_by_the_hook_that_owns_it() {
        #[derive(Debug, thiserror::Error)]
        #[error("not allowed")]
        struct Denied;

        let error = HandlerError::new(Denied);
        assert!(error.is::<Denied>());
        assert!(error.downcast_ref::<Denied>().is_some());
        assert!(error.downcast_ref::<PluginError>().is_none());
        assert_eq!(error.to_string(), "not allowed");
    }

    #[test]
    fn an_empty_pipeline_runs_only_the_handler() {
        let pipeline = Pipeline::default();
        let mut request = Request::new(Vec::new());
        let mut state = RequestState::new();
        let response = pipeline.run::<NoHooks, _>(&mut request, &mut state, |_, _| {
            Ok(Response::new(Body::from("ok")))
        });
        assert_eq!(response.body().buffered(), Some(&b"ok"[..]));
        assert!(state.is_empty());
    }

    #[test]
    fn an_empty_pipeline_still_answers_500_for_an_unclaimed_error() {
        let pipeline = Pipeline::default();
        let mut request = Request::new(Vec::new());
        let mut state = RequestState::new();
        let response = pipeline.run::<NoHooks, _>(&mut request, &mut state, |_, _| {
            Err(HandlerError::message("boom"))
        });
        assert_eq!(response.status(), http::StatusCode::INTERNAL_SERVER_ERROR);
    }
}
