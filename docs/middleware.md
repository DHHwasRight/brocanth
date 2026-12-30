# Middleware

What the Gorilla toolkit provides, what brocanth has, and where each one
lands on this framework's seams.

Gorilla's inventory was read from `pkg.go.dev/github.com/gorilla/handlers`
on 2026-10-22, and from the toolkit's other repositories by name. The
brocanth column comes from reading this checkout, not from a crate list.

## 1. The seam

brocanth has two middleware seams: a pattern-scoped layer chain, and hooks.

**Layers** run inside dispatch, for a route that matched. The sync `Layer`
(`brocanth/src/routing_middleware.rs`) has no user: an `await` inside one
does not compile, because the output type is a trait parameter, fixed when
the stack is built, and it cannot name the borrow of the chain that an async
layer must hold. `docs/async-handlers.md` §4 has both compiler errors in
full. `AsyncMiddlewareStack` (`routing_middleware_async.rs`) is the shape
that works. A plugin offers a layer by name, and the generated `src/app.rs`
mounts it at a pattern the application chooses (PLAN.md §8). `sessions` is
one such layer.

**Hooks** (`brocanth/src/plugin_hooks.rs`) is the one that works.
`RequestHook::before_dispatch` may rewrite the request or short-circuit with
`Flow::Respond`; `AsyncRequestHook` is the same seam with an `.await`;
`ResponseHook::on_headers` runs for every response including a stream, and
`on_body` runs for a buffered one; `ErrorHook` turns an error into a
response. Hooks are ordered by declaration, not registration.

Everything below is a hook. Nothing below needs a layer, which is worth
saying plainly: the thing that looks like the middleware seam is not the
middleware seam. A layer never sees a 404, a 405 or a request a hook
answered; a hook sees all of them.

When this page was first written, no shipped crate implemented
`HookSource`: every implementation was a test fixture. `brocanth-middleware`
was the first real one. Today the edge hooks below, `logging`, the route
cache, `i18n`, `errors`, `audit`, `gtag`, `analytics`, `webhooks-in` and
`storage` all install hooks, in generated projects.

## 2. `gorilla/handlers`, mapped

| Gorilla | What it does | brocanth seam | State |
|---|---|---|---|
| `ProxyHeaders` | reads `X-Forwarded-For` / `-Proto` / `-Host` and RFC 7239 `Forwarded`, rewrites the request | `RequestHook` | **built** |
| `HTTPMethodOverrideHandler` | `X-HTTP-Method-Override`, or a `_method` form field on a POST | `RequestHook` | **built** |
| `CanonicalHost` | redirects to one host, keeping the path | `RequestHook` + `Flow::Respond` | **built** |
| `ContentTypeHandler` | 415 unless the request's media type is on a list | `RequestHook` + `Flow::Respond` | **built** |
| `CORS` | preflight answer, and the headers on the real response | `RequestHook` + `ResponseHook` | **built** |
| `CompressHandler` | gzip when `Accept-Encoding` says so | `ResponseHook::on_body`; a stream is left alone | **built**: `Compression`, gzip and brotli (§8) |
| `LoggingHandler` | Apache Common Log Format | `RequestHook::after_dispatch` | **built**: `logging`, `format = "common"` |
| `CombinedLoggingHandler` | Apache Combined Log Format | same | **built**: `logging`, `format = "combined"` |
| `CustomLoggingHandler` | the same with your own formatter | same | **built**: the plugin file is the project's own; change `Line::after_dispatch` |
| `RecoveryHandler` | catches a panic, answers 500 | the generated `handle`: `catch_unwind` around the hooks and dispatch | **built** (ADR 8) |

`CompressHandler` is the one with a real cost attached: `flate2` and
`brotli`. Both arrive behind the off-by-default `compression` feature.
`plugin_hooks.rs` names compression as the case `Streaming::wrap` exists
for, and the hook does not use it: a stream is never compressed. §8 says
why.

`RecoveryHandler` is not a hook at all. A generated `handle` runs the
request hooks, the chain and the page inside
`brocanth_server::bridge::catch_unwind`. A panic is logged and becomes a
500, and the response hooks and `after_dispatch` still see it, so a
response hook can rewrite what the 500 says and `logging` writes its line.
`Bridge`, for a hand-written `main`, has the same net. PLAN.md ADR 8
records it; the CLI's golden builds test it with a page that panics. With
the `errors` module, the 500 is its page: the nearest `error.rsx`, from a
context with no request state, and the reporters hear `Origin::Panic` with
the panic message and the path (2026-11-24). See
`docs/modules/errors.md` for the decision and its reason.

The three logging handlers were one question, not three: whether the
`logging` module's line becomes a format choice. It did. `format` is
`line`, `common` or `combined`, and the plugin file is the project's, so a
custom format is an edit. See `docs/modules/logging.md`.

## 3. The rest of the toolkit

| Repository | What it is | brocanth | State |
|---|---|---|---|
| `gorilla/mux` → `CORSMethodMiddleware` | fills `Access-Control-Allow-Methods` from the routes actually registered for a path | `CorsConfig::route_verbs`, a function over the route table (`Router::allow_for`) | **built**, 2026-11-24 (§4) |
| `gorilla/csrf` | a token in a session, a hidden field, a check on unsafe verbs | `Csrf`, in this crate | **written**: a double-submit cookie, live in a generated project with `middleware-csrf` (§5) |
| `gorilla/securecookie` | signed, optionally encrypted cookie values | `brocanth-auth` signs session cookies | present in one place, not offered as a primitive |
| `gorilla/sessions` | a session store behind a cookie | the `sessions` module | present |
| `gorilla/schema` | fills a struct from form values | `brocanth-schema` validates, it does not decode a form | **done**: `brocanth-input`, and a form, a JSON body and a query string all read the same struct. See `docs/input.md` |
| `gorilla/websocket` | the WebSocket protocol | `brocanth_server::websocket` (feature `websocket`), over `brocanth_server::upgrade` | **written**: the handshake, an Origin check and tungstenite's codec; `realtime-websocket` uses it (`docs/realtime.md`) |

## 4. What this leaves

Two findings worth carrying into the plan.

**Form decoding is the real gap, not CSRF.** `gorilla/schema` looks like the
least interesting entry in the table and it is the one blocking the most.
Done since, and the gap was deeper than this paragraph said: a POST handler
did not read `Vec<u8>` and parse it by hand, it had no body to read.
`dispatch` took the verb and the path off the request and dropped the rest.
`docs/input.md` is what closed it.

**`CORSMethodMiddleware` is a case where brocanth can beat the original.**
Gorilla has to ask the router at request time which methods a path has.
Here the route table is complete when the binary is built, so the allowed
methods for a path are known before the first request — and so is the
answer to a preflight for a path that exists with the wrong verb.

Built, 2026-11-24. `Cors` runs before dispatch and cannot name the
project's table, so `CorsConfig::route_verbs` takes a function from a path
to its verbs. The generated registration (commented, like the other four)
passes one over `pages::router()`:
`.route_verbs(move |path| pages.allow_for(path))`. Without the function, a
preflight answers `CorsConfig::methods` for every path, as before.

- **Decision: the allowed verbs are `CorsConfig::methods` intersected with
  the route's verbs.** Reason: the configuration stays the ceiling, so a
  new `DELETE` page is not open to other origins by accident.
- **Decision: a preflight for a verb the route lacks, or for a path with
  no route, gets no `Access-Control-Allow-*` header.** Reason: the browser
  then refuses the real request, as it does for a verb outside the list,
  and says why in its console. The response hook skips every preflight, so
  it cannot put `Access-Control-Allow-Origin` back on one that was refused.

Tests: the unit tests in `crates/brocanth-middleware/src/cors.rs`, and
`crates/brocanth-middleware/tests/cors.rs`, a `TestClient` over a GET-only
page and a GET + DELETE page.

## 5. CSRF

`brocanth_middleware::Csrf` is a `RequestHook` that refuses any verb that
is not GET, HEAD, OPTIONS or TRACE without a token, and a `ResponseHook`
that mints the token and sets the cookie. The comparison is constant time
and folds the two lengths in, so a short token costs what a long one
costs.

**Why double-submit and not a synchroniser token.** The scaffolded
`Session` carries one field, `cookie`, and it is the cookie *name*. There
is no per-session secret to bind a signed token to, so a plugin that
claimed to be a synchroniser token would be claiming a secret it does not
have. This one owns both halves: it mints the value, sets its own cookie,
and compares the field against that cookie. What it does not stop is
written in the module header -- chiefly somebody who can write a cookie on
this site's domain.

**In a generated project.** The hooks run. Two pieces of the generator
were missing, and both are in place now:

1. `plugins::Hooks` is built from the registrations: each hooking plugin
   adds its type to the record (`Slot::PluginsHooks`), as `Installed` is
   built from the provider list.
2. A generated `src/app.rs` runs each request through
   `App::begin_async` and `App::finish`, so the request hooks, the
   handler and the response hooks all run. `begin_async` also runs an
   `AsyncRequestHook`.

`middleware-csrf` registers `Csrf` from its `[csrf]` section, with
`plugin_hooking_from_config` when the project has `config`. The five
hooks of `middleware` are commented out: each one encodes a fact about the
deployment, so you turn it on yourself.

The two gaps above were found by generating a project, serving it and
posting to it, not by reading. The dp-swap gap G2 is closed: `dp::SCRIPT`
sends the token in the `x-csrf-token` header this hook reads, from
`CsrfToken::meta_tag`. See `src/dp.rs`.

**A page that holds the token is for one visitor.** The mask stops a
compression side channel. It does not stop somebody who holds the page:
the pad is in the page. So a page with the field, served to a second
visitor from a cache, gives that visitor the first one's token, and a
forged post then passes with the first visitor's cookie. Each
`CsrfToken` method that hands the token out (`hidden_field`, `masked`,
`meta_tag`, `stamp_forms` when it stamped a form, `value`) marks the
response, and the response hook then says `Cache-Control: private`. The
route cache refuses that response, because it judges `Cache-Control`
after every hook (`docs/cache.md` §2, decision C1), and so does a shared
cache in front of the application. A page that never read the token
stays cacheable. The field `CsrfToken::value` is private for that
reason: reading it goes through `value()`, which marks the response. A
hook in `Identify` that writes the token on the way out runs after the
mark is read, so it says `private` itself.

## 6. Security headers

`brocanth_middleware::SecurityHeaders` is a `ResponseHook`. It sets six
headers on every response, a stream included. A header the handler set
is kept.

| Header | Default |
|---|---|
| `Strict-Transport-Security` | `max-age=31536000`, on a request known to be HTTPS |
| `X-Content-Type-Options` | `nosniff` |
| `Referrer-Policy` | `strict-origin-when-cross-origin` |
| `X-Frame-Options` | `DENY`, with `frame-ancestors 'none'` to match |
| `Content-Security-Policy` | `'self'` for everything, `object-src 'none'`, dp-swap's scripts by hash |
| `Permissions-Policy` | camera, microphone, geolocation, payment and USB off |

```rust
let builder = builder.plugin_hooking(SecurityHeaders::new(
    SecurityHeadersConfig::default()
        .behind_tls()
        .hsts(Hsts::max_age(ONE_YEAR).include_subdomains())
        .csp(Csp::default().directive("img-src", ["'self'", "https://img.example.com"])),
));
```

**HSTS goes out only on HTTPS.** A browser ignores HSTS over plain HTTP,
and HSTS from a development server pins `localhost` for a year. The hook
sends it when the request URI is `https`, when `ProxyHeaders` read
`proto=https` from a trusted proxy, or when `behind_tls` is set.
brocanth-server does not terminate TLS, so a production deployment
needs one of the last two. `preload` is refused at startup unless
`includeSubDomains` is on and `max-age` is at least a year, which are
the preload list's own rules.

**The CSP uses hashes, not a nonce.** dp-swap's scripts reach a page as
constants a template inlines: `<script>{! brocanth_middleware::dp::SCRIPT }</script>`.
A nonce must be on the header and on each tag, so every template that
inlines a script needs the request's nonce. The admin layout and the
jobs tab inline from a constant and have no request in reach. A nonce
also makes every page unique, which a shared cache must not store. A
hash of a constant is a constant: no template changes, and a cached page
stays valid. So `script-src` is `'self'` and the SHA-256 of `dp::SCRIPT`
and `dp::PREFETCH`. A script the application inlines itself goes in with
`Csp::inline_script(text)`, which hashes the exact text. The admin's own
`SCRIPT` is one such script. The cost: an inline script whose text
depends on the request has no fixed hash. Put that value in a `data-`
attribute or a `<meta>` tag, as `CsrfToken::meta_tag` does.

`style-src` keeps `'unsafe-inline'` by default. The backoffice screens
carry `<style>` blocks and `style=` attributes, and a policy that breaks
them gets turned off rather than tuned. `Csp::strict_styles()` drops it.

**Configuration.** With the `config` feature, every config type
deserialises, and the plugin's instance name is its section:

```toml
[security_headers]
behind_tls = true
frames = "same_origin"           # "deny", "same_origin" or { allow = [...] }

[security_headers.hsts]
include_subdomains = true

[security_headers.csp.directives]
img-src = ["'self'", "https://img.example.com"]   # one directive, the rest stay
```

```rust
use brocanth_config::AppBuilderConfigExt;

let builder = builder
    .with_config(config)
    .plugin_hooking_from_config::<SecurityHeaders>("security_headers")?;
```

`plugin_hooking_from_config` is `plugin_from_config` for a plugin that
installs hooks: the instance takes the section's name, so the section is
claimed, and the hook record is widened. `plugin_with_defaults` cannot
register a hooking plugin: that path calls `plugin`, and `build()`
refuses a hooking plugin added that way.

For a value only code can give, `plugin_hooking_from_config_with` takes a
closure over the configuration. The file still decides every key the
closure leaves alone:

```rust
let builder = builder.plugin_hooking_from_config_with::<SecurityHeaders>(
    "security_headers",
    |headers| headers.inline_script(brocanth_admin::INLINE_SCRIPT),
)?;
```

**In a generated project.** The `middleware-security-headers` module
declares `behind_tls`, `nosniff`, `referrer_policy`,
`permissions_policy`, `hsts.*` and `csp.enabled`, `csp.report_only`,
`csp.report_uri`. Each is a key in `[security_headers]` with `config`,
and a flag (`--security_headers.behind_tls=true`) and an environment
variable either way. `frames` and `csp.directives` are file-only: they
do not parse from one string. See `docs/module-flags.md`.

**`brocanth check --deploy`.** `deploy/hsts` now looks for this hook.
It warns when no hook and no `Strict-Transport-Security` literal is in
`src/`, when the hook is registered with HSTS off, and when nothing tells
the hook a request came over TLS: no `behind_tls` and no `ProxyHeaders`.

## 7. Rate limiting

A fixed window per key, per rule. A rule is a group of routes (path
prefixes by segment, and optional verbs), a limit, a window in seconds,
and a list of keys. A request counts against every rule that matches.
Over the limit, it gets a 429 and the handler does not run:

```text
HTTP/1.1 429 Too Many Requests
retry-after: 42
ratelimit-limit: 5
ratelimit-remaining: 0
ratelimit-reset: 42
ratelimit-policy: 5;w=60
```

A response that went through carries the same `RateLimit-*` headers for
the rule nearest its limit.

```rust
let builder = builder.plugin_hooking(RateLimit::new(
    RateLimitConfig::rules([
        Rule::new("login", 5, 60).paths(["/login"]).methods(["POST"]),
        Rule::new("api", 600, 60).paths(["/api"]).key([Key::User, Key::Ip]),
    ])
    .ip_header("fly-client-ip"),
));
```

**Fixed window, not token bucket.** A fixed window is one row and one
statement. A token bucket needs the last refill time, so a read before
the write or a longer statement, for a smoother curve. The fixed
window's cost is the edge: a caller can spend a limit at the end of one
window and another at the start of the next. For a password guesser or
a scraper that is acceptable.

**The key.** The first key in a rule's list that the request has:

- `ip`: the `ip_header` if set, then `ClientInfo` from `ProxyHeaders`,
  then the socket's `PeerAddress`. Name an `ip_header` only when the
  edge sets it and strips the client's copy.
- `session`: the SHA-256 of the cookie named by `session_cookie`. The
  session id never reaches the store.
- `user`: a `rate_limit::Subject` the application's auth hook puts on
  the request state. Order the limiter after that hook with `after`.

A request with none of a rule's keys is not counted by that rule. One
shared "unknown" bucket would let one caller lock out every other
caller without a key.

**Two plugins.** `RateLimit` counts in a `MemoryStore` with a
synchronous hook. It works with `App::run`, `Bridge` and
`TestClient::send`, and each process counts alone. `SharedRateLimit`
takes any `rate_limit::Store`. A store that waits on the network needs
an `AsyncRequestHook`, and an application with one must serve through
`App::begin_async`. The core makes `App::run` a compile error for it.
A generated `src/app.rs` and `brocanth_server::Bridge` both call
`begin_async`, so both serve `SharedRateLimit`; in a test, use
`TestClient::send_async`. The
`middleware-rate-limit` module registers `RateLimit`; for
`SharedRateLimit` and `PgStore`, replace that registration by hand.

**The Postgres store.** `rate_limit::PgStore`, behind the `postgres`
feature. One `UNLOGGED` table, because a counter is not worth a WAL
entry and a crash that empties it starts every caller on a fresh
window. One statement per count:

```sql
INSERT INTO brocanth_rate_limits AS r (key, window_end, hits)
VALUES ($1, (floor(extract(epoch FROM now()))::bigint / $2 + 1) * $2, 1)
ON CONFLICT (key) DO UPDATE SET
    hits = CASE WHEN r.window_end = EXCLUDED.window_end THEN r.hits + 1 ELSE 1 END,
    window_end = EXCLUDED.window_end
RETURNING hits, window_end - floor(extract(epoch FROM now()))::bigint
```

The window comes from the database's clock, so processes with skewed
clocks agree. The row lock of `ON CONFLICT DO UPDATE` serialises two
counts of one key, and the test sends fifty at once to prove none is
lost. `PgStore::create_table` creates the table, `create_sql` gives the
statement for a migration, and `sweep` deletes ended windows. Run the
sweep from a job.

**When the store fails.** `fail_open` is true by default: the request
goes through and a `StoreFailed` is on the request state. A limiter
that is down should not take the site down. `fail_closed()` answers 503
instead.

**Configuration.** As for the headers, under the `config` feature:

```toml
[rate_limit]
ip_header = "fly-client-ip"

[[rate_limit.rules]]
name = "login"
paths = ["/login"]
methods = ["POST"]
limit = 5
window_secs = 60
key = ["ip"]                    # the default
```

In a generated project, `ip_header`, `session_cookie` and `fail_open` are
also flags (`--rate_limit.ip_header=fly-client-ip`) and environment
variables. The rules are file-only, as `[[rate_limit.rules]]`: a rule is
a record, and a flag has no spelling for a list of records. Without
`config` the example rule is code beside the registration.

CSRF reads `[csrf]` the same way: `cookie`, `field`, `header` and
`secure` are flags too, and `exempt` is file-only.

**What is open.**

- The limits are per process with `RateLimit`. A deployment with more
  than one process and a real limit wants `SharedRateLimit`.

## 8. Conditional GET and compression

Two response hooks for the bytes on the wire. `ConditionalGet` is in the
default `runtime`: it needs only `sha2` and `base64`, which the crate
already takes. `Compression` is behind the `compression` feature.

```rust
let builder = builder
    .plugin_hooking(ConditionalGet::new(ConditionalGetConfig::default()))
    .plugin_hooking(Compression::new(CompressionConfig::default()));
```

**Conditional GET.** For a `GET` or `HEAD` that answers `200` with a
buffered body, the hook sets a weak `ETag` over the body when the page set
none: `W/"…"`, 128 bits of its SHA-256 in URL-safe base64. A matching
`If-None-Match` (weak comparison) is a `304`. Without `If-None-Match`, an
`If-Modified-Since` at or after the page's `Last-Modified` is a `304`.
A `304` keeps the headers and drops the body, `Content-Type`,
`Content-Length`, `Content-Encoding` and `Content-Language`. The page still
renders; the hook saves the transfer. `Cache-Control: no-store` gets no
tag. Only the IMF-fixdate is read; an obsolete date is no date, so the
page goes out in full.

**Why the tag is weak.** A strong tag names exact bytes, and compression
changes them. Rails and nginx make the same choice. The weak tag is over the
identity body, so one tag is good for the brotli, the gzip and the plain
copy, and a `304` is decided before anything is compressed.

**Compression.** The hook reads `Accept-Encoding` with its q-values and
`*`, and picks `br` or `gzip` (brotli on a tie). It compresses a buffered
body of `min_bytes` or more (1024) whose media type is on `types`
(`text/*`, JSON, JavaScript, XML, RSS, Atom, the web manifest, SVG). It
leaves alone a body with a `Content-Encoding`, a status with no body or a
byte range (`1xx`, `204`, `205`, `206`, `304`), `Cache-Control:
no-transform`, `text/event-stream`, and a result that is not smaller. Every
response it could compress gets `Vary: Accept-Encoding`, also for a client
that asked for none. A strong `ETag` on a compressed body becomes weak.

Defaults: gzip level 6, brotli quality 4. Quality 11 takes about fifty times
longer than 4 for a few percent, which suits a file compressed once at build
time and not a page compressed per request.

**Why a stream is never compressed.** An SSE event must reach the browser
when the handler writes it. A compressor holds bytes until its window fills;
a flush per event keeps the latency and loses most of the ratio. A
streamed download is usually a file that is already compressed, and a
`101` has no body. So the hook neither wraps a stream nor announces an
encoding for one.

**Order, from the phases.** Response hooks run `Cache`, `Guard`,
`Identify`, then `Encode` (ADR 10), and the right order on the way out is:

```text
handler -> route_cache.store (Cache) -> flash / gtag / beacon (Identify)
        -> conditional_get.check (Encode) -> compression.encode (Encode, first) -> client
```

The route cache stores the identity body, and a hit is tagged and
compressed again for the client that asks. Both encoding hooks are in
`Phase::Encode`. `Compression` is `Order::first()` there, and response
hooks leave a phase in reverse, so it touches the body last. No hook names
another, so the order holds in any registration order and under any
instance name. An application hook in `Encode` that rewrites the body goes
in `CompressionConfig::runs_after`; one in another phase needs nothing.

**In a generated project.** `middleware-conditional-get` and
`middleware-compression` are children of `middleware`, off until ticked.
Off, because a CDN in front often does both, and compression twice costs
CPU and gains nothing. Each reads its section, `[conditional_get]` and
`[compression]`, with `config`.

**What is open.**

- A stream gets no tag and no `304`. A handler that streams a file and
  knows its version compares `If-None-Match` itself.
- `If-Match` and `If-Unmodified-Since` are not read. They guard a write,
  and the write handler checks them against the row it changes.
- The static files `rsx` serves go through a server wrap, outside the
  hooks, so neither hook sees them. They carry `brocanth-assets`'s strong
  content-hash `ETag` and go out uncompressed. Precompressed copies at
  build time are the next step there, not a hook.

## 9. Morph swaps

`dp-swap="morph"` merges a response into the target instead of replacing
its children. The script is `assets/dpmorph.js`, `dp::MORPH` in Rust. A
generated `rsx-htmx` project serves it after dp-swap in
`public/dpswap.min.js`. A page that inlines dp-swap adds
`<script>{! brocanth_middleware::dp::MORPH }</script>` after `dp::SCRIPT`;
the default CSP allows it by hash.

```html
<form dp-get="/search" dp-trigger="input delay:200ms" dp-target="#results" dp-swap="morph">
<form method="post" action="/profile" dp-post dp-target="this" dp-swap="morph">
```

What it keeps: the focused element with its caret and selection, a value
the user typed or a box the user ticked, a `<details>` or `<dialog>` the
user opened, the scroll position of each element under the target, and
the identity of each node that matches. The rules are in the header of
`dpmorph.js`. In short: an element with an `id` matches the live element
with the same id and tag; any other node matches the next live sibling of
the same tag and `name`; attributes follow the response.

The handler does not change. A morph and a replace take the same HTML,
and `Directive::reswap(Style::Morph)` asks for a morph from the server
side.

**Decision M1: the morph is a brocanth script beside dp-swap, not a
change to dp-swap.** dp-swap is a separate project, vendored here as a
build. The morph rides on its public lifecycle: on `dp:beforeSwap` it
sets the request's style to `none`, and on `dp:afterSwap` (capture phase,
before dp-swap binds the new nodes) it morphs and sets the style back, so
dp-swap's settle, scroll and binding run as for a replace. dp-mutate calls
it directly. Reason: one file in this repository, tested here, and no
fork of dp-swap to keep in step. A `morph` style inside dp-swap itself is
the clean end state; when dp-swap gets one, this hook goes and the
attribute stays.

**Decision M2: replace stays the default.** A morph costs a walk of both
trees, and it keeps state the server may mean to drop: a page change that
morphs would keep the scroll position of a list on a new page. Replace is
right for navigation and for content nobody types into. The form, the
live search and the panel with open sections ask for `morph`.

**Decision M3: `morph` degrades to `innerHTML`.** dp-swap parses an
unknown style word as nothing, so without `dpmorph.js` the swap is the
default replace; dp-mutate does the same on purpose. A page that loses
the script still works, only without keeping state.

**Decision M4: in-house, about 350 lines with comments, no idiomorph.**
Idiomorph (0BSD) does the same job in over a thousand lines, with
features this does not need (head merging, lifecycle callbacks).
Vendoring it means a pinned, hash-checked file, a second update path
beside dp-swap's, and a dependency whose behaviour the tests here would
still have to pin. The algorithm needed is small: id match first,
position match by tag and `name` second, the id sets of each subtree to
pick the parent that holds the focused field. If the cases grow past
that, idiomorph is the replacement, not a third design.

**Decision M5: the browser keeps typed values, not the morph.** The morph
sets attributes; it never writes `value`, `checked` or `selected`. A
browser applies a new `value` attribute only to a field the user has not
edited (the dirty flag), so a field the user did not touch follows the
server and a field the user typed in keeps what they typed.
`dp-morph-reset` on the new element is the exception the server asks for:
the morph then copies the response's state into the field, and into
`open` on a `<details>` or a `<dialog>`.

**Decision M6: `dp-morph-skip` opts a subtree out, both sides.** On the
live or the new element, it leaves the element, its attributes and its
children as they are. An id inside a skipped subtree does not match
anything outside it: a widget's own ids are not the page's.

**Decision M7: scripts never run.** A replace inserts parsed nodes, and
the browser does not run a `<script>` parsed that way. The morph keeps a
script only when it is the same; a changed one is a new, inert node.
Either way no script runs twice and none runs once from a swap. Code for
new content goes in a dp-swap extension or a `dp:afterSwap` listener.

**Decision M8: the tests run in a real browser.** Focus, the caret, the
dirty flag, `<details open>` and scroll offsets do not exist in a stub
DOM, and they are what a morph is for. `tests/morph.rs` loads dp-swap,
dp-mutate, dp-morph and `tests/morph/morph.test.js` into headless Chrome
and reads the results out of the dumped DOM. Chrome is on the laptop and
on GitHub's Ubuntu runners, so there is nothing to download or pin; a
machine without it skips the case and says so, as the `node` cases of
`tests/prefetch.rs` do. `BROCANTH_TEST_CHROME` names another binary.

**Decision M9: an out-of-band element asks with `dp-swap-oob="morph"`,
by id only.** The word is the one `dp-swap` takes, in the attribute
dp-swap already reads, so nothing new to learn. The live element with
the new element's id takes its attributes and children and keeps its
state, as `outerHTML` would replace it; a different tag replaces.
`Oob::morph(html)` writes it, as `Oob::replace` writes `outerHTML`.

```html
<span id="cart-count" dp-swap-oob="morph">3</span>
```

There is no `morph:<selector>` form. dp-swap reads an unknown word as
`outerHTML` and keeps the selector, so without dp-morph, `morph:#cart`
would replace `#cart` with the wrapper `<div>`: a wrong page, not a
plain one. Bare `morph` degrades to a replace of the same element, which
is M3's rule for out-of-band swaps. An element without an id is left to
dp-swap, which drops it, as it drops any out-of-band element with no
target.

**Decision M10: dp-mutate morphs out-of-band elements; dp-swap's GET
swaps still replace them, and dp-swap is not changed.** dp-mutate parses
its own response, so it calls `dpmorph.outOfBand(fragment)` before
`applyOutOfBand`: the morph takes its elements out, and dp-swap applies
the rest. dp-swap's GET path calls its `applyOutOfBand` right after it
parses the response, before any event, and through an internal reference,
so neither a listener nor a change to `dpswap.swapping` reaches it. The
other ways in were rejected: a `MutationObserver` that undoes the
replace loses focus and scroll before it runs; wrapping `config.fetch`
to rewrite the body also runs for prefetches and misses cached ones.
Reason for not changing dp-swap now: out-of-band fragments are the
server half of the mutating verbs (`Oob` lives beside `Directive`), so
dp-mutate covers the common case, and a dp-swap change means a commit
to the dp-swap project, three vendored copies (the CLI, the admin and
`examples/nested-cards`) and a golden for every shape with rsx-htmx.
The change, when a GET response needs it: in `src/swap.ts`,
`applyOutOfBand` dispatches a cancelable `dp:oobSwap` event on each live
target, with `{ element, how }` (the element and the raw attribute
value), and skips the swap when a listener cancels it. dp-morph then
listens for `how === "morph"`, and dp-mutate no longer calls it.

*Update (2026-12-28, `docs/tanstack.md` phase 2):* dp-swap 0.2 makes that
change, bundled with three others (T15), and dp-morph listens for
`dp:oobSwap`, so a GET response morphs `dp-swap-oob="morph"` too. One part
of the plan changed: **dp-mutate still calls `outOfBand`.** A generated
project serves dp-swap and dp-morph from its own `public/dpswap.min.js`
and inlines dp-mutate from this crate, so the two can be from different
releases. With an older file and a new crate, a dp-mutate that stopped
calling `outOfBand` would replace out-of-band morphs in silence. The call
takes the morph elements out before dp-swap sees the rest, so with 0.2
nothing is morphed twice.

**Decision M11: the admin loads dp-morph; its shipped screens do not
morph.** The layout inlines `dp::MORPH` as a third script, after
dp-mutate, as it inlines `dp::SCRIPT`. The default policy already holds
its hash (`Csp::dp_scripts`), so `INLINE_SCRIPT` and the CSP the
`security-headers` module writes for the admin do not change. An
ejected layout names it `brocanth_admin::MORPH_SCRIPT`. A panel or an
ejected screen can now post with `dp-swap="morph"`, and
`brocanth-admin`'s `tests/morph.rs` loads a panel page in Chrome to show
a typed value and the caret survive a 422. The shipped screens do not
use it, because none of them swaps a form: the search form is a GET
that navigates (dp-swap's `dp-get` sent no form fields before 0.2), the record
and inline forms post and reload (PLAN.md §5), and a boosted link swaps
a whole screen, where a morph would carry a typed value from one
record's form into the next (M2).

**Decision M12: one Chrome harness.** `tests/morph/chrome.rs` finds
Chrome, loads a page and reads its results. The middleware's and the
admin's `tests/morph.rs` include it by path, so the two browser tests
cannot drift apart.

**Decision M13: dp-query is a fourth script, on M1's terms.**
`assets/dpquery.js`, `dp::QUERY`, keeps a region of the page fresh: it
fires `dp:refetch` on a region with `dp-key` or `dp-refetch` when the tab
shows again, when the browser goes online, on an interval, and when a
write answers with `DP-Invalidate`, and dp-swap does the request
(`dp-trigger="dp:refetch"`). It also sets `aria-busy` on the target of
every dp-swap and dp-mutate request, shares one GET per URL in flight,
cancels a swap whose HTML equals what the region holds, and holds a
background refetch back from a region with focus or a changed field.
`rsx-htmx` appends it after dp-morph in `public/dpswap.min.js`; the admin
inlines it after dp-morph; `Csp::dp_scripts` holds its hash, which is why
`middleware-security-headers` is at revision 3 (its comment counts four
scripts). `dp::Region` writes the attributes and `Directive::invalidate`
the header. The design, the decisions and the tests are
`docs/tanstack.md` §5 and phase 2; the browser cases are `tests/query.rs`
on M12's harness.

**Decision M14: after a refused write, focus goes to the error
summary.** dp-mutate swaps a 422 in place: it is the form again, with its
errors. After that swap, dp-mutate looks in what it swapped for the
first element with `data-error-summary` and calls `focus()` on it. The
contract with the form builder (`docs/form-builder.md` §4.11):

```html
<div data-error-summary tabindex="-1">
  <a href="#email">Enter an email address</a>
</div>
```

- The summary has `tabindex="-1"`, so a script can focus it and Tab does
  not stop on it.
- Each link is `href="#<field id>"`. A click on it focuses that field
  and scrolls its label (or the `<legend>` of its `<fieldset>`) into
  view. A browser follows the anchor but does not always focus a
  control.
- A 422 without a summary leaves focus where it was. A 2xx, a dp-swap
  GET and a page without dp-mutate do not move focus.

Reason: this is the GOV.UK pattern. The keyboard and a screen reader
land on the list of errors, and each link goes to its field. With no
script, a full-page 422 works as before: the form builder puts
`autofocus` on the summary, or nothing. The rule is in dp-mutate, not in
dp-swap, because only dp-mutate swaps a 422. The change does not touch
a generated file: a generated project reads `dp::SCRIPT` from this
crate and `Csp::dp_scripts` hashes it at run time (`docs/tanstack.md`
T102), so no module revision moves. The browser cases are in
`tests/query/query.test.js` ("Error summary focus").

**What is open.**

- A CSS-only change under `debug-reload` still reloads the page. A morph
  of the whole document could keep the page instead; not done here.
