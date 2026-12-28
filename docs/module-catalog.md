# Module catalog and roadmap

Every module `brocanth create` and `brocanth add` offer, on one page, and
what to build next. There are 96 modules. Each name links to its own page
in `docs/modules/`, which lists the files it writes and its settings.

This page is a summary. When it disagrees with a module page or the code,
the code wins: `modules::docs_check` holds the pages to the manifests, and
nothing holds this page.

## How to read the tables

- **Main category.** Each module is listed once, under its main category.
  `Also` names its other categories. See `docs/module-map.md` for what each
  category may write.
- **Default.** `yes` means a non-interactive `brocanth create my-app`
  chooses it. The wizard presets choose other sets.
- **Needs / part of.** A module that is part of another is refused without
  its parent. A module that needs another is refused without it.
- **Static-site safe.** The module has `outside_runtime`, so the `static`
  preset can take it. Every other module needs a running server, and
  `static` refuses it.

## The modules

### Middleware (27)

| Module | What it does | Also | Default | Needs / part of | Notes |
|---|---|---|---|---|---|
| [`debug`](modules/debug.md) | Development tools, refused by `check --deploy`; pick them below |  |  |  | development only |
| [`debug-toolbar`](modules/debug-toolbar.md) | A panel on each HTML page in a debug build: timing, SQL statements, hooks, settings |  |  | part of `debug`, ticked with its parent | development only; inert in a release build |
| [`debug-reload`](modules/debug-reload.md) | Each open page reloads after the server restarts, in development only |  |  | part of `debug`, ticked with its parent | development only; no route and no script outside development |
| [`analytics`](modules/analytics.md) | Page views counted on the server: no cookie, no script, no third party; rows in your Postgres |  |  | needs `db`: the views are rows in the database the `db` module opens |  |
| [`audit`](modules/audit.md) | Change history: who changed which row, when, and what; rows in your Postgres | Enhancer |  | needs `db`: the history is rows in the database the `db` module opens; `model`: it records the changes the model layer publishes |  |
| [`auth`](modules/auth.md) | Argon2id accounts and signed sessions; no provider, so no HTTP client | Enhancer |  |  |  |
| [`beacon`](modules/beacon.md) | A few lines of script that report each page view to an analytics server; no cookie |  |  |  | static-site safe |
| [`i18n`](modules/i18n.md) | Translations checked at build time; a locale per request from the query, a cookie or `Accept-Language` |  |  |  | static-site safe; every exported page is in the `default` locale |
| [`i18n-routing`](modules/i18n-routing.md) | A locale segment in the path (/fr/about), a redirect from a path without one | Renderer |  | part of `i18n`, off until you tick it | with `meta`: hreflang alternates and a canonical URL with the segment |
| [`gtag`](modules/gtag.md) | Google Analytics 4 behind a consent banner; nothing leaves before the visitor accepts |  |  |  | static-site safe |
| [`logging`](modules/logging.md) | A line per request; the core assumes no log layer |  |  |  |  |
| [`middleware`](modules/middleware.md) | Proxy headers, method override, canonical host, content types, CORS |  | yes |  |  |
| [`middleware-csrf`](modules/middleware-csrf.md) | A double-submit cookie, checked on every verb that is not a read |  |  | part of `middleware`, ticked with its parent |  |
| [`middleware-rate-limit`](modules/middleware-rate-limit.md) | A fixed window per address, session or user, per group of routes; 429 with Retry-After |  |  | part of `middleware`, off until you tick it |  |
| [`middleware-conditional-get`](modules/middleware-conditional-get.md) | A weak ETag over every page, and 304 for If-None-Match or If-Modified-Since |  |  | part of `middleware`, off until you tick it |  |
| [`middleware-compression`](modules/middleware-compression.md) | gzip and brotli per Accept-Encoding on text responses, with Vary; never a stream |  |  | part of `middleware`, off until you tick it | behind a CDN that compresses, leave it off |
| [`flash`](modules/flash.md) | One-shot messages across a redirect, in a signed cookie, drawn into the layout |  |  |  | with `rsx`: the root layout carries `<div id="flash">` |
| [`middleware-security-headers`](modules/middleware-security-headers.md) | HSTS, nosniff, a referrer policy, no framing, a CSP that runs dp-swap by hash |  | yes | part of `middleware`, ticked with its parent |  |
| [`observability`](modules/observability.md) | A request id on every request and a SIGTERM that fails /readyz first; logs, probes, metrics and traces below | Enhancer, Routes | yes |  |  |
| [`observability-logs`](modules/observability-logs.md) | A JSON line per request on stdout in production, text elsewhere; `tracing` and nothing else |  | yes | part of `observability`, ticked with its parent |  |
| [`observability-tracing`](modules/observability-tracing.md) | An OTLP span per request and per job, W3C traceparent in and out; needs a collector |  |  | part of `observability`, off until you tick it |  |
| [`policy`](modules/policy.md) | Typed predicates over an entity's columns; no ORM, no driver, no core |  |  |  |  |
| [`sessions`](modules/sessions.md) | A cookie, and a `Session` the context hands a handler |  |  |  |  |
| [`storage-routes`](modules/storage-routes.md) | Upload and download routes: uploads your guard allows, downloads behind a file token, `?thumb=WxH` |  |  | part of `storage`, off until you tick it |  |
| [`validation`](modules/validation.md) | A zod-shaped vocabulary; a handler takes Valid<T> or does not compile |  |  |  |  |
| [`webhooks-in`](modules/webhooks-in.md) | `POST /webhooks/{source}`: signature, replay window, idempotency key, then a typed handler; before the CSRF check |  |  | part of `webhooks`, ticked with its parent | with `db`: the idempotency keys are rows |
| [`backoffice`](modules/backoffice.md) | The admin as a service of its own: a second binary that serves only the admin | External |  | needs `admin`: it serves the admin from a second binary, so there is nothing to serve without it |  |

### Renderer (10)

| Module | What it does | Also | Default | Needs / part of | Notes |
|---|---|---|---|---|---|
| [`errors`](modules/errors.md) | HTML 404 and 500 pages in your layouts, the cause in a debug build, a reporter hook | Middleware |  |  | a client that does not read HTML keeps the plain answer |
| [`humanize`](modules/humanize.md) | Readable values for a page: "3 minutes ago", 1.5 MB, 2nd, 1,234; no dependency |  |  |  | with `i18n`: the request's locale and CLDR grouping |
| [`image`](modules/image.md) | Thumbnails converted on request (&fmt=webp), a pixel cap against decompression bombs, a srcset helper |  |  | needs `storage-thumbnails` | formats and sizes are allow-lists in `[storage_routes]` |
| [`jt`](modules/jt.md) | `.jt` templates compiled into the binary; a JSON answer without a struct per shape | Routes |  |  | static-site safe |
| [`meta`](modules/meta.md) | A title, a description, a canonical URL and Open Graph tags for each page | Enhancer |  |  | static-site safe; no canonical URL until `base_url` is set |
| [`rsx`](modules/rsx.md) | `.rsx` templates compiled into the binary; without it a page builds a String |  |  |  | static-site safe |
| [`rsx-htmx`](modules/rsx-htmx.md) | A click swaps what changed; the server renders from the shared layout down |  |  | part of `rsx`, ticked with its parent | static-site safe |
| [`sanitize`](modules/sanitize.md) | An allow-list HTML sanitizer and a SafeHtml type; links html5ever |  |  |  | static-site safe |
| [`pagination`](modules/pagination.md) | Offset and keyset pages, with links that keep the query; the admin and `resource` page with it too |  |  |  | static-site safe |
| [`filters`](modules/filters.md) | Typed filters and a sort from the query string, ANDed with the policy's rule in the WHERE |  |  | needs `policy`: a filter is a `Pred` over a policy entity's columns | static-site safe |

### Routes (17)

| Module | What it does | Also | Default | Needs / part of | Notes |
|---|---|---|---|---|---|
| [`notifications`](modules/notifications.md) | In-app notifications: an inbox per account at /notifications, unread count, mark read | Enhancer |  | needs `auth`, `middleware-csrf` | with `mail`: by mail too; with `realtime`: a live change |
| [`admin`](modules/admin.md) | A Django-shaped backoffice at /admin, locked until you say who may in | Enhancer |  |  |  |
| [`admin-model`](modules/admin-model.md) | The admin's rows over SeaORM, one line per entity |  |  | part of `admin`, off until you tick it; needs `model`: it reads rows through the ORM, and without `model` there is none |  |
| [`auth-oauth`](modules/auth-oauth.md) | Sign-in with GitHub, Google, Microsoft or GitLab at /oauth; links an HTTP client | Enhancer |  | part of `auth`, off until you tick it |  |
| [`auth-screens`](modules/auth-screens.md) | Sign-up, sign-in, sign-out, reset, verify and TOTP pages under /account | Enhancer |  | part of `auth`, off until you tick it | needs `rsx`, `input`, `middleware-csrf`, `mail`, `flash` |
| [`orgs`](modules/orgs.md) | Organizations: members with a role, invitations by mail, an org page under /account/orgs | Enhancer |  | needs `auth-screens`, `mail`, `db` | with `policy`: the subject carries the org; with `rls`: `#[db]` policies on the orgs tables |
| [`oauth-client`](modules/oauth-client.md) | Connect pages at /connections; tokens sealed in Postgres, refreshed once, sent as a bearer | Enhancer |  | part of `oauth`, ticked with its parent; needs `auth`: a connection belongs to a signed-in account; `db`: the tokens are rows | with `admin`: a connections tab |
| [`observability-health`](modules/observability-health.md) | /up for liveness, /readyz runs every plugin's check and fails first on SIGTERM |  | yes | part of `observability`, ticked with its parent |  |
| [`observability-metrics`](modules/observability-metrics.md) | Prometheus text on /metrics: requests by route and status, in-flight, job queues |  | yes | part of `observability`, ticked with its parent |  |
| [`openapi`](modules/openapi.md) | An OpenAPI 3.1 document derived from src/pages, served at /openapi.json | Enhancer |  |  |  |
| [`realtime-sse`](modules/realtime-sse.md) | One long response per subscriber, frames written as they are made |  |  | part of `realtime`, off until you tick it |  |
| [`realtime-websocket`](modules/realtime-websocket.md) | A duplex socket per subscriber, frames both ways |  |  | part of `realtime`, off until you tick it |  |
| [`resource`](modules/resource.md) | Typed CRUD routes over one table, with the policy in the WHERE clause |  |  |  |  |
| [`search`](modules/search.md) | Postgres full-text and trigram search: a site index, its migration, a page at /search |  |  | needs `db` and `pagination` |  |
| [`table`](modules/table.md) | Server-rendered tables: sort, filters, pages and columns in the URL, rows under the policy's rule; an example at /tables/posts | Renderer |  | needs `policy`, `rsx`, `db` | with `i18n`: the words come from the catalogs; no script needed |
| [`robots`](modules/robots.md) | A robots.txt from your settings, served at /robots.txt; closed outside production |  |  |  | static-site safe |
| [`sitemap`](modules/sitemap.md) | A sitemap.xml of every page with no parameter, served at /sitemap.xml; `robots` names it |  |  |  | static-site safe |

### Enhancer (30)

| Module | What it does | Also | Default | Needs / part of | Notes |
|---|---|---|---|---|---|
| [`admin-actions`](modules/admin-actions.md) | "Delete selected" on every admin list, with a confirmation page |  |  | part of `admin`, off until you tick it |  |
| [`attachments`](modules/attachments.md) | A file column on a model: one file or a list per record, the record's policy, purged by the sweep | Routes, Middleware |  | needs `storage-index`, `storage-routes`, `auth`, `middleware-csrf` | with `image`: variants by preset name; with `admin`: a file widget under a record; with `rls` and `policy`: the table is the `storage_index` role's alone |
| [`cache`](modules/cache.md) | A cache on an unlogged Postgres table, not Redis; without it no cache at all |  |  |  |  |
| [`cache-memory`](modules/cache-memory.md) | The cache in this process's memory, for tests and development; never in production |  |  | part of `cache`, off until you tick it | `check --deploy` refuses it |
| [`cache-redis`](modules/cache-redis.md) | The cache on Redis or Valkey instead of Postgres; one more server to run |  |  | part of `cache`, off until you tick it |  |
| [`client`](modules/client.md) | A subcommand that calls this application's own API, built from its routes |  |  | needs `input`: the client is built from what each page takes and gives, and that table is what `input` writes; `commands`: the client is a subcommand, and a project with no command line has nowhere to put one |  |
| [`commands`](modules/commands.md) | This project's own command line, `serve` plus whatever you add |  | yes |  | static-site safe |
| [`config`](modules/config.md) | Config/<env>.toml, merged; without it nothing links a TOML parser |  | yes |  | static-site safe |
| [`errors-tracking`](modules/errors-tracking.md) | Every 5xx and panic sent to Sentry or GlitchTip with its route and request id; off without a DSN | External |  | part of `errors`, off until you tick it | never sends the path, the query, a header or the body |
| [`db`](modules/db.md) | One Postgres pool and sea-query statements, read as `ctx.db()`; without it no SQL driver | Middleware, Renderer |  |  | with `commands` and no `model`: SQL migrations in migrations/ |
| [`flags`](modules/flags.md) | Feature flags: on for all, a percentage, users or groups; rows in your Postgres |  |  | needs `db`: the rules are rows in the database the `db` module opens |  |
| [`rls`](modules/rls.md) | Postgres row-level security declared in Rust; `rls make` writes the migration |  |  | needs `db` and `commands`: the policies live in the `db` database, and `rls make` runs `schema()` |  |
| [`input`](modules/input.md) | A form or a JSON body, read into a struct, with every fault at once | Renderer |  |  |  |
| [`jobs`](modules/jobs.md) | A queue in Postgres with retries and a dead letter; a worker in this process |  |  |  |  |
| [`jobs-memory`](modules/jobs-memory.md) | The queue in this process's memory; for development and tests, gone at restart |  |  | part of `jobs`, off until you tick it | `check --deploy` refuses it |
| [`mail`](modules/mail.md) | Send mail through SMTP, or to the log or a folder in development |  |  |  | with `jobs`: `deliver_later` goes on the `mail` queue |
| [`auth-lockout`](modules/auth-lockout.md) | Locks an account for minutes after too many wrong passwords |  |  | part of `auth`, off until you tick it | with `auth-screens`: sign-in counts wrong passwords |
| [`auth-otp`](modules/auth-otp.md) | Sign in with an eight-digit code mailed to the address, under /account/otp |  |  | part of `auth`, off until you tick it | needs `auth-screens`, `mail`; the mailed code stands in for the password |
| [`auth-mfa`](modules/auth-mfa.md) | Who must use a second factor, forced TOTP set-up, recovery codes, a QR code and login alerts |  |  | part of `auth`, off until you tick it | needs `auth-screens`; `[auth_mfa] require` is enrolled, staff or everyone |
| [`model`](modules/model.md) | SeaORM, validations, migrations, over the `db` pool | Middleware, Renderer |  | needs `db`: the ORM runs over the pool the `db` plugin opens, and without `db` there is none |  |
| [`realtime`](modules/realtime.md) | One write is a map lookup, not a query per subscriber. `realtime-sse` and `realtime-websocket` carry it to a browser | Middleware |  |  |  |
| [`roles`](modules/roles.md) | Roles that grant permissions, stored with the accounts, for staff and the admin |  |  | needs `superuser`: only a superuser gives a role, and `superuser` reads the signed-in member of staff |  |
| [`impersonate`](modules/impersonate.md) | Staff act as a customer, with a banner on every page, the operator on the session and an audit entry |  |  | off | needs `superuser`, `auth-screens`; with `admin`: an Impersonate tab; with `audit`: an entry per start and stop |
| [`auth-api-tokens`](modules/auth-api-tokens.md) | Personal API tokens: made at /account/tokens, shown once, kept as a digest, sent as Authorization: Bearer |  |  | part of `auth`, off until you tick it | needs `auth-screens`; with `policy`: `Bearer::gate` |
| [`storage`](modules/storage.md) | Uploads on a local disk, addressed by content hash; no object store and no S3 | Middleware |  |  |  |
| [`webhooks`](modules/webhooks.md) | Signed webhooks in both directions; pick a direction below |  |  |  |  |
| [`webhooks-out`](modules/webhooks-out.md) | Signed outgoing webhooks: endpoints and a delivery log in Postgres, retries through jobs |  |  | part of `webhooks`, off until you tick it; needs `db`: the endpoints and the log are rows; `jobs`: a delivery is a job | with `admin`: a deliveries tab |
| [`oauth`](modules/oauth.md) | An OAuth 2.0 client for third-party APIs (not sign-in); pick its parts below |  |  |  |  |
| [`oauth-client-memory`](modules/oauth-client-memory.md) | The connected accounts in this process's memory; for tests and development, gone at restart |  |  | part of `oauth`, off until you tick it; needs `oauth-client` | `check --deploy` refuses it |
| [`superuser`](modules/superuser.md) | Operator accounts that pass every admin check, and a createsuperuser command |  |  | needs `auth`: a superuser is an account with a flag, and `auth` holds the accounts |  |

### External (7)

| Module | What it does | Also | Default | Needs / part of | Notes |
|---|---|---|---|---|---|
| [`ci`](modules/ci.md) | Fmt, clippy and the tests on every push; pick the provider below |  | yes |  | static-site safe |
| [`ci-github`](modules/ci-github.md) | .github/workflows/ci.yml: fmt, clippy, tests, a Postgres service when there is a database, the image |  | yes | part of `ci`, ticked with its parent | static-site safe |
| [`ci-security`](modules/ci-security.md) | .github/workflows/security.yml: cargo audit and cargo deny on each push and each day; deny.toml |  |  | part of `ci`, off until you tick it; needs `ci-github` | static-site safe |
| [`docker`](modules/docker.md) | A cargo-chef Dockerfile: slim Debian, a user that is not root, a HEALTHCHECK on /up |  | yes |  |  |
| [`docker-kubernetes`](modules/docker-kubernetes.md) | Deploy/kubernetes.yaml: a Deployment and a Service whose probes and grace period match the drain |  |  | part of `docker`, off until you tick it; needs `observability-health`: its liveness and readiness probes are `/up` and `/readyz` |  |
| [`rsx-tailwind`](modules/rsx-tailwind.md) | A CSS build over the class names in your templates; needs node | Enhancer |  | part of `rsx`, ticked with its parent; needs `commands`: the CSS build is `brocanth css`, a subcommand, and a project with no command line has nowhere to put it | static-site safe |
| [`static`](modules/static.md) | `export` writes every GET page and every asset to dist/; no server, so no runtime modules | Enhancer |  | needs `commands`: `export` is a subcommand of this binary | static-site safe |

## How a module reaches a project

- **Settings.** A module declares each setting once. With `config`, it is
  a key in `config/<env>.toml`. Without `config`, it is a flag
  `--<section>.<key>` and an environment variable
  `$<APP>_<SECTION>__<KEY>`. Secrets get no flag. See
  `docs/module-flags.md`.
- **Rules in the manifest.** `needs`, `part_of`, `conflicts`, `adapts_to`
  and `category` are data. `create`, `add` and the chooser check them in
  one place (`create::selection`). See `docs/modules.md`.
- **The CLI stays small.** A module crate keeps its runtime behind a
  default `runtime` feature, and the CLI takes only its `scaffold` side.
  `crates/brocanth-cli/tests/lean.rs` fails when a runtime crate reaches the
  CLI. The installed CLI is 2.4 MB with `--profile dist`.
- **Writing one.** See `docs/module-authoring.md`.

## What to build next

New modules from other frameworks are ranked in
[module-candidates.md](module-candidates.md).

Ranked: first what a user hits today, then what unblocks new modules, then
the rest. Each item says where it is recorded.

### 1. Small fixes a user can hit

Done. The docs no longer say that `brocanth` has only `create` or that a
generated project skips the hook pipeline. Every test that reads a test
database variable treats an empty value as unset. `[server]
shutdown_grace_secs` has a flag and a variable in every project
(`docs/module-flags.md`, "The framework's own settings").
Every `PluginError` in generated code and in the runtime plugins has a
`help:` line, and `crates/brocanth-cli/tests/error_help.rs` holds the
rule (`docs/module-authoring.md`, the startup gate). Remains: some
library errors put the help on the same line (`. help: …`, in
`brocanth-middleware`, `brocanth-gtag` and `brocanth-i18n`), and the
test cannot see inside a wrapped error.

~~**A post's author could give the post away.**~~ Done. One field mask
covered create and update, and the generated policy let an author write
`author_id`, which a create needs. `update` decides on the row as stored,
so an update could change the owner. `Policy::writable_on_create` is now
the create mask (default: `writable`), `brocanth-resource` and the admin
check it on a create, and the generated policy and `docs/policy.md` keep
`author_id` out of `writable` (`docs/policy.md`, "Field masks").

### 2. New modules

1. ~~**`realtime-websocket`.**~~ Done: `brocanth-server` has the upgrade
   (`upgrade`) and the codec (feature `websocket`), and the module writes
   the socket loop and `GET /realtime/socket`. Open items are in
   `docs/realtime.md` §10: RFC 8441 over HTTP/2, `permessage-deflate`,
   subprotocols.
2. ~~**`pagination`.**~~ Done: one public paginator
   (offset and keyset) that the admin and `resource` use. The admin's
   `per_page` stops at a ceiling (`ModelAdmin::max_per_page`, default 100).
   A keyset cursor of the wrong type is a 400 (`brocanth_policy::Sortable`).
   A keyset page has a previous link (`before=<cursor>`, `Keyset::before`,
   `KeysetPage::before`).

### 3. Module system

1. ~~**`brocanth remove <module>`.**~~ Done. It is `add` in reverse
   (`docs/modules.md`, "Removing from a project"). An edited
   `src/modules/<key>.rs` stays, with its renames and other choices, and
   so do ejected admin screens and `migrations/`.
   Remains: a remove does not touch the database, so a table of a removed
   module stays until a migration drops it.
2. ~~**Module versions.**~~ Done. `brocanth.toml` records each module's
   version, and `brocanth check` warns on a difference
   (`check/module-version`). Remains: the version does not say *what*
   changed. An upgrade that shows a module's changes as a diff needs the
   old generator, or the old output kept in the project.
3. ~~**A `ServerWrap` slot.**~~ Done: `Slot::ServerWrap` and a generated
   `ServerWrap` trait; the first line is the outermost wrap. `observability`
   and `rsx`'s static files use it (gap 1).
4. ~~**Smaller seams.**~~ Done: `Plugin::provide_for_request` sees the
   request (gap 10), and the `rsx` branches in `create.rs` went from
   sixteen to three, the starter pages, which stay by decision (gap 11).
   Also done: `brocanth-i18n` provides the negotiated locale through
   `provide_for_request`, and a page reads it with `ctx.provided`.
5. ~~**More module crates on the harness.**~~ Done. Twenty-nine module
   crates keep their own shapes and goldens through
   `brocanth_scaffold::testing` (in `tests/scaffold.rs`), the CLI's
   goldens beside them. The last nine were `observe`, `i18n`, `policy`,
   `openapi`, `analytics`, `input`, `gtag`, `resource` and `client`.
   Their shapes cover each module's options and the modules it adapts
   to, with and without a config file. `mise run generated` builds and
   tests each of them. A new module crate starts with its own
   `tests/scaffold.rs`.
   `schema` is the exception, by decision: its shapes
   (`validation-config`, `validation-flags`) are in the CLI's goldens.
   The harness needs the CLI as a dev-dependency, and
   `brocanth-schema/tests/modularity.rs` asserts that the crate has none,
   so that `cargo tree` shows it with no dependency at all.
   The harness also showed a name clash: a crate whose tests take the CLI
   compiles every module, and `brocanth_policy::scaffold::Policy` made
   rustc print the trait `Policy` with its full path in a pinned UI test
   of `brocanth-resource`. The module struct is now `Authorisation`.
6. ~~**The gate covers generated projects.**~~ Done. `mise run generated`
   builds and tests every project of a crate test that calls
   `testing::build`, then the CLI's golden shapes, in one target
   directory; `mise run ci` runs it. The `scaffold` task reads its crate
   list from the manifests (it had left out `brocanth-analytics`). One
   test in the CLI holds every module's declared hooks to its plugin
   (`docs/module-config.md` §3.1). The gate is `mise run ci`; there is no
   GitHub CI.
7. ~~**A module reads another module.**~~ Done
   (`docs/module-config.md` §9): generated code reads
   `crate::modules::<key>::MODULE.<field>` where it uses the value, and
   never copies it into a setting. `i18n-routing` reads `storage-routes`'
   `path` and `admin`'s `mount_at`, and never redirects a socket or a
   stream. `sitemap`, `analytics` and `gtag` read `admin`'s `mount_at`
   for their exclusion, and the generated `robots` and `admin` tests
   follow a moved admin (§9, decisions 4 and 5). No library default names
   `/admin`. The route table test of `src/pages/mod.rs` reads the
   `mount_at` of `admin` and `auth-oauth` too, so a move is one edit in
   the module file (§9, decision 6). Remains: `add` does not print a
   field a newer module adds.

### 4. Admin

Done: the `brand` and `userlinks` blocks (`Views::with_brand`,
`with_userlinks`, `AdminConfig::user_label`); extra pages
(`AdminConfig::page`, `Page::hidden`, `Panel::in_nav`); per-model
JavaScript as files (`ModelAdmin::script`, `AdminConfig::script`; no
inline code, so no hash and no nonce); `brocanth admin diff`; inlines
(`ModelAdmin::inline(Inline)`: a child model's rows on the parent's
form, the child's policy per row, `docs/admin-customization.md`,
"Inlines").

What remains, from `docs/admin-customization.md`, "Open":

1. ~~A model's script does not load on a dp-swap into its screen.~~
   Done: dp-swap merges the response's `<head>` (vendored at `54049d1`),
   and the admin sets header mode, so a boosted link swaps instead of
   falling back to a full load.
2. ~~Pages under one model (Django's `ModelAdmin.get_urls`).~~ Done:
   `ModelAdmin::page` (`{base}/{model}/{key}`) and `record_page`
   (`{base}/{model}/{record}/{key}`), with the list's or the record's
   policy and the admin's layout.
3. ~~Inlines are not atomic.~~ Done: `AdminData::begin` opens an
   `AdminTransaction`; a save with inline rows commits the parent and
   every child together or rolls all of them back
   (`docs/admin-customization.md`, "One transaction for the parent and
   its children").
4. ~~A model page that awaits.~~ Done: `ModelAdmin::page_async` and
   `record_page_async` take an async render with a `PageCx`, whose
   `update` and `delete` write through the admin's checks
   (`docs/admin-customization.md`, "An async page").
5. A three-way `admin diff`: it needs the template of the version a copy
   came from.

### 5. Open questions to decide

1. **`gtag` consent log retention.** Rotate the file, or leave it to the
   deployment (`docs/gtag.md`)?
2. **`gtag` with another provider.** Reuse the banner for a self-hosted
   counter that sets cookies (`docs/gtag.md`)?
3. **CLI size below 2.4 MB.** Replacing `cargo_metadata` with a direct
   `cargo metadata` call saves about 100 KB; trimming clap's features saves
   less. Each costs some convenience.

### Done in the last rounds

For context, not to do: per-module settings with flags and config, the
manifest rules, `admin eject` (CLI and project command), `robots`,
`analytics` with `beacon`, `gtag`, `sitemap` (the base URL is
`[sitemap] base_url`; see `docs/robots.md`), SQL migrations for `db`
without `model` (`docs/migrations.md` §7; open: no checksum of an applied
file), `i18n` (with the `gtag` banner in the request's locale,
`docs/i18n.md` §7), `migrate` and `dbshell` as project
commands, and a CLI with no module runtime.

Also done: a test harness for out-of-tree modules
(`brocanth_scaffold::testing` with `brocanth_cli::testing::generate`,
gap 8), a chooser that groups modules by main category, a structured
`snippet::hooking_line` (gap 6), and `package.json` from
`Slot::NodeDependencies` (gap 9).
