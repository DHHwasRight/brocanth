# Per-language URLs

Status: **accepted** (2026-12-06): the owner took every recommendation in
§9. **Phase 0 is built** (2026-12-06, §10.1). **Phase 1 is built**
(2026-12-06, §10.2): the core and the macros. **Phase 2 is built**
(2026-12-07, §10.3): the link check in `brocanth-test`. **Phase 3 is
built** (2026-12-07, §10.4): the generated project. **Phase 4 is built**
(2026-12-07, §10.5): the sitemap's alternates, and `content`, `feed` and
`errors` on the helpers. Phases 5 and 6 are not built. Code references
are to `main` at `ddf45a7a`.

This design takes the per-language URLs that exist today (the
`i18n-routing` module, §2) to a second version. Version 1 gave a page one
URL per locale. It left four things open: a link can lose its locale, the
route table does not know which routes have a locale, a cache cannot store
a localized page, and three modules (meta's `lang`, dp-swap partials, the
static export) do not follow the prefix. This document closes the first
three and decides the fourth. The decisions number U1 to U31; U18 and
U19 were added when phase 0 met the code, U20 to U24 when phase 1 did,
U25 to U30 when phases 3 and 4 did, U31 when `auth-api-tokens` met them. The owner questions are in §9,
the phases in §10.

## 1. Goals and non-goals

Goals:

1. **A link keeps its locale, and the compiler checks it.** In a project
   with `i18n-routing`, a route helper for a localized page takes the
   locale. A link that forgets the locale does not compile (U3).
2. **A route says whether it has a locale, in code.** A page is
   localized by default. A page opts out in its own file. A mount opts
   out through its role. The hook reads the same answer the helpers use
   (U2, U5).
3. **No needless redirect.** A link, a form redirect, an auth `next` and
   a dp-swap navigation reach the prefixed URL in one request (U3, U8,
   U13).
4. **A localized page can be cached.** A page under `/fr/` does not say
   `Vary: Cookie, Accept-Language`, and a shared cache keys it on the
   path the client sent (U9, U10).
5. **Search engines see one page per locale.** `<html lang>`,
   `hreflang` alternates, the canonical URL and the sitemap agree (U11,
   U12).
6. **It reaches a generated project the brocanth way.** It stays behind
   the off-by-default `i18n-routing` module, with CLI-first settings, its
   own goldens and its own tests (§7).

Non-goals:

- **Translated path segments** (`/fr/produits`). Not in this version
  (U14, question 5). The design keeps one seam for them: every link goes
  through the helper, so a later version changes one function.
- **One domain or subdomain per locale** (`example.fr`). Not in this
  version (U15, question 6). The route cache already keys on the host, so
  the later version needs no cache change.
- **A localized backoffice.** The backoffice is `MountRole::Backoffice`,
  which `crates/brocanth-scaffold/src/kind.rs:255` defines as "never
  localised". It stays English and unprefixed (question 10).
- **Locale-specific routes** (a page that exists in `fr` only). A page
  exists in every offered locale. A missing translation falls back to the
  default catalog, as today (`docs/i18n.md` §2).
- **A change to negotiation.** The order (path, query, cookie,
  `Accept-Language`, default) and the matching rules stay as built.

## 2. What exists today

Per-language URLs are **built**, as version 1. `docs/i18n.md` §8 still
says "not built"; that line is stale and now points here.

| Piece | Where | What it does |
|---|---|---|
| `NegotiatorConfig::paths` | `crates/brocanth-i18n/src/negotiate.rs:91` | Turns the locale segment on. Off by default. |
| `NegotiatorConfig::unprefixed` | `negotiate.rs:100` | Path prefixes with no segment and no redirect. Default `["/api"]`. A setting (`[i18n] unprefixed`), plus `keep_unprefixed` from code. |
| `Negotiator::split_path` | `negotiate.rs:477` | `/fr/about` is `(fr, "/about")`. Exact offered tags only, so `/fr-CH/x` names no locale. |
| `Negotiator::redirects` | `negotiate.rs:494` | Whether a path with no segment gets a redirect. Not a file (a `.` in the last segment), not under `unprefixed`. |
| `Negotiator::localized` | `negotiate.rs:515` | One URL per offered locale, for the sitemap. |
| `PathLocale` | `negotiate.rs:554` | In the request state when the path had a segment. `href(path)` and `alternates(path)` (each locale, then `x-default`). |
| `Source::Path` | `negotiate.rs:210` | The path wins over every other source. |
| The `negotiate` hook | `crates/brocanth-i18n/src/plugin.rs:187` | With `paths`: takes the segment off the URI, so `src/pages/about.rs` answers `/fr/about` and `ctx.path` is `/about`. A GET or HEAD with no segment gets a 307 to the negotiated locale, query kept. A POST, a WebSocket upgrade and an event stream get no redirect. |
| The `content-language` hook | `plugin.rs:295` | Writes `Content-Language`. Appends `Vary: accept-language` and `Vary: cookie` to **every** response. Writes the cookie when the path names a locale the cookie does not hold. |
| `i18n-routing` module | `crates/brocanth-i18n/src/scaffold.rs:189` | A child of `i18n`, off by default. Writes `.with_paths(true)`, one `.keep_unprefixed(..)` per mount that is not `Public` (`scaffold.rs:170`), the `gtag` consent path, `ctx.href(&str)`, three tests and an `AGENTS.md` section. Conflicts with `static`. |
| `meta` | `crates/brocanth-meta/src/scaffold.rs:177` | With `i18n-routing`: canonical URL with the segment, one `hreflang` per locale and `x-default`. `Head::lang` sets `<html lang>` from the negotiated locale. |
| `sitemap` | `crates/brocanth-robots/src/scaffold_sitemap.rs:596` | One `<loc>` per page per locale, from `Negotiator::localized`. No `xhtml:link` alternates. |
| `content`, `feed`, `errors` | `crates/brocanth-content/src/scaffold.rs:459`, `crates/brocanth-errors/src/scaffold.rs:114` | Read `PathLocale`; their tests ask for `/en/...`. |
| Golden | `crates/brocanth-cli/tests/golden/i18n-routing.txt` | The shape `config, rsx, i18n, i18n-routing`. |

What version 1 leaves open, found by reading the code:

1. **A link is a string.** `ctx.href("/about")` prefixes any string.
   `routes::about::path()` returns the bare path, and nothing makes a page
   call `href` on it. The generated `users/[id].rs` redirects to
   `routes::users::id::path(id)` (golden line 1591), so each such redirect
   costs a 307. The root layout links to `/` (`<header><a href="/">`), and
   the rsx-htmx `Link` component (`crates/brocanth-cli/src/modules/rsx.rs:750`)
   writes `to` unchanged.
2. **`href` ignores `unprefixed`.** `PathLocale::href("/admin")` gives
   `/fr/admin`. The hook then takes the segment off, so the admin answers,
   at a second URL. *Fixed in phase 0 (U6).*
3. **The route table does not know about locales.** Whether a route has a
   segment is a prefix list read at run time. A page that a developer puts
   under `/api` in `src/pages` loses its locale with no message.
4. **A localized page cannot be cached by the route cache.** The hook
   adds `Vary: cookie`, and the route cache never stores a response whose
   `Vary` names a header outside its key (`crates/brocanth-cache/src/route.rs:45`).
   That is also what keeps it safe today: the cache keys on
   `request.uri().path()` (`route.rs:457`) in `Phase::Cache`, after the
   hook took the segment off. If the `Vary` went away alone, `/fr/about`
   and `/en/about` would share one entry. The two changes must ship
   together (U9, U10).
   *Corrected in phase 0 (U19):* the `Vary` never kept it safe. Response
   hooks run `Cache` first, so the store judged the head before the
   `Identify` hook added `Vary`. The route cache stored localized pages,
   and `/fr/about` and `/en/about` shared one entry. A test proved it
   before the fix. U10 is a fix of a live bug, not only a precondition of
   U9.
5. **dp-swap partials lose their layers.** `html!` fills a layout's
   `layout` parameter with `/users`. The script compares it with
   `location.pathname`, which is `/fr/users/7`, so a nested layout never
   matches and each navigation swaps from the root.
6. **Without `meta`, `<html lang>` is `en`** on every page
   (`docs/i18n.md` §8, first item).
7. **The redirect keeps `?locale=fr`** in the target, so `/about?locale=fr`
   lands on `/fr/about?locale=fr`, a second URL for one page. *Fixed in
   phase 0 (U16).*
8. **Static export and per-language URLs conflict** (the module page). An
   exported site has one language.

What works and stays as it is: auth's `next` (the sign-in lands on the bare
path, then one 307 to the cookie's locale); CSRF (a double-submit cookie with
`Path=/`, checked in `Phase::Guard` on the stripped path, so `[csrf] exempt`
names bare paths); `storage-routes`, OAuth callbacks and the records API
(`MountRole::Machine`, unprefixed); realtime (never redirected); the auth
forms (they post to bare paths such as `/account/signin`, so the
`Path=/account` cookies reach them).

## 3. The model in one paragraph

A localized route has one URL per offered locale: `/{locale}{template}`.
The bare template (`/about`) is not a page. It is the `x-default`: a GET
there gets a 307 to the negotiated locale. The hook takes the segment off
before dispatch, so handlers, policies, CSRF and the route table see bare
paths. The locale is a typed value in the context. Code that builds a URL
for a localized route passes that value, and the compiler checks it. A
route that is not localized has one URL and no segment, and its helper
takes no locale.

## 4. Decisions

| # | Decision | Reason | Rejected |
|---|---|---|---|
| U1 | **Keep the prefix strategy and every locale prefixed.** `/en/about` and `/fr/about`; `/about` redirects. | One rule for every locale. The bare path is a real `x-default`, which Google documents for a locale chooser. A default locale with no prefix makes `/about` mean two things (English page, or chooser) and needs a second rule in every helper. | Default locale unprefixed (Astro `prefixDefaultLocale: false`): question 3. |
| U2 | **A page is localized by default. It opts out in its own file:** `pub const LOCALIZED: bool = false;`. `pages!` reads it, as it reads the `handle_*` names (`crates/brocanth-pages/src/table.rs:552`). | The answer sits next to the handler that it changes. A move or a rename keeps it. `pages!` already parses each page with `syn`, so it costs no second read. A const that is not a `bool` literal is a build error with a `help:` line. | A prefix list in `pages!(..)`: a second place to keep in step with the tree. The `[i18n] unprefixed` setting for pages: a config file could then change a helper signature, which is compile time. |
| U3 | **A localized route's helper takes the locale:** `routes::about::path(locale)` gives `/fr/about`. `routes::about::bare()` gives `/about`. A route that is not localized keeps `path(args)`. `pages!` emits this form when called with the `localized` word. | A link that forgets the locale is `error[E0061]` at the call, not a 307 in production. That is the promise the helpers already make for parameters (`crates/brocanth/src/routing_codegen.rs:1`). The house style: "prefer a type that cannot be built wrong over a check that can be forgotten". | Keep `path()` bare and rely on `ctx.href`: forgettable, and the golden already forgets it once. Rewrite links in the HTML in a response hook: rejected in U4. |
| U4 | **No HTML rewriting.** No hook adds the segment to `href` attributes in a body. | It cannot see links in JSON, in a script or in a streamed body. It hides the rule from the reader of the page. ADR 4 rewrites a base path only for a static export, where no server runs. | A rewrite hook: it would fix the layout and `Link` with no edit, and that is its only merit. |
| U5 | **The core gains `LocaleSegment`.** `brocanth::routing::LocaleSegment { fn segment(&self) -> &str; }`. A localized helper takes `impl LocaleSegment`. The project implements it for its `Locale` in `src/plugins/i18n/mod.rs`. | The generated helpers must not name `brocanth-i18n` (the core depends on no capability crate, PLAN.md §3). An orphan rule forbids a blanket impl for every `L: Locales` in `brocanth-i18n`, so the impl goes in the project, written by the module. A helper without `localized` stays free of every dependency, as `routing_codegen.rs:40` promises for a `build.rs` user. | A `&str` tag: a typo compiles. A generic over `Locales`: makes the core depend on `brocanth-i18n`. |
| U6 | **`ctx.href(&str)` stays, for a path built at run time** (a Markdown link, a stored URL). It now leaves a path under `unprefixed`, a file and a mount alone. `PathLocale` carries the kept prefixes for that. | A path from content has no helper. Today `href("/admin")` writes a second URL for the admin (§2, item 2). | Remove `href`: content pages need it. |
| U7 | **The hook refuses a contradiction at start.** If `[i18n] unprefixed` names a prefix under which a localized page exists, the plugin stops the start with a `help:` line that names the page and says to add `pub const LOCALIZED: bool = false;` to it. `pages!` emits `pub const LOCALIZED_TEMPLATES: &[&str]` for the check. | Two sources that disagree is the failure §2 item 3 describes. A start-up refusal is how every brocanth setting reports a value that cannot work (`docs/i18n.md` §3). | Let the setting win in silence: today's behaviour, and the bug. |
| U8 | **A redirect keeps the locale with no extra hop.** The `content-language` response hook rewrites a `Location` that is a bare path on this site to the negotiated locale's prefix, when `Negotiator::redirects` says that path would redirect. An absolute URL, a path under `unprefixed`, a file and a path that already has a segment stay as they are. | A handler redirect (a 303 after a POST, auth's `next`, the generated `users/[id].rs`) would otherwise cost a 307. The hook already knows the locale and the rule. The result equals what the 307 would give, one round trip earlier. One header has one meaning, unlike a body (U4). | Make every handler call `href` on its redirect: forgettable. Leave the hop: costs a request on every form. |
| U9 | **A response to a prefixed URL does not vary on `Cookie` or `Accept-Language`** because of the i18n hook. Only a response whose locale came from the query, the cookie, the header or the default gets those `Vary` values. The 307 keeps both. | The URL alone decides a prefixed page's locale. The extra `Vary` splits every shared cache by cookie, and stops the route cache from storing any localized page (§2 item 4). Another hook (sessions, CSRF) still adds `Vary: Cookie` when it needs it. | Keep `Vary` on everything: correct, never cached. |
| U10 | **The core keeps the path the client sent.** The `negotiate` hook puts `brocanth::plugin_hooks::ClientUri` (the URI before the rewrite) in the request state. The route cache keys on it when present. `brocanth explain` names it. | The cache must not serve `/fr/about` for `/en/about`. A general type keeps the cache free of `brocanth-i18n`, and any later hook that rewrites the URI (a base path, a host mapping) sets the same value. U9 must not ship without it. | Put the locale in the cache key through a `RouteRule::vary` on a pseudo-header: invents a header. Run the cache before the hook: breaks `Phase` order (ADR 10). |
| U11 | **`<html lang>` comes from the request in every project with `i18n`.** `html!` passes the layout a `lang: &str` parameter when the layout declares it, filled from `ctx.lang()`. The generated root layout declares it. `meta` keeps `Head::lang`. | A layout cannot see the request (`docs/i18n.md` §8). `html!` already fills `layout: &str` the same way (`crates/brocanth-pages/src/lib.rs:56`). A wrong `lang` hurts screen readers and search, and a page author should not have to remember it. | Set `lang` on each page's root element (today's AGENTS text): forgettable, and it is not the `<html>` element. |
| U12 | **The sitemap lists alternates.** Each `<url>` gets one `<xhtml:link rel="alternate" hreflang>` per locale, plus `x-default`, from the same `Negotiator::localized`. | The page head already lists them (`meta`), but a project with `sitemap` and no `meta` has none. Google reads either source. The data is in hand at the point that writes `<loc>`. | Rely on `meta` only: leaves a `sitemap`-only project with no `hreflang`. |
| U13 | **dp-swap layers work under a prefix.** With `localized`, `html!` fills `layout` with the prefixed value (`/fr/users`), from the locale on the context. The `Link` component takes a `&str` built by a helper, so the caller passes `routes::users::id::path(locale, 7)`; the component does not change. | The script compares `dp-layout` with `location.pathname` (`dpswap.min.js`, `sharedLayerDepth`). Both sides then hold the segment. No change to the script. | Teach the script a locale list: a second copy of the offered locales in JavaScript. |
| U14 | **No translated segments in this version.** | They double the URL surface to test, break the rule "the file path is the URL" that `AGENTS.md` teaches (`docs/llm-authoring.md`), and need a reverse map before dispatch. The search gain is small. U3 keeps one seam: every localized link goes through one emitted function. | A `[routes]` table in each catalog, checked by the build: the shape of a later version, if the owner asks (question 5). |
| U15 | **No domain strategy in this version.** The design reserves `NegotiatorConfig::hosts` (a host to a tag) and `LocaleSegment` as the one place a URL gets its locale. | No user asks for it yet. It needs an absolute URL in every cross-locale link and a `base_url` per locale in `meta` and `sitemap`. The route cache keys on the host already (`route.rs:64`). | Build it now: cost with no user (question 6). |
| U16 | **The redirect drops the query parameter that chose the locale.** `/about?locale=fr&page=2` goes to `/fr/about?page=2`. The cookie still records the choice. | One URL per page (§2 item 7). The parameter has done its work. | Keep it: a duplicate URL that a crawler can index. |
| U18 | **Analytics counts the URL the client sent** (`ClientUri`): `/fr/pricing` and `/en/pricing` are two rows. An `exclude` entry matches the route, so `/admin` keeps every locale out. No hook order. Added 2026-12-06 in phase 0; replaces "pin the order and add a locale field" (§6). | The code made the old premise false: the count runs in `after_dispatch`, after every `before_dispatch`, so it always saw the bare path, whatever the order. One row per locale needs no new column, no migration of `brocanth_analytics_views` and no dependency on `brocanth-i18n`. It matches the beacon, which counts `location.pathname` (prefixed). | A `locale` column: a schema change and a migration in a phase meant to change no API. Pin the order: changes nothing. |
| U19 | **The route cache keys on `ClientUri` because it must, today.** §2 item 4 was wrong: the store runs first on the way out (`Cache`, then `Guard`, `Identify`, `Encode`), so it never saw the i18n `Vary`. Added 2026-12-06 in phase 0. A page with no segment (i18n without `i18n-routing`, or a kept prefix) whose locale comes from the cookie or `Accept-Language` was still stored once for every locale: open item O1 (§10.1), fixed 2026-12-06 by `docs/cache.md` decision C2 (the hook declares the locale as a `Variance` input, and the cache keys on it). | The fix the doc planned (U10) fixes the prefixed case. The other case needs the store to see what the hook decides on the way out, which is a new seam in the core and an owner decision. | Fix O1 in phase 0: it is not in the accepted design. |
| U20 | **A file route keeps no segment.** A route whose last segment has a `.` (`robots.txt.rs`, `sitemap.xml.rs`, `feed.xml.rs`, `openapi.json.rs`) is not localized under `localized`; its helper keeps `path()`. `pub const LOCALIZED: bool = true;` on one is a build error. `routes!` follows the same rule. Added 2026-12-06 in phase 1. | The hook never redirects a file and never gives one a segment (`keeps_no_segment`, `negotiate.rs`). U2's "localized by default" would give `robots.txt` a helper that writes `/fr/robots.txt`, a second URL the hook does not treat as localized, and four generated pages would need an opt-out const each. | Localized by default with no exception: four opt-outs to remember, and the opt-out restates a rule the hook already applies. |
| U21 | **Localized routes with `paths` off stop the start.** `NegotiatorConfig::check` refuses a non-empty `with_localized` list when `paths` is false, with a `help:` line. Added 2026-12-06 in phase 1. | `paths` is a field a file can set. With it off, every localized helper writes `/fr/about`, which no route answers: the same class of contradiction as U7, found at start rather than as a 404 on every link. | Let it run: every link 404s. |
| U22 | **U7 checks every kept prefix, not only the setting.** A prefix from `keep_unprefixed` (a module's mount) that covers a localized page stops the start the same way. The match is segment by segment: `{id}` matches any segment, `{*rest}` the rest, so `/users/7` covers `/users/{id}`. `with_localized` adds up, so `pages!` and `routes!` tables both feed it. Added 2026-12-06 in phase 1. | The hook applies the whole list, whatever wrote each entry, so the page loses its locale either way. The segment rule is `redirects`' rule applied to the URLs a template answers. | Check only `[i18n] unprefixed`: a mount over a page would pass in silence. |
| U23 | **`routes!` refuses what it cannot mean.** `unlocalized { .. }` in a table without `localized;` is an error; `localized;` anywhere but the first line is an error; a path localized for one verb and not another is an error. `routes!`'s `LOCALIZED_TEMPLATES` are relative to the mount prefix, as its helpers are. Added 2026-12-06 in phase 1. | A line that reads as a rule and is not one is the failure the macro exists to stop (its `only:` rule). The hook decides by path, so one path has one answer for every verb. | Accept and ignore: a route table that lies. |
| U24 | **The hook learns which pages opted out.** `pages!` and `routes!` with `localized` also emit `UNLOCALIZED_TEMPLATES` (the pages that say `LOCALIZED = false`, the routes in `unlocalized { }`; files need no row). `NegotiatorConfig::with_unlocalized` hands them to the hook: a path whose route is one of them gets no redirect, and `href` leaves it alone. The more specific route wins when both lists match a path (`/users/me` over `/users/{id}`), as in the router. Added 2026-12-06 in phase 1. | The design gave the hook only `LOCALIZED_TEMPLATES` (U7). The manual check showed the gap: an opted-out `/healthz` still got a 307 to `/en/healthz`, so its helper's one URL was a redirect. Goal 2 says "the hook reads the same answer the helpers use"; this is that answer. A prefix in `unprefixed` per page would be U2's rejected option. | Redirect only paths that match a localized template: it would also stop the redirect for module routes and 404s, a behaviour change outside phase 1. |
| U25 | **The account screens keep one URL.** Each page of `auth-screens`, `auth-otp`, `auth-mfa` and `impersonate` says `pub const LOCALIZED: bool = false;` with `i18n-routing` (U2's opt-out). Their tests read a landing through `lands(path)`, which puts a page's path under the default locale (U8 rewrites `/` to `/en`) and leaves `/account/..` alone. Added 2026-12-07 in phase 3; replaces §8 test 8 with `the_account_screens_keep_one_url`. | Their cookies are scoped to `Path=/account`, which `/fr/account/..` leaves behind (§6). Their text has no translation, so a URL per locale shows one page twice, against goal 5. Built localized, their own tests failed: every `Location` they assert gained a segment, and a GET to a bare screen answered 307. No owner answer covers them; the opt-out is the mechanism question 2 accepted. | Localize them and post every form to the bare path (§6): one test per screen to rewrite, and a French URL for an English page. |
| U26 | **The switcher is a layout parameter.** `html!` fills `switch: &[(&str, String)]` with `ctx.switch()` (this page in each locale, the query kept, from `PathLocale::switch`) and `locale: Locale` with `ctx.locale()` when a layout declares them, as it fills `lang` (U11). The root layout links home with `routes::root::path(locale)` and lists the locales in `<nav aria-label="Language">` with plain `<a>`, not `<Link>`. Added 2026-12-07; decides phase 3's open point. | No page changes for it, and a page cannot forget it. dp-swap never swaps the root layer (`Math.max(1, ..)` in `sharedLayerDepth`), so a `<Link>` to the other locale would keep the old `<html lang>` and the old switcher: a full load is the correct answer. | A component each page passes in: every page and every module's page would carry the same two lines. |
| U27 | **`html!` reads `localized` off the tree's `pages!` line.** It finds the page tree's `mod.rs` (`src/pages/mod.rs`), and a `pages!(.., localized)` line that is not a comment makes each layer's `layout` value `ctx.href(prefix)` (`/fr/users`, U13). Added 2026-12-07 in phase 3. | The macro that writes the helpers and the macro that writes the layers then read one answer, and the generator owns that line. `href` leaves a path that keeps no segment alone, so a layer over an opted-out page stays bare. | A word on `html!`: one more thing a page must say, on every call. A method the core calls on every project: a change to every project with no locale. |
| U28 | **Test 7 of §8 is not generated, and test 5 checks `Accept-Language`.** A generated project has no route cache (`cache` is a key-value store; a `RouteCache` is added by hand, `docs/cache.md`), and the crate test from phase 0 (`two_locales_of_one_page_are_two_entries`) covers it. The i18n hook adds `Accept-Language` and `Cookie` to `Vary` together, so a page with no `accept-language` in `Vary` got neither from it; CSRF and flash may add `Cookie` for their own reasons (U9). Added 2026-12-07. | A generated test must pass in the project it is written into. | A route cache in every project with `cache`: a decision for `docs/cache.md`, not this design. |
| U29 | **`content` and `feed`: a list page through its helper, a post through `href`, a feed entry under the default locale.** The "All posts" and "All tags" links are `routes::posts::path(ctx.locale())` and `routes::posts::tags::path(..)`. A post's and a tag's link comes from the collection (a file name), so it keeps `href` (U6). A feed entry links to `/en/posts/..`: the feed lists the posts in the default catalog's language, so that URL is the page it describes, with no redirect (`Atom::pages_under`). Added 2026-12-07 in phase 4. | A helper where a route is fixed; `href` where the path is data. A feed is read away from the site, so a redirect there costs every reader a hop. | Every content link through a helper: the slug is data, and `BASE` already names the collection. |
| U30 | **An error page gets `locale` as a layout does.** `pages!(.., errors)` fills `locale: ctx.locale()` when `not-found.rsx` or `error.rsx` declares it, and with `i18n-routing` the generated pages link home with `routes::root::path(locale)`. Added 2026-12-07 in phase 4. | The error page's "Back to the home page" was `/`, a 307 on every 404. | A field on `Caught`: the type lives in `brocanth-errors`, which names no locale. |
| U31 | **`/api/token` keeps one URL by its own `LOCALIZED = false`, and the token pages follow U25.** With `i18n-routing`, `auth-api-tokens` writes `pub const LOCALIZED: bool = false;` in `account/tokens/index.rs`, `account/tokens/revoke.rs` and `api/token.rs`. Added 2026-12-26 when `auth-api-tokens` merged after phase 4 (`auth-api-tokens` revision 2). | The token pages are account screens: their `Path=/account` cookies and the redirect to `/account/elevate?then=/account/tokens` need the bare path (U25). A program calls `/api/token` with `Authorization`, and an HTTP client drops that header or refuses on a redirect to another path, so a 307 to `/en/api/token` breaks every client. The page's own const travels with the page: a developer who removes the route removes the rule. | `/api` in `keep_unprefixed`: a prefix rule for one route, and U22 makes the app refuse to start the day a localized page lands under `/api`. |
| U17 | **The static export writes one tree per offered locale** and a root `index.html` that links to each (question 7). The conflict with `static` goes. | The export runs each page through the hooks, so `/fr/about` renders French with no new code. The base path rewrite of ADR 4 already handles a prefix. A static host cannot negotiate, so the bare path is a plain chooser page, which is also a valid `x-default`. | Keep the conflict: a static site then has one language, as today. |

## 5. API sketches

### 5.1 Core: `brocanth::routing`

```rust
// crates/brocanth/src/routing_codegen.rs

/// The path segment a locale contributes: `fr`, `pt-BR`.
///
/// The core names no locale type. A project implements this for its own
/// `Locale` (the `i18n-routing` module writes the impl).
pub trait LocaleSegment {
    fn segment(&self) -> &str;
}

impl RouteHelper {
    /// Emit the localized form: `path(locale, ..)`, `bare(..)`,
    /// `url(base, locale, ..)`, and `LOCALIZED = true`.
    #[must_use]
    pub fn localized(self, on: bool) -> Self;
}
```

What `generate_helpers` emits for a localized `/products/{slug}`:

```rust
pub mod products {
    pub mod slug {
        pub const TEMPLATE: &str = "/products/{slug}";
        pub const LOCALIZED: bool = true;
        pub const VERBS: &[&str] = &["GET"];

        /// `/fr/products/chaise`.
        #[must_use]
        pub fn path(
            locale: impl ::brocanth::routing::LocaleSegment,
            slug: impl ::core::fmt::Display,
        ) -> ::std::string::String { /* "/" + segment + bare(slug) */ }

        /// `/products/chaise`: the `x-default`, which redirects.
        #[must_use]
        pub fn bare(slug: impl ::core::fmt::Display) -> ::std::string::String;

        #[must_use]
        pub fn url(
            base: impl ::core::fmt::Display,
            locale: impl ::brocanth::routing::LocaleSegment,
            slug: impl ::core::fmt::Display,
        ) -> ::std::string::String;
    }
}
```

```rust
// crates/brocanth/src/plugin_hooks.rs

/// The request URI before a hook rewrote it. Set by a hook that changes
/// the URI (the i18n segment); read by a hook that keys on what the client
/// asked for (the route cache). Absent when nothing rewrote it.
#[derive(Clone, Debug)]
pub struct ClientUri(pub http::Uri);
```

### 5.2 `brocanth-pages`

```rust
// src/pages/mod.rs in a project with i18n-routing
brocanth_pages::pages!("src/pages", localized);

// A page that keeps no segment, in its own file:
// src/pages/healthz.rs
pub const LOCALIZED: bool = false;
pub fn handle(_ctx: &mut Ctx) -> Result<impl IntoResponse, Error> { Ok("ok") }
```

`pages!` with `localized` also emits:

```rust
/// Every localized route template, for the start-up check (U7).
pub const LOCALIZED_TEMPLATES: &[&str] = &["/", "/about", "/products/{slug}"];
```

`brocanth_routes::routes!` gets the same rule as a group word:
`unlocalized { get "/healthz" => h; }`, and `routes! { localized; .. }` at
the top. The `routes!` path stays manual (G3: it has no module).

### 5.3 `brocanth-i18n`

```rust
impl NegotiatorConfig {
    /// The localized templates `pages!` emitted. The plugin refuses a
    /// prefix in `unprefixed` that covers one of them (U7).
    pub fn with_localized(self, templates: &'static [&'static str]) -> Self;

    /// The opted-out pages `pages!` emitted (`UNLOCALIZED_TEMPLATES`): the
    /// hook does not redirect them (U24, added in phase 1).
    pub fn with_unlocalized(self, templates: &'static [&'static str]) -> Self;
}

impl PathLocale {
    /// The same path in another locale, for a language switcher:
    /// `/about?page=2` on `fr` to `/en/about?page=2`.
    pub fn switch(&self, tag: &str, path_and_query: &str) -> String;
}
// `href` now leaves alone a path that `redirects` would not redirect (U6).
```

### 5.4 A generated project

`src/plugins/i18n/mod.rs` gains, from `i18n-routing`:

```rust
impl brocanth::routing::LocaleSegment for Locale {
    fn segment(&self) -> &str {
        brocanth_i18n::Locales::tag(*self)
    }
}
```

`src/pages/mod.rs` gains `Ctx::locale()` beside `Ctx::href`:

```rust
impl Ctx {
    /// The locale of this request: the path's, or the negotiated one.
    pub fn locale(&self) -> crate::plugins::i18n::Locale {
        crate::plugins::i18n::locale(self)
    }
}
```

A page:

```rust
// src/pages/products/[slug].rs
use crate::pages::{html, routes, views, Ctx, Error, IntoResponse, Response};

pub fn handle(ctx: &mut Ctx) -> Result<impl IntoResponse, Error> {
    let slug = ctx.require("slug")?;
    let locale = ctx.locale();
    html!(ctx, views::products::_slug_::Product {
        locale,
        back: routes::products::path(locale),
        edit: routes::products::slug::edit::path(locale, slug),
    })
}

pub async fn handle_post(ctx: &mut Ctx) -> Result<Response, Error> {
    // A bare path here would also work: U8 rewrites the Location.
    let target = routes::products::slug::path(ctx.locale(), ctx.require("slug")?);
    Ok(Response::empty(303).with_header("location", target))
}
```

```rust
// src/pages/products/[slug].rsx
pub fn Product(locale: Locale, back: String, edit: String) -> Element {
    <article>
        <a href={back}>{t::nav::products(locale)}</a>
        <a href={edit}>{t::actions::edit(locale)}</a>
    </article>
}
```

A language switcher, written by the module into the root layout:

```rust
pub fn Layout(children: Element, lang: &str, switch: &[(&str, String)]) -> Element {
    <!DOCTYPE html>
    <html lang={lang}>
        ...
        <nav>{for (tag, href) in switch { <a href={href} hreflang={tag}>{tag}</a> }}</nav>
    </html>
}
```

`switch` is the one parameter this adds to `html!`'s list after `lang`
(U11). If the owner prefers a smaller `html!`, the switcher becomes a
component that each page passes in. The open point is in phase 3's gate.

### 5.5 Configuration

No new setting. The existing ones, CLI first:

```
--i18n.default=fr
--i18n.query=lang
--i18n.cookie=lang
--i18n.remember=false
```

```toml
# config/production.toml
[i18n]
default = "fr"
available = ["en", "fr"]
unprefixed = ["/hooks"]   # non-page prefixes only; a page opts out in its file (U2)
```

`unprefixed` stays a list with no flag, as every list is without the
`config` module (`docs/i18n.md` §8). Its note changes to say it is for
routes that are not pages.

## 6. Interactions

| With | Today | After |
|---|---|---|
| **backoffice** (`admin`, `backoffice-standalone`) | `MountRole::Backoffice`, kept unprefixed by `keep_unprefixed`. The standalone 403 page sends a sign-in link with `next`. | No change. Still English. A `next` to a bare page is rewritten by U8 on the way back. |
| **auth `next`** | `next` holds a bare path. After sign-in, a 303 to it, then a 307. | U8 turns the 303 into the prefixed path. `next_path` (`crates/brocanth-auth/src/scaffold/screens.rs:455`) accepts a prefixed path already. |
| **auth cookies with `Path=/account`** | Work, because the forms post to bare paths. | Rule written in `AGENTS.md` and `docs/modules/i18n-routing.md`: a cookie scoped to a page prefix only reaches bare-path requests. A module that scopes a cookie posts its forms to the bare path. A test in the `auth-screens` + `i18n-routing` shape checks the MFA step. |
| **CSRF** | Checked on the stripped path; token cookie `Path=/`. | No change. A form may post to either path. |
| **caching** | Every response varies on cookie and header; the route cache stored localized pages under the bare path, one entry for every locale (U19). | Built in phase 0 (U9, U10). A prefixed page is stored, keyed on `ClientUri`. A test proves `/fr/about` and `/en/about` are two entries. An unprefixed localized page is keyed on the locale the hook declares (O1, fixed by `docs/cache.md` C2). |
| **conditional GET** | `Phase::Encode`, over the final body. | No change. An ETag is per URL. |
| **storage-routes, OAuth, records API** | `MountRole::Machine`, unprefixed. | No change. |
| **realtime** | Never redirected (socket or stream). | No change. |
| **gtag** | Consent path kept unprefixed. | No change. |
| **analytics** | Counts in `after_dispatch`; it saw the bare path whatever the hook order, so the locales of a page were one row. | Built in phase 0 (U18): counts the path the client sent (`ClientUri`), so one page is one row per locale. An `exclude` entry names the route. |
| **meta** | Canonical with segment, alternates, `lang`. | No change; U11 gives `lang` to projects without `meta`. |
| **sitemap, robots** | One `<loc>` per locale. | U12 adds alternates. `robots.txt` stays a file. |
| **content, feed, errors** | Read `PathLocale`. | Move to the typed helpers where they build a link to a page. A content link from Markdown keeps `ctx.href` (U6). |
| **static** | Conflict. | U17, if question 7 says yes. |
| **rsx-htmx `Link`, dp-swap** | Unprefixed `to`; layers lost. | U13. |
| **`brocanth-routes`** | No module; a project wires it by hand. | Gets `localized` and `unlocalized { }` (§5.2). |
| **i18n catalogs** | Unchanged. | Unchanged. |

## 7. How it reaches a generated project

It stays the `i18n-routing` module (`docs/modules.md`), a child of `i18n`,
off by default. Nothing ships unless the person ticks it.

What the module writes, after this design:

| Slot | Content | Change |
|---|---|---|
| `Slot::PluginsMod` chain | `.with_paths(true)`, `.keep_unprefixed(..)` per mount, `.with_localized(pages::LOCALIZED_TEMPLATES)`, `.with_unlocalized(pages::UNLOCALIZED_TEMPLATES)` (U24) | adds the last two calls |
| `src/plugins/i18n/mod.rs` | `impl LocaleSegment for Locale` | new |
| `Slot::PagesItems` | `Ctx::href`, `Ctx::locale`, the tests | adds `locale` and tests |
| `src/pages/mod.rs` | `pages!("src/pages", localized)` | new word; the generator owns this line |
| generated pages | links and redirects through `path(locale, ..)` | the `index`, `about`, `users/[id]` pages |
| root layout (rsx) | `lang`, switcher | U11 |
| `AGENTS.md` | `## One URL per locale` | rewritten: helpers first, `href` for content, the opt-out const, the cookie path rule |
| `docs/modules/i18n-routing.md` | the page | rewritten; `docs_check` keeps the generated part |

`brocanth add i18n-routing` on an existing project changes the helper
signatures. Each call to `path()` of a localized route then fails to compile
with E0061 at the call. The module's `AGENTS.md` text and the `add` output
say so, and say the fix: pass `ctx.locale()`. The compiler's list is the
migration list. `brocanth remove i18n-routing` gives the reverse errors.

Goldens: `i18n-routing.txt` is re-blessed. A new shape
`i18n-routing-full` takes `i18n-routing, meta, sitemap, rsx-htmx,
auth-screens, middleware-csrf, cache` so the interactions of §6 run in one
generated project. Both run in `mise run generated` scoped runs.

## 8. Tests with `brocanth-test`

New in `brocanth-test`:

```rust
impl<E, H> TestClient<E, H> {
    /// GET each path, collect every same-site `a[href]`, `link[href]` and
    /// `form[action]`, GET each GET target once, and fail on a target that
    /// answers 307 or 404. The message names the page and the link.
    pub fn assert_links_resolve(&self, start: &[&str]) -> &Self;
}

impl TestResponse {
    /// The `hreflang` alternates of the page, in document order.
    pub fn alternates(&self) -> Vec<(String, String)>;
}
```

`assert_links_resolve` checks behaviour, not markup: a link that forgot its
locale fails because it costs a redirect, whatever wrote it.

Tests the generated project carries (with `i18n-routing`):

1. `a_path_without_a_locale_is_sent_to_the_one_the_browser_asks_for` (exists).
2. `a_path_with_a_locale_answers_in_it` (exists).
3. `no_link_on_any_page_costs_a_redirect`: `assert_links_resolve` from
   `/en` and `/fr`.
4. `a_redirect_after_a_post_keeps_the_locale`: POST, then `location`
   starts with `/fr/`.
5. `a_localized_page_does_not_vary_on_the_cookie`.
6. `the_html_element_names_the_locale`.
7. With `cache`: `two_locales_of_one_page_are_two_cache_entries`.
8. With `auth-screens`: `the_mfa_step_works_under_a_locale`.
9. With `sitemap`: `each_url_lists_its_alternates`.

Crate tests: `routing_codegen` rows for the localized form; `pages!` rows
for the const (a `bool`, not a literal, missing); `brocanth-i18n` rows for
U6, U7, U8, U9, U16; `brocanth-cache` row for `ClientUri`.

## 9. Questions for the owner

Each with the recommendation first.

1. **Localized helpers take the locale (U3), which breaks `path()` in an
   existing project that adds `i18n-routing`.** Recommended: yes. Trade-off:
   `brocanth add i18n-routing` on a large project gives one compile error
   per link. The errors are the work list, and each fix is one argument.
2. **A page opts out with `pub const LOCALIZED: bool = false;` in its
   file (U2).** Recommended: yes, and `[i18n] unprefixed` keeps only
   non-page prefixes, checked at start (U7). Trade-off: a project that put
   a page prefix in `unprefixed` stops at start after the upgrade, with a
   `help:` line naming the page.
3. **Prefix the default locale too (U1).** Recommended: yes, as today.
   Trade-off: the home page of a one-market site is `/en`, not `/`. The
   other answer needs two helper forms and makes `/about` both a page and a
   chooser.
4. **Keep 307 for the bare-path redirect.** Recommended: yes. Trade-off:
   a 307 is not cached by browsers, so each visit to `/about` costs a
   round trip. A 301 would pin one visitor's locale for every visitor
   behind a shared cache, since the answer depends on the visitor.
5. **Translated segments (`/fr/produits`).** Recommended: not now (U14).
   Trade-off: a French URL shows English words. If yes later: a `[routes]`
   table in each catalog, checked by `build.rs` against the page tree,
   about 14 to 20 hours.
6. **One domain per locale.** Recommended: not now (U15). Trade-off: a
   site that needs `example.fr` waits for a later version, about 10 to 14
   hours.
7. **Static export of every locale (U17).** Recommended: yes, as phase 5.
   Trade-off: export time and size grow by the number of locales, and the
   bare path becomes a plain chooser page with no redirect.
8. **Rewrite a bare `Location` (U8) by default.** Recommended: yes, with no
   setting. Trade-off: a handler that wants to send a visitor to the bare
   path on purpose (to negotiate again) must use an absolute URL.
9. **Drop `Vary: Cookie, Accept-Language` on prefixed responses (U9).**
   Recommended: yes, only together with U10 in one commit. Trade-off: a
   handler whose output on a prefixed page depends on a cookie must now
   add its own `Vary: Cookie`; the i18n hook no longer adds it for it.
10. **The backoffice stays English and unprefixed.** Recommended: yes.
    Trade-off: staff who read French see an English admin. A localized
    backoffice is its own design: its labels come from models, not
    catalogs.
11. **`ctx.href(&str)` stays (U6).** Recommended: yes, documented as the
    form for a path from content. Trade-off: an author can still write
    `ctx.href("/about")`; `assert_links_resolve` does not catch it, since
    it resolves, but a review sees a string where a helper exists.

## 10. Phases

| Phase | Work | Gate | Hours |
|---|---|---|---|
| 0 (**built**, §10.1) | Fixes with no API change: U6 (`href` respects `unprefixed`), U8 (`Location`), U9 with U10 (`ClientUri` in the core, the hook sets it, the route cache keys on it), U16 (drop the query parameter), analytics (U18). `docs/i18n.md` §8 updated. | `cargo nextest run -p brocanth-i18n -p brocanth-cache -p brocanth -p brocanth-analytics` green; a new cache test fails with U9 alone and passes with U10; goldens re-blessed and read. | 7-9 |
| 1 (**built**, §10.2) | Core and macros: `LocaleSegment`, `RouteHelper::localized`, the emitted form; `pages!` `localized` word, the `LOCALIZED` const, `LOCALIZED_TEMPLATES`; `routes!` `localized` and `unlocalized { }`; U7 check in the plugin. | Codegen and macro rows green; a trybuild-style test shows E0061 for a missing locale; `clippy -D warnings` clean. | 12-16 |
| 2 (**built**, §10.3) | `brocanth-test`: `assert_links_resolve`, `alternates`. | Crate tests, including a page with a bare link that the assertion catches. | 3-4 |
| 3 (**built**, §10.4) | Generated project: the module writes the impl, `Ctx::locale`, the `localized` word, the pages through helpers; `html!` fills `lang` (U11) and the prefixed `layout` (U13); the switcher; `AGENTS.md`; tests 3 to 9 of §8; the `i18n-routing-full` shape; goldens. Decide the switcher form (layout parameter or component). | `BROCANTH_BLESS=1` goldens read line by line; scoped `mise run generated` run of `i18n-routing` and `i18n-routing-full` green; `docs_check` green. | 10-14 |
| 4 (**built**, §10.5) | Sitemap alternates (U12); `content`, `feed`, `errors` on the typed helpers. | Their crate tests and goldens; the `sitemap` + `i18n-routing` shape green. | 4-6 |
| 5 | Static export per locale (U17), only if question 7 is yes: one tree per locale, root chooser, conflict removed. | `brocanth-static` tests; a `static` + `i18n-routing` shape exports both trees and a link check passes on the files. | 6-8 |
| 6 | Docs: `docs/modules/i18n-routing.md`, `docs/i18n.md`, `docs/llm-authoring.md`, an ADR in `PLAN.md` §13, `framework-gaps.md` row, this page's status. | `docs_check`, `readme` tests green. | 2-3 |
| | Total, phases 0 to 4 and 6 | | 38-52 |
| | With phase 5 | | 44-60 |

Phase 0 ships alone: it fixes caching and the extra hops for every project
that has `i18n-routing` today, with no signature change. Phase 1 needs no
part of phase 0. Phase 3 needs 1 and 2. Phase 4 needs 1. Phase 5 needs 3.
Translated segments and domains are not phased (questions 5 and 6).

### 10.1 Phase 0 as built (2026-12-06)

What now works, in a project with `i18n-routing`:

- **U6.** `ctx.href` (`PathLocale::href`) leaves alone a path under
  `unprefixed` (the admin and every other kept route), a file, a path that
  names an offered locale already (`/en/about`, a language switcher), an
  absolute or protocol-relative URL, and `#fragment` or `?query` links.
  The hook hands a page a `PathLocale` with the configured prefixes;
  `PathLocale::with_unprefixed` sets them by hand. Built beyond the text
  of U6: the locale, URL and fragment cases. They follow the same reason
  (a content link must not get a second URL) and U8 needs the same rule.
- **U8.** The `content-language` hook rewrites a `Location` that is a bare
  path of this site, by the `href` rule. Built as: only a 3xx (a
  `201 Created` names a resource), and only a value that starts with `/`
  (a relative reference resolves against the prefixed request path).
- **U9 with U10, one commit.** `brocanth::plugin_hooks::ClientUri` is in
  the core, with `ClientUri::record` (the first rewrite wins) and
  `ClientUri::of`. The `negotiate` hook records it when it takes the
  segment off. The route cache keys path, query and host on it; a rule
  still matches, and `route:{path}` still tags, the route. A response
  whose locale came from the path gets no `Vary` from the hook. `brocanth
  explain` and the module page name both behaviours.
- **U16.** The redirect drops every `query` parameter (`?locale=`),
  whatever its value. The cookie still records a choice it made.
- **U18.** Analytics counts the client's URL (see §4).

Tests: `brocanth` (`ClientUri` record and read); `brocanth-i18n`
(`href_leaves_alone_a_path_that_keeps_no_segment`,
`a_handlers_redirect_to_a_bare_path_keeps_the_locale_with_no_extra_hop`,
`a_page_under_a_locale_does_not_vary_on_the_cookie_or_the_browser`,
`the_hook_keeps_the_uri_the_client_sent_for_a_cache`, the redirect test
for U16); `brocanth-cache` (`two_locales_of_one_page_are_two_entries`
with the real hook, and a key unit test); `brocanth-analytics`
(`a_page_under_a_locale_counts_the_url_the_visitor_saw`). The cache test
failed before the change and fails with U9 alone (the `ClientUri` record
commented out): the French request got the English page.

Gates: `cargo nextest run` of the four crates of the gate and the whole
workspace green, doctests green, clippy clean (default and
`--all-features`), goldens re-blessed and read (only the two hook
descriptions and the module digest changed), the scaffold tests of the
touched crates and the golden shapes built and green. A manual check in
a generated project with `i18n-routing`, `cache` and a `RouteCache` added
by hand: `/en/about` and `/fr/about` were two misses, then two hits with
their own text ("Welcome", "Bienvenue") and their own
`Content-Language`, and neither said `Vary`. A POST to `/fr/users/7` (the
generated page answers 303 to the bare `/users/7`) left with
`Location: /fr/users/7`, one request and no 307. `/about?locale=fr&x=1`
went to `/fr/about?x=1`. The page still says `<html lang="en">`: that is
U11, phase 3.

Open items found while building:

- **O1. A localized page with no segment shares one route-cache entry
  across locales.** In a project with `i18n` and no `i18n-routing`, or a
  GET under a kept prefix, the locale comes from the cookie or
  `Accept-Language`. The hook adds `Vary` in `Identify`, after the store
  judged the head (U19), so the route cache stores the first locale and
  serves it to all. Today the default `session_cookies` setting skips any
  request with a cookie, so only `Accept-Language` reaches it.
  *Fixed 2026-12-06* (`docs/cache.md` §2, decision C2): the core has
  `brocanth::plugin_hooks::Variance`. The `negotiate` hook declares the
  locale it chose as an input before the lookup, and the route cache
  keys on it (`@locale=fr`), so each locale is one entry, and
  `fr-CH, fr;q=0.9` shares the `fr` entry. The cache also judges the
  final `Vary` now: a header no hook declared stops the write. A test
  proved the leak before the fix. dp-swap had the same bug and has the
  same fix.
- **O2. The same order hides other late headers from the store.** The
  CSRF `mint` hook (`Guard`) adds `Vary: Cookie` and a token cookie after
  the store ran, so a page with a CSRF form can be stored with one
  visitor's token in its body. *Fixed 2026-12-06* (`docs/cache.md` §2,
  decision C1): the route cache writes its copy in `after_dispatch` and
  refuses a response that any hook marked `Cache-Control: private` or
  `no-store`; the CSRF hook marks a page that read the token. A test
  proved the leak before the fix. The fix judges `Cache-Control` only,
  not a later `Vary`; O1 was fixed after it (decision C2).

### 10.2 Phase 1 as built (2026-12-06)

What now works, for a project that opts in. No generated project opts in
yet: the `i18n-routing` module writes none of this until phase 3, so a
generated project, with or without `i18n-routing`, compiles as before
and the goldens did not change.

- **The core.** `brocanth::routing::LocaleSegment` (`segment(&self) ->
  &str`), with an impl for `&T`. `RouteHelper::localized(true)` emits
  `LOCALIZED = true`, `bare(..)` (the path with no segment),
  `path(locale, ..)` and `url(base, locale, ..)`. The root in a locale is
  `/fr`, as `PathLocale::href("/")` gives. A helper without it is byte for
  byte what it was and names no crate. The trait carries
  `#[diagnostic::on_unimplemented]`: on a route with parameters, a
  forgotten locale puts the first parameter in the locale slot, and
  rustc's own help then suggests `path(id, /* id */)`; the trait's message
  says "`u64` is not a locale: a localized route helper takes the locale
  first" and names the fix. A route parameter called `locale` keeps its
  name; the locale argument becomes `in_locale`. `bare` and `LOCALIZED`
  are reserved module names only beside a localized route.
- **`pages!("src/pages", localized)`.** Each page is localized unless its
  file says `pub const LOCALIZED: bool = false;` (a private const, or a
  value that is not a `bool` literal, is a build error with `help:`), or
  its route is a file (U20). It emits `LOCALIZED_TEMPLATES` and
  `UNLOCALIZED_TEMPLATES` (U24), and names each declared const once so a
  binary crate does not warn that it is never used.
- **`routes! { localized; .. }`** and `unlocalized { .. }`, with the
  refusals of U23. Its two lists are relative to the mount prefix.
- **The start-up check (U7, U21, U22).** `NegotiatorConfig::with_localized`
  and `with_unlocalized` (both add up, both are `serde(skip)`: code sets
  them, never a file). `check` refuses a kept prefix that covers a
  localized route, and localized routes with `paths` off.

Tests: `brocanth` (`routing_codegen` rows: the plain form unchanged, the
localized form, no parameter, a `locale` parameter, a catch-all, the
reserved name); `brocanth-pages` (expansion rows for the word, the
opt-out, a non-literal or private const, a file route, the const named
once; `tests/localized.rs` compiles a localized tree and runs it);
`brocanth-routes` (expansion rows, `tests/mount.rs` with a localized
table, and `tests/trybuild.rs`: `forgot_locale.rs` records the E0061 of a
helper with no parameter, `forgot_locale_with_a_parameter.rs` the
trait's message); `brocanth-i18n` (`tests/plugin.rs`: the start refused
with `help:` for the setting and for a mount, a prefix inside a
parameter, `paths` off, a kept prefix beside the pages that starts, an
opted-out page with no redirect and its `href`, the more specific route
winning).

The compile-fail cases use `routes!`, not `pages!`: trybuild builds each
case in its own package, where `CARGO_MANIFEST_DIR` is not this crate,
so `pages!` cannot find a page tree from there. Both macros hand their
routes to the same `generate_helpers`, and the manual check below shows
the same error through `pages!`.

Gates: `cargo fmt --check`; `mise run lint` and clippy with
`--all-features`; `mise run test` (the workspace and the doctests); the
goldens re-blessed (CLI and every scaffold binary) with no change; the
`brocanth-i18n` scaffold tests and the golden shapes built and green.

Manual check, in a generated project with `config, rsx, i18n,
i18n-routing`, changed by hand as phase 3 will: `pages!("src/pages",
localized)`, the `LocaleSegment` impl for `Locale`, both `with_*` calls
on the plugin, a `links.rs` page and a `healthz.rs` that opts out.

- The generated `users/[id].rs` (`routes::users::id::path(id)`) stopped
  the build with the trait's message and E0061 at that line. With
  `i18n::locale(ctx)` first, it built with no warning.
- `GET /fr/links` answered `/fr/about /fr/users/7 /healthz`; `/en/links`
  the same in `en`. `/fr/about` and `/fr/users/7` answered 200, no
  redirect. A POST to `/fr/users/7` answered 303 to `/fr/users/7`, built
  by the helper.
- `/healthz` answered 200 with no redirect (before U24 it got a 307 to
  `/en/healthz`). `/about` still got its 307.
- `--i18n.unprefixed=/users`, then `unprefixed = ["/api", "/about"]` in
  `config/development.toml`, stopped the start: "plugin `i18n` failed
  during `configure`: [i18n] unprefixed names "/about", which covers the
  localized route `/about` ..." and a `help:` line naming the const and
  `unlocalized { .. }`.

### 10.3 Phase 2 as built (2026-12-07)

- **`TestClient::assert_links_resolve(&self, start)`.** It asks for each
  start page (which must answer 2xx), collects every same-site `a[href]`,
  `link[href]` and the `action` of a form a browser sends with a GET, asks
  for each target once with no redirect followed, and fails on a 307 or a
  404. One panic lists every failure: "`/en` links to `/about` (a href),
  which answers 307 to `/en/about`: the link costs a redirect", then a
  `help:` line that names the route helper and `ctx.href`. It reads one
  level, and skips an absolute URL, another scheme, a fragment of the
  same page and a form that posts (a POST gets no locale redirect, §6).
- **`LinkCheck`**, the same check as a loop (`next_target`, `record`,
  `assert_resolve`). Built beyond §8: a generated project tests through
  its own `crate::app::handle`, which is `async` and is not a
  `TestClient`, so it drives the check itself (phase 3).
- **`TestResponse::alternates()`**: each `<link rel="alternate"
  hreflang>` as `(hreflang, href)`, in document order. A feed's
  `rel="alternate"` with no `hreflang` is not one.

Tests: `brocanth-test` (`links::tests` for the targets, the dedup, the
messages and a start page that redirects; `tests/links.rs` through a
served table: links with the locale pass, a bare link is caught because
it answers 307, a link to nothing is caught, the alternates in order).

Amended in phase 3: `LinkCheck` skips the `x-default` alternate, which
names the bare path on purpose (U1); `meta` writes it relative when no
base URL is set.

### 10.4 Phase 3 as built (2026-12-07)

What a project with `i18n-routing` now gets (and with `rsx`, `meta`,
`rsx-htmx`, `auth-screens`, `middleware-csrf` where it has them):

- **`pages!("src/pages", localized)`.** Each page's helper takes the
  locale first. The plugin chain adds
  `.with_localized(crate::pages::LOCALIZED_TEMPLATES)` and
  `.with_unlocalized(crate::pages::UNLOCALIZED_TEMPLATES)` (U7, U24), and
  `src/plugins/i18n/mod.rs` implements `LocaleSegment` for `Locale`.
- **`Ctx::locale()`, `Ctx::switch()`** beside `Ctx::href` (U26), and
  `PathLocale::switch(tag, path_and_query)` in `brocanth-i18n`.
- **The pages through the helpers.** `index.rsx` (and the plain
  `index.rs`) links with `routes::about::path(locale)` and
  `routes::users::id::path(locale, 7)`, through `<Link>` with `rsx-htmx`;
  `users/[id].rs` redirects with `routes::users::id::path(ctx.locale(),
  id)`; both layouts link home with `routes::root::path(locale)`.
- **`<html lang>` (U11).** In every project with `i18n`, `Ctx::lang()`
  (in `src/plugins/i18n/mod.rs`) and a root layout that declares
  `lang: &str`. With `meta` the head already carries it.
- **The switcher** in the root layout's header (U26), and **prefixed
  layers** (U13, U27).
- **The account screens keep one URL** (U25).
- **AGENTS.md** `## One URL per locale`: helpers first, `bare()`, the
  layout parameters, `href` for content, the opt-out const, the cookie
  path rule, the migration note for `brocanth add`, the link test.
- **Tests in the project** (§8): 1 and 2 as before; 3
  `no_link_on_any_page_costs_a_redirect` (`LinkCheck` from `/en`, `/fr`,
  `/en/about`, `/fr/users/7`, through the server wraps so a stylesheet
  link is served); 4 `a_redirect_after_a_post_keeps_the_locale` (with the
  CSRF token when the project has CSRF); 5
  `a_localized_page_does_not_vary_on_the_cookie` (U28); 6
  `the_html_element_names_the_locale` (with `rsx`); 8 replaced by
  `the_account_screens_keep_one_url` (with `auth-screens`). The project
  takes `brocanth-test` as a dev-dependency.
- **Shape `i18n-routing-full`** in `crates/brocanth-i18n/tests/scaffold.rs`:
  `config, rsx, rsx-htmx, i18n, i18n-routing, meta, robots, sitemap, auth,
  auth-screens, auth-mfa, auth-api-tokens, input, mail, flash, middleware,
  middleware-csrf, cache, cache-memory`.
- **`html!`** fills `lang`, `locale` and `switch`, reads a parameter
  list whose types hold parentheses, and prefixes the layers of a
  localized tree.
- **Revisions,** each with its `Upgrade::to`: core 3; `i18n`,
  `i18n-routing`, `rsx`, `rsx-htmx` 2; `auth-otp`, `auth-mfa`,
  `impersonate` 3; `auth-screens` 4 (one past the revisions the mail
  layouts gave them).

Open item found while building:

- **O3. A segment in front of a path that keeps none is still taken
  off.** `/fr/account/signin` answers the sign-in page, as `/fr/admin`
  answers the admin (true since version 1): a second URL that no link
  writes. A 308 to the bare path would close it; it is a change to the
  hook's behaviour, outside these phases.

### 10.5 Phase 4 as built (2026-12-07)

- **Sitemap alternates (U12).** `brocanth_robots::sitemap::Sitemap::alternates(path,
  [(hreflang, path)])` writes one `<xhtml:link rel="alternate" hreflang
  href>` per locale and `x-default` under the page's `<url>`, and the
  `xmlns:xhtml` namespace only when one page has any, so a sitemap with
  none is byte for byte what it was. A bad tag is
  `SitemapError::Hreflang` with `help:`. `Negotiator::alternates(path)`
  gives the list, empty for a page with one URL. The generated plugin
  lists each URL of a page with the page's alternates; its test
  `each_url_lists_its_alternates` is §8 test 9, and the app test reads
  `hreflang="fr"` in `/sitemap.xml`. `sitemap` revision 2.
- **`content`, `feed`, `errors` (U29, U30).** `content` revision 2,
  `feed` revision 2, `errors` revision 3.

Open item found in the manual check:

- **O4. A 404 page lists `hreflang` alternates and a switcher.** With
  `meta`, `/en/no-such-page` names `/fr/no-such-page` as its French
  alternate, and the switcher links to it: two links to a page that does
  not exist. A crawler ignores alternates on a 404, so no URL is lost.
  The fix is in `meta` and the switcher (no alternates on a status other
  than 200), outside these phases.
