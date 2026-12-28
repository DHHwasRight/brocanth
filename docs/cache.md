# Cache: tags, routes and fragments

`brocanth-cache` stores bytes under a key in an unlogged Postgres table. The
crate documentation argues that choice. This page covers the three layers
above the key/value store (tags, the route cache and the fragment cache),
and the sweep that deletes expired rows.
They close gap G8 in `docs/framework-gaps.md` (A15, D19).

## 1. Tags

A tag names a group of entries. Store an entry with the tags of what it
read, then invalidate a tag to remove every entry that carries it, in every
namespace.

```rust
let posts = Tag::table("posts")?;       // "posts"
let post = Tag::row("posts", 42)?;      // "posts:42"

cache.set_tagged(&key, &html, ttl, &[posts.clone(), post.clone()]).await?;
cache.invalidate_tag(&post).await?;     // the entry is gone
cache.invalidate_tags(&[a, b]).await?;  // one round trip
```

What it promises:

* **A miss, never a stale hit.** An invalidation can remove more than it
  had to. A plain `set` over a tagged key keeps the old tags until the
  entry expires, so invalidating one of them removes the newer value too.
* **A write that races an invalidation can survive it.** A value computed
  from the old row and stored after the invalidation ran stays. The TTL is
  the bound.
* A tagged write replaces the key's tag set in the same statement as the
  value.

Storage: a second unlogged table, `brocanth_cache_tags (tag, namespace, k)`.
Not a `TEXT[]` column on `brocanth_cache`, because an index on a column that
changes ends HOT updates for every `set`. `purge_expired` (and so `sweep`)
also removes tag rows whose entry is gone. `migrate` and `schema_sql`
create the table; an application that pastes `schema_sql` into its own
migration must paste the two new statements too.

`FetchPolicy::tags` stores a `fetch_with` result with tags.

## 2. The route cache

`brocanth_cache::route::RouteCache` is a plugin with two hooks. The request
hook (`AsyncRequestHook`) answers a hit without running the handler. The
response hook takes a copy of the handler's response, and the request
hook's `after_dispatch` writes that copy when the finished response says
it is safe (decision C1 below).

```rust
let routes = RouteCacheConfig::new(cache.clone())
    .session_cookies(["sid"])
    .rule(RouteRule::path("/", Duration::from_secs(60)))
    .rule(
        RouteRule::prefix("/posts/", Duration::from_secs(300))
            .tags([Tag::table("posts")?])
            .vary([http::header::ACCEPT_LANGUAGE]),
    );
let app = AppBuilder::new().plugin_hooking(RouteCache::new(routes)).build()?;
```

A response is stored only when every one of these is true:

| Condition | Why |
|---|---|
| `GET`, and a rule matches the path (first rule wins) | nothing else is safe to replay |
| no `Authorization`, no session cookie, unless `allow_authenticated()` | one user's page must not go to another |
| status `200`, and still `200` (or a `304` from conditional GET) when the response leaves | errors and redirects are not pages; a hook that failed leaves a `500` |
| buffered body | a stream has no body to store |
| no `Set-Cookie` from the handler | a cookie is for one client. A cookie a later hook adds is never in the copy, and on a hit that hook sets the new visitor's own |
| `Cache-Control` has no `no-store` or `private`, from the handler **or from any later hook** | the opt-out. The CSRF hook says `private` on a page that holds a token |
| `Vary`, as the handler wrote it, names only the host, the rule's `vary` headers and the headers a hook's `Variance` input read | `Vary: Cookie` or `*` differs between requests that share a key |
| `Vary`, as it leaves after every hook, names only those headers or headers a hook declared reapplied | a later hook's `Vary` on an input nobody declared may change the handler's bytes (decision C2) |
| fits under `max_value_bytes` | the cap is an error elsewhere, a skip here |

* **Key:** `GET`, path, query (unless `ignore_query()`; only the named
  parameters with `query_params([..])`), the host, each `vary` header's
  value, and each `Variance` input a hook declared before the lookup
  (`@locale=fr`, `@dp=1`; decision C2), escaped so one part cannot
  impersonate another. The path, query
  and host are the ones the client sent (`brocanth::plugin_hooks::ClientUri`):
  the `i18n` hook takes `/fr` off `/fr/about`, and `/fr/about` and
  `/en/about` are two entries all the same. A rule matches, and
  `route:{path}` tags, the route (`/about`). A key over 1024
  bytes is not cached. Each distinct query string is an entry: name the
  parameters a page reads, so a random one cannot fill the cache. A page
  with typed search params names `routes::<page>::SEARCH_KEYS` with
  `search_keys(..)`: those keys only, in declared order, compared decoded
  (`docs/tanstack.md`, T44).
* **Tags:** the rule's tags, `route:{path}` (`route::path_tag`), and any
  the handler sets in the `brocanth-cache-tags` response header. The hook
  removes that header from every response.
* **`brocanth-cache: hit | miss`** on each response the cache looked at.
  `miss` is set when the copy is taken; a later hook's `private` can
  still stop the write, so a `miss` page is not always stored.
* **Order:** declare the plugin so its response hook runs before any hook
  that rewrites the body (compression, `ETag`). On a hit those hooks run
  again over the stored body.
* **Failure:** a lookup error is a miss that is not stored: the handler
  serves the page and a warning goes to standard error, so a cache outage
  is not a 500 on every cached page. The store is spawned on the Tokio
  runtime after the response is final; a failed store is a later miss. At
  most 64 stores run at once (`max_pending_stores`); past that, a response
  is served and not stored.
* **Single flight.** Concurrent misses on one key run the handler once
  per process. The others wait, at most `single_flight_wait` (5 s by
  default; `Duration::ZERO` turns it off), and get the leader's copy with
  `brocanth-cache: hit`. When the copy is not written (a `private` page,
  a cookie, an error), or the leader fails, or the wait runs out, each
  waiter runs the handler itself (decision C4).

### Decision C1: the store commits after the response is final

*2026-12-06. Fixes open item O2 of `docs/i18n-urls.md`.*

**The bug.** Response hooks run `Cache` first, so the store judged the
handler's head before the CSRF hook (`Guard`) ran. A page with a CSRF
form holds the visitor's token in its body, masked. The mask is no
secret: the pad is in the page. So visitor A's form page was stored, and
visitor B got it from the cache. B's own form then failed (A's token, B's
cookie), and B could forge a post that A's browser sends with A's cookie.
A test in `crates/brocanth-cache/tests/route.rs` proved both before the
fix.

**The fix.** Two parts, each general.

1. The route cache takes its copy in `Phase::Cache`, as before: the
   handler's head and bytes, before a hook rewrites the body or adds a
   header for this visitor. It writes the copy in the lookup's
   `after_dispatch`, after every response hook, and only when the final
   response has status `200` (or `304`) and its `Cache-Control` says
   neither `private` nor `no-store`. So any hook, in any phase, can keep a
   page out of the route cache with the header that HTTP already has for
   it.
2. The CSRF hook says `Cache-Control: private` on a response whose page
   read the token (`hidden_field`, `masked`, `meta_tag`, `stamp_forms`
   when it stamped a form, `value`). A page that did not read it stays
   cacheable, so a project with CSRF on still caches its other pages.

The reverse leak, A's `Set-Cookie` on B's hit, never happened and is now
tested: the copy is taken before the CSRF hook sets its cookie, and on a
hit the hook sets B's own.

**Rejected.**

- *Judge every header at the end (`Set-Cookie`, `Vary`, `Cache-Control`).*
  A hook's `Set-Cookie` or `Vary` most often describes a header the hook
  sets again on every hit: the CSRF cookie on a first visit, CORS's
  `Vary: Origin`, compression's `Vary: Accept-Encoding`. Refusing those
  would stop the route cache in every project with CSRF or compression
  on, and would protect nothing: none of them is in the copy. RFC 9111
  §7.3 agrees that `Set-Cookie` alone does not stop a cache; `private`
  and `no-store` (§5.2.2.5, §5.2.2.7) do.
- *Move the whole store to the end of the chain.* The copy must be the
  handler's bytes: the flash message, the analytics tag and compression
  rewrite the body on the way out, and on a hit they run again.
- *Put the CSRF response hook before the store.* Only a hook in
  `Phase::Cache` runs before the store on the way out, and ordering CSRF
  there means naming `route_cache`, the coupling that phases exist to
  remove (ADR 10). It would also fix CSRF alone.
- *Special-case the CSRF token in the cache.* The cache would know about
  one plugin, and the next hook that hands a page per-visitor data would
  leak again.
- *A token per page that is not the cookie's (a per-request token).*
  With a double-submit cookie the field must match the cookie, so a
  cached page with any fixed token fails for every other visitor. A
  synchroniser token needs a per-session secret that the scaffolded
  session does not have (`docs/middleware.md` §5). Filling the field
  from the cookie with a script on a cached page would work, but it puts
  a script on every form and breaks forms without JavaScript.

### Decision C2: a hook that varies declares why, before the lookup

*2026-12-06. Fixes open item O1 of `docs/i18n-urls.md`, and the same bug
in dp-swap.*

**The bug.** C1 judged a later hook's `Cache-Control`, not its `Vary`.
Two hooks write `Vary` in `Identify`, after the copy, for a request
header whose value the handler read:

- `DpSwap` (`brocanth-middleware`) adds `Vary: DP-Request, DP-Partial`.
  The whole page and the partial of one URL shared one key, so dp-swap
  got the whole document from the cache, or a browser got the fragment.
- The `i18n` hook adds `Vary: Accept-Language, Cookie` on a page whose
  locale the URL does not name (`i18n` without `i18n-routing`, or a kept
  prefix). The first locale was stored and served to every visitor, with
  the visitor's own `Content-Language` on the wrong text.

Tests in `crates/brocanth-cache/tests/route.rs` proved both before the
fix, with the real hooks and the real route cache.

**The cause.** A hook writes `Vary` for one of two reasons, and the store
could not tell which:

- **An input.** The hook reads a request header and hands what it read to
  the handler (the locale, the partial depth). The handler's bytes, so
  the copy, differ by that header.
- **A rewrite.** The hook changes the response on the way out and does so
  again on every hit: compression (`Accept-Encoding`), CORS (`Origin`),
  CSRF and the flash message (`Cookie`), `gtag` (`Sec-GPC`, `DNT`). The
  copy does not differ by that header. C1 rightly lets these through.

**The fix.** `brocanth::plugin_hooks::Variance`, a core value in the
request state, says which is which.

1. A hook that hands the handler an input declares it in its request
   hook, before the lookup: `Variance::input(state, "locale", "fr",
   [ACCEPT_LANGUAGE, COOKIE])`. The value is the one the hook chose, in a
   small, normal form. The route cache puts every input in the key
   (`@locale=fr`), so the lookup and the store build the same key, and a
   hit answers with the right variant. The `i18n` hook declares the
   locale when the URL did not name it. `DpSwap` declares `none` or the
   partial depth.
2. A hook that rewrites declares its `Vary` reapplied in its response
   hook: `Variance::reapplied(state, [ACCEPT_ENCODING])`. In
   `brocanth-middleware`, `add_reapplied_vary` writes the header and the
   declaration together.
3. In `after_dispatch`, beside C1's `Cache-Control`, the route cache
   judges the final `Vary`: each header must be the host, a rule `vary`
   header, a header an input read (as declared at the lookup), or
   reapplied. Anything else stops the write. A hook that declares
   nothing costs a miss, never a wrong page.

**Both dp-swap variants cache.** The whole page and each partial depth
are separate entries. A partial is as stable as the page, dp-swap fetches
it on every navigation and prefetch, and the key space is small. A depth
over `dp::KEYED_DEPTH` (16) is declared `Variance::unkeyed`: no layout
nests that deep, and a key per number a client can send would let it
fill the cache. Such a request is served and not stored.

**Two `Accept-Language` values.** The key holds the locale the hook
chose, not the header: `fr-CH, fr;q=0.9` and `fr` share the French entry,
and a header for a locale with no catalog shares the default's. The
locale cookie is an input as well; with the default `session_cookies`
any cookie still skips the cache.

**Rejected.**

- *Key on the raw values of the headers the final `Vary` names, as an
  RFC 9111 §4.1 secondary key.* The lookup runs before the response
  exists, so it would need a second read: first the `Vary` stored for
  the URL, then the variant. Raw `Accept-Language` and `Cookie` values
  are near unique per visitor, so the key space explodes and the hit
  rate drops to zero. The hook knows the small, normal form; the cache
  does not.
- *Refuse every response with a late `Vary` the key does not hold.*
  Correct for dp-swap and i18n, but it stops caching in every project
  with compression, CORS or CSRF on, the case C1 kept. It also gives up
  caching localized pages and dp-swap partials, which can be keyed
  safely.
- *A list of "harmless" headers in the cache (`Accept-Encoding`,
  `Origin`).* `Cookie` is harmless from CSRF and flash and an input from
  i18n, so a list by name is wrong both ways. Only the hook that writes
  it knows.
- *Declare the input headers only, and key on their raw values.* The same
  explosion as the secondary key, and the cookie header holds the
  session.
- *Per-hook fixes in the cache (know `DpSwap`, know `Negotiated`).* The
  cache would depend on the crates it serves, and the next hook that
  hands the handler an input would leak again.
- *Move the store to the end of the chain.* C1 rejected it: the copy must
  be the handler's bytes.

**Limits.** A reapplied declaration covers a header name for the whole
response: if one hook declares `Cookie` reapplied and another hook reads
the cookie into the page and declares nothing, the page is stored. A
hook that reads a request header into the page must declare an input.
An input declared after the lookup (a hook ordered after it in `Cache`,
or the handler) is not in the key, and its `Vary` stops the write. A
handler that reads a header itself still writes its own `Vary`, judged
as before.

### Decision C3: `DpSwap` drops `DP-Target` from a GET

*2026-12-26.*

**The bug.** `DpRequest::target` hands the handler the `DP-Target`
header. `DpSwap` declared `DP-Request` and `DP-Partial` as a `Variance`
input and named them in `Vary`, but not `DP-Target`. A handler that drew
the target into a GET page (an id in a fragment, say) let one client
choose the bytes of the copy every later visitor got: a GET with a
crafted `DP-Target` poisoned the route cache. No shipped handler does
this yet, so the hole was latent.

**The fix.** `DpSwap` removes `DP-Target` from a `GET` or `HEAD` request
before the handler, so `DpRequest::target` is `None` there, and
`DpRequest::from_headers` in a handler reads nothing either. A mutating
verb keeps it. `crates/brocanth-cache/tests/route.rs`
(`a_crafted_dp_target_on_a_get_cannot_poison_the_cache`) proves it with
the real hook and the real cache.

**Why not an input, the C2 way.** Only `assets/dpmutate.js` sends
`DP-Target`, and only on `POST`, `PUT`, `PATCH` and `DELETE`; dp-swap's
own GET does not. The route cache stores only a GET. So on a GET the
header is either absent or crafted, and keying on it buys no hit for a
real client. The value is also a free-form element id: to key on it,
the hook must bound it (a length cap, an alphabet), and each distinct
value is still an entry a client can mint to fill the cache.
`Variance::unkeyed` for every GET that sends it is safe, but it only
turns a crafted header into a miss, and it leaves a handler free to draw
a value that nothing legitimate sends.

**Rejected.**

- *Declare it as an input with a bounded value.* See above: no real hit
  to gain, and a key space a client controls.
- *Add `DP-Target` to `Vary` only.* The final `Vary` of every page would
  name a header no hook declared as an input, and C2 stops the write:
  safe, but no page behind `DpSwap` would cache any more.

### Decision C4: single flight in the process, not across processes

*2026-12-26.*

**The problem.** A cached page expires, or an invalidation drops it. Every
request that misses before the store lands runs the handler: a thousand
concurrent misses run the expensive page a thousand times, at the moment
the cache stopped protecting what is behind it. `fetch` already has a
single flight (its lease); the route cache had none.

**The fix.** The lookup keeps a table of the keys whose handler runs now
in this process. The key is the full key: path, query, host, `vary`
headers and `Variance` inputs (C2), so two variants never share a flight.

1. The first miss on a key leads. It runs the handler as before, and
   holds its place in the request state.
2. A later miss on the same key waits on the leader's channel, at most
   `RouteCacheConfig::single_flight_wait` (5 s, the same as `fetch`'s
   `wait_for`).
3. In `after_dispatch`, when C1 and C2 let the copy be written, the
   leader hands that copy to its waiters, then spawns the store as
   before. Each waiter answers with it, as a hit does.
4. In every other case the leader hands over nothing: the head was not
   storable, the body was a stream or over the cap, a later hook said
   `private` (CSRF) or a `Vary` that nobody declared, or the status
   became an error. Its place drops and closes the channel, and each
   waiter runs the handler itself, as a plain miss.

**Why only the written copy is shared.** A waiter has the same key as the
leader, and it passed the same lookup checks (a `GET`, no credentials
unless `allow_authenticated`). A hit would serve it the stored page. So
the copy that C1 and C2 let into the cache is exactly what the waiter may
get, and nothing else is. A page for one visitor (`private`, a CSRF
token, a cookie) never reaches a waiter. The tests prove it with the
real CSRF hook.

**Failure releases the waiters.** The leader's place is a value in the
request state, and the flight ends when it drops: in `after_dispatch`,
when a response hook gives up the copy, or when the request ends without
either (a panic that unwinds, a client that hangs up, a cancelled task).
The channel closes with it, so no waiter waits for a leader that is gone,
and no entry stays in the table. A waiter whose wait runs out runs the
handler: a cache is never the reason a request hangs.

**The flight ends when the copy is shared, not when the store lands.** A
miss in the short time before the store lands runs the handler again. A
flight held open until the store lands would serve a copy for as long
as a slow store hangs, past an invalidation that ran meanwhile.

**Not across processes.** The route cache takes no lease through the
cache backend. Reasons:

- The per-process flight already bounds a stampede: with N instances, a
  key runs its handler at most N times at once, not once per request. A
  fixed fleet survives N runs.
- A lease costs a write on every miss, on the request path, in the same
  Postgres the handler is about to query. A waiter in another process
  cannot be woken: it polls the cache (20 to 200 ms in `fetch`), and each
  poll is one more read on that database.
- A waiter in another process gets nothing when the leader's page is not
  stored (`private`, an error). It waits out the lease or polls until the
  leader releases it. A process that dies holds the lease until it
  expires, and every miss on that key, in every instance, waits for it.
- A handler whose work must run once across the fleet already has the
  tool: `fetch`, around that work, inside the handler.

**Rejected.**

- *Share the leader's response whatever it is.* A `private` page holds a
  visitor's token or data; a waiter must never get it (C1's bug again).
- *Waiters wait, then read the cache.* The store is spawned and may not
  have landed, so a waiter would miss and run the handler anyway; or it
  polls. Handing the written copy over in memory costs nothing.
- *Coalesce by path only.* Two variants of one path (a locale, a dp-swap
  partial, a `vary` header) differ in their bytes. The flight uses the
  full key.
- *A wait without a bound.* A slow or stuck leader would hold every
  waiter. The bound is a setting; when it runs out, the waiter runs the
  handler.

## 3. Fragments

```rust
let sidebar: String = cache
    .fragment(&fragments.key("sidebar")?, &[Tag::table("posts")?], ttl, || {
        render_sidebar()
    })
    .await?;
```

`render` is a plain closure, because templates render synchronously. It runs
only on a miss, under the same single-flight lease as `fetch`.
`try_fragment` takes a render that can fail; a failed render is not stored.

## 4. Invalidation from model changes

With the `events` feature, `TagInvalidator` is a `brocanth_events::ChangeSink`.
Each `RowChange` invalidates `table` and `table:id`. `publish` must not block,
so the invalidation is spawned on the Tokio runtime and lands just after the
write. `.only([...])` limits it to some collections, and `wants` tells the
model layer to skip the rest.

`brocanth-model` publishes its writes (G4, done). `brocanth_model::changes`
has `insert_published`, `update_published`, `delete_published` (the
`Publish` trait) and `Tracked::save_published`. Each takes a
`ChangeSink`, so pass a `TagInvalidator`, or a `brocanth_events::FanOut`
that holds it beside the realtime broker. A write inside a transaction
goes through `Writing`, and the sink hears it only when the transaction
commits. A write that does not go through these methods publishes
nothing: call `publish` yourself or invalidate the tags directly.

## 5. The sweep

Every read checks `expires_at`, so an expired entry is a miss whether its
row is there or not. The sweep only frees the space. Without it, the
`UNLOGGED` table keeps every expired row until its key is written again.

`CachePlugin` and the generated `cache` plugin run the sweep themselves.
`brocanth_cache::Sweeper` is one Tokio task per process. It starts at
`start` and stops at `shutdown` (dropping it stops it too). Each run calls
`sweep(cache, 10_000, 50)`.

| | `CachePlugin` | Generated plugin |
|---|---|---|
| Interval | `CacheConfig::sweep_every(Duration)`, default 5 minutes | `[cache] sweep_every`, seconds, default `300` |
| Off | `Duration::ZERO` | `0` |
| A failed sweep | `CacheConfig::on_sweep_error(f)`, default: nothing | a `warn` line through `say!` |

* **Jitter.** Each wait is the interval with up to a quarter added or
  taken away, at random. Instances that start in the same deploy do not
  sweep at the same moment.
* **Several instances.** Each one sweeps. Two deletes at once remove each
  row once, so no lock or leader is needed.
* **First run.** After the first wait, not at `start`: with `migrate`, the
  readiness check can still be creating the table.
* **Cost.** `expires_at` has no index, on purpose (`PgCache::schema_sql`
  says why), so a sweep is a sequential scan. It runs every few minutes,
  off the request path.

**Why the plugin and not a `jobs` cron.** An earlier version left the
schedule to `brocanth-jobs` and wired nothing, so no project deleted an
expired row. A cron job would work only in projects that also have `jobs`,
and most projects that cache have no queue. The plugin's task works in
every project with `cache`, links nothing new (the crate already links
Tokio's timer for `fetch`), and is cheap when there is nothing to delete.
A project that schedules the sweep another way (a recurring job,
`pg_cron`) sets the interval to zero.

## 6. Not done

* The in-memory backend, `MemoryCache`, is for tests and development only
  (decision 1 in `docs/audit/backends-jobs-cache.md`). It passes the
  conformance suite, and `brocanth check --deploy` refuses the
  `cache-memory` module in production. The tag SQL is still tested
  against Postgres.
* No stale-while-revalidate, no CDN purge, no `HEAD` from a stored `GET`.
* No scaffold change for the route cache: the `cache` module of
  `brocanth create` writes the plugin, and an application adds
  `RouteCache` by hand.
