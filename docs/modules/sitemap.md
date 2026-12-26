# `sitemap`

A sitemap.xml of every page with no parameter, served at /sitemap.xml.

The wizard calls it: *A sitemap.xml that lists every page*.

| | |
|---|---|
| Categories | **Routes** |
| Wizard question | Pages |
| Default | off |
| Presets | none |
| Part of | nothing |
| Conflicts | none |
| Outside the runtime | yes |
| Crates | `brocanth-robots` |
| Without it | no sitemap.xml; a crawler finds only the pages a link reaches |

<!-- generated: capabilities -->
## Capabilities

Generated from the manifest; do not edit. `docs_check` compares it. After a manifest change, run `BROCANTH_BLESS=1 cargo test -p brocanth-cli --bin brocanth -- docs_check`.
An option is set at build time in `src/modules/sitemap.rs`. A setting is read at run time from these layers, lowest first: the default, the module file, the config file (with a `ConfigSource`), the environment, the flags.

| | |
|---|---|
| Needs | none |
| After | [`i18n`](i18n.md) |
| Provides | none |
| Requires | none |
| Uses | `Mount` (a mounted path): every `Backoffice` mount, such as the admin, is excluded, at the path its module file mounts it |
| Adapts to | [`jt`](jt.md): the JSON page /status is excluded; [`realtime-sse`](realtime-sse.md): the event stream /realtime/events is excluded; [`static`](static.md): the note says the export publishes this file, so the base URL must be the published one; [`i18n-routing`](i18n-routing.md): each page is listed once per locale (/fr/about), never at the path that redirects, and each URL lists the page in every locale with `xhtml:link` alternates; [`meta`](meta.md): the note says to keep the base URL equal to `[meta] base_url`; [`content`](content.md): each published post and tag page is listed, with a `<lastmod>` from the post's `updated` or `date` |
| Contributes | none |
| Collects | none |
| Exports | none |
| Hooks | none |
| Options (build time) | none |
| Settings (run time) | `[sitemap]`: `base_url`, `extra`, `exclude` |
<!-- end generated: capabilities -->

## What it writes

Files:

- `src/pages/sitemap.xml.rs`
- `src/plugins/sitemap/mod.rs`

Slots:

- src/plugins/mod.rs (the builder chain)
- src/plugins/mod.rs: `pub mod sitemap;`
- src/plugins/mod.rs (the provider list): `sitemap crate::plugins::sitemap::Sitemap`
- src/pages/mod.rs (the route table test): `/sitemap.xml`
- config/<env>.toml: `[sitemap]`

The plugin renders the XML once, at startup, from the page table
(`crate::pages::handlers()`). It lists every GET page whose pattern has no
parameter and whose last segment has no dot. So `/users/{id}` and
`/robots.txt` are not listed. A new page is listed at the next build.

## Settings

Section `[sitemap]`. Environment variable: `$<APP>_SITEMAP__<KEY>`. Flag: `--sitemap.<key>`. Rename or hide a flag in `src/modules/sitemap.rs`.

| Key | Kind | File value | Flag | Help |
|---|---|---|---|---|
| `base_url` | text | `"http://localhost:3000"` | `--sitemap.base_url` | The site's address: scheme, host, and base path if any. |
| `extra` | list | `[]` | none | More paths to list, such as the pages of a route with a parameter. |
| `exclude` | list | `[]` (`/status`, `/realtime` with `jt`, `realtime-sse`) | none | Path prefixes kept out of the sitemap. With `admin`, the plugin adds the admin's `mount_at`, read from `src/modules/admin.rs`. |

Set `base_url` in production, or every `<loc>` names localhost. A base URL
that is not a full `http(s)` address stops the build with a `help:` line.

To give a page a `<lastmod>`, call `path_modified` in the plugin's
`sitemap` method. The builder accepts `2026-11-05` or a full W3C date and
time.

## With `content`

Each published post and tag page of [`content`](content.md) is listed,
with a `<lastmod>`:

| Page | `<lastmod>` |
|---|---|
| `/posts/<slug>` | the post's `updated`, else its `date` |
| `/posts/tags/<tag>` | the newest of its posts |
| `/posts`, `/posts/tags` | the newest post (tagged, for `/posts/tags`) |

The plugin's `content` method reads
`brocanth_content::Collection::dated_paths()`: the paths the static export
writes, never a draft and never a translation, whatever `[content] drafts`
shows. Each `<loc>` is `base_url` and the path; with `i18n-routing`, one
per locale. `exclude` applies to them too.

Why `updated` before `date`: `<lastmod>` is the day the page last changed,
and a crawler reads it to decide what to fetch again.

## With `robots`

The `robots` plugin writes `Sitemap: <base_url>/sitemap.xml` when its own
`sitemap` setting is unset. A closed robots.txt (`index = false`) writes no
sitemap line.

## With `static`

`export` requests `/sitemap.xml` like every GET route and writes the file
`sitemap.xml`. The export is the published site, so set `base_url` to the
published address before you publish. Under a base path, include it:
`https://user.github.io/repo`.

<!-- generated: upgrading -->
## Upgrading

Generated from the manifest's `Upgrade` declarations; do not edit. `brocanth upgrade` prints these steps for a project at an older revision, and records them in `brocanth.lock` until `brocanth upgrade --done sitemap@<revision>`. This module writes revision 2; revision 1 covers a project from before revisions.

- **Revision 2**: with `i18n-routing`, each URL lists the page in every locale as `xhtml:link` alternates.
<!-- end generated: upgrading -->

## Read more

- [robots.txt and sitemap.xml design](../robots.md)
- [brocanth-robots](../../crates/brocanth-robots/README.md)
- Source: [`crates/brocanth-robots/src/scaffold_sitemap.rs`](../../crates/brocanth-robots/src/scaffold_sitemap.rs)
