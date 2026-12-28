# `i18n-routing`

A locale segment in the path (/fr/about), a redirect from a path without one.

The wizard calls it: *One URL per language: /fr/about*.

| | |
|---|---|
| Categories | **Middleware**, Renderer |
| Wizard question | Pages |
| Default | off |
| Presets | none |
| Part of | [`i18n`](i18n.md), off until you tick it |
| Conflicts | [`static`](static.md): this module needs a running server |
| Outside the runtime | no |
| Crates | none: the hook is `brocanth-i18n`'s |
| Without it | the locale comes from the query, a cookie or Accept-Language; a search engine indexes one language |

<!-- generated: capabilities -->
## Capabilities

Generated from the manifest; do not edit. `docs_check` compares it. After a manifest change, run `BROCANTH_BLESS=1 cargo test -p brocanth-cli --bin brocanth -- docs_check`.
An option is set at build time in `src/modules/i18n_routing.rs`. A setting is read at run time from these layers, lowest first: the default, the module file, the config file (with a `ConfigSource`), the environment, the flags.

| | |
|---|---|
| Needs | none |
| After | none |
| Provides | none |
| Requires | none |
| Uses | none |
| Adapts to | [`rsx`](rsx.md): a test reads `<html lang>` on a page in each locale; [`middleware-csrf`](middleware-csrf.md): the test of a redirect after a post sends the token the CSRF hook set; [`auth-screens`](auth-screens.md): a test checks that the account screens keep one URL with no redirect |
| Contributes | `AgentsSection` `i18n-routing`: how a link keeps the locale in its path |
| Collects | none |
| Exports | none |
| Hooks | none |
| Options (build time) | none |
| Settings (run time) | none |
<!-- end generated: capabilities -->

## What it writes

Slots:

- src/plugins/mod.rs (the builder chain): `.with_paths(true)` on the
  `i18n` plugin, and `.keep_unprefixed(..)` with the path of each module
  that owns a route that is not a page: `admin`'s `mount_at`,
  `storage-routes`' `path`, and the `mount_at` of `auth-oauth` and
  `oauth-client`. A provider sends the browser back to the callback path
  registered at its console, so that path must keep no locale segment.
- config/<env>.toml: `unprefixed` in `[i18n]`
- src/pages/mod.rs: `ctx.href(path)` and the `locale_paths` tests
- AGENTS.md: `## One URL per locale`

The `i18n` hook does the work. It reads the path's first segment, takes it
off, and sets the locale, so `src/pages/about.rs` answers `/fr/about` and
`ctx.path` is `/about`. A GET to a path without a segment gets a 307 to
the locale the visitor asks for. A path under an `unprefixed` prefix, and
a path whose last segment has a `.` (`/robots.txt`), keep no segment.
A WebSocket upgrade and a request that accepts `text/event-stream` are
never redirected, wherever their route is: a socket does not follow a
redirect, and a stream has no locale. So the realtime routes need no
entry.

**Decision: a route another module owns is read from its module file.**
The registration calls `.keep_unprefixed(crate::modules::storage_routes::MODULE.path)`
and the same for `admin`'s `mount_at`. A change in
`src/modules/storage_routes.rs` reaches the hook at the next build, and a
config file cannot remove the entry. The `unprefixed` setting holds only
the project's own prefixes. See [module-config.md](../module-config.md)
§9 for the rule and the alternatives.

`ctx.href("/about")` keeps the page's locale. It leaves alone a path that
keeps no segment (an `unprefixed` prefix, a module's route, a file), a
path that names a locale already and an absolute URL. With
[`meta`](meta.md), every page lists its other locales with `hreflang`,
and its canonical URL keeps the segment.

A handler's redirect to a bare path (`303` to `/users/7`) leaves with the
locale's segment (`/fr/users/7`), so it costs no second redirect. A page
under a segment sends no `Vary: Accept-Language, Cookie`: its URL alone
names the locale, so a shared cache and the route cache store one entry
per URL. The redirect from a bare path drops the `?locale=` parameter
that chose the locale. See [i18n-urls.md](../i18n-urls.md), phase 0.

**Decision: a child of `i18n`, off by default.** It changes how that
module's hook reads the locale and needs nothing else. A site may want one
URL per page, so ticking `i18n` does not tick it.

**Decision: paths are not a setting.** The module turns them on and
removing the module turns them off, so a config file cannot leave a
project with links that point nowhere.

## Settings

It adds one key to the `[i18n]` section of [`i18n`](i18n.md):

| Key | Kind | File value | Flag | Help |
|---|---|---|---|---|
| `unprefixed` | list | `["/api"]` | none (a list) | Path prefixes that keep no locale segment and are never redirected. The routes of other modules are added in code, after this list. |

<!-- generated: upgrading -->
## Upgrading

Generated from the manifest's `Upgrade` declarations; do not edit. `brocanth upgrade` prints these steps for a project at an older revision, and records them in `brocanth.lock` until `brocanth upgrade --done i18n-routing@<revision>`. This module writes revision 3; revision 1 covers a project from before revisions.

- **Revision 3**: with `input` and `rsx`, the `/greeting` example page builds its links with `routes::greeting::with(ctx.locale(), ..)`, and a refused search param's `help:` link keeps the locale segment.
- **Revision 2**: the route helpers take the locale (`pages!(.., localized)`), `ctx.locale()` and `ctx.switch()` beside `ctx.href`, the link-check tests, and `brocanth-test` as a dev-dependency: pass `ctx.locale()` to each localized page's `path()`.
<!-- end generated: upgrading -->

## Read more

- [i18n](../i18n.md)
- [`brocanth-i18n`](../../crates/brocanth-i18n/README.md)
- Source: [`crates/brocanth-i18n/src/scaffold.rs`](../../crates/brocanth-i18n/src/scaffold.rs)
