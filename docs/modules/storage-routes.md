# `storage-routes`

The HTTP edge of `storage`: an upload route your guard allows, a download route behind a file token.

The wizard calls it: *Upload and download routes, behind a guard and file tokens*.

| | |
|---|---|
| Categories | **Middleware** |
| Wizard question | Data |
| Default | off |
| Presets | none |
| Part of | [`storage`](storage.md), off until you tick it |
| Conflicts | [`static`](static.md): this module needs a running server |
| Outside the runtime | no |
| Crates | `brocanth-storage` (feature `routes`; `variants` with [`storage-thumbnails`](storage-thumbnails.md)) |
| Without it | no upload or download route; a handler stores and serves each file itself |

<!-- generated: capabilities -->
## Capabilities

Generated from the manifest; do not edit. `docs_check` compares it. After a manifest change, run `BROCANTH_BLESS=1 cargo test -p brocanth-cli --bin brocanth -- docs_check`.
An option is set at build time in `src/modules/storage_routes.rs`. A setting is read at run time from these layers, lowest first: the default, the module file, the config file (with a `ConfigSource`), the environment, the flags.

| | |
|---|---|
| Needs | [`middleware-csrf`](middleware-csrf.md): an upload is a form post: without the CSRF check any site posts files here with the visitor's cookies, and the routes read its field and header |
| After | [`middleware-csrf`](middleware-csrf.md), [`storage`](storage.md) |
| Provides | none |
| Requires | none |
| Uses | none |
| Adapts to | [`storage-thumbnails`](storage-thumbnails.md): `?thumb=WxH` answers in the sizes `thumb_sizes` lists; [`image`](image.md): `&fmt=` converts a thumbnail to a format `formats` lists, and `max_pixels` caps the source; [`storage-index`](storage-index.md): the plugin tells the Files tab whether `dedupe` is on, and each guard names the uploader the index records; [`storage-s3`](storage-s3.md): `downloads` and `signed_ttl`: a download may redirect to a signed URL of the bucket; [`storage-gcs`](storage-gcs.md): `downloads` and `signed_ttl`: a download may redirect to a signed URL of the bucket; [`storage-azure`](storage-azure.md): `downloads` and `signed_ttl`: a download may redirect to a SAS of the container |
| Contributes | `AgentsSection` `storage-routes`: which file routes exist, and how a file is served |
| Collects | none |
| Exports | none |
| Hooks | `answer` (Cache, required): answer POST {path}, its body streamed under max_bytes, and GET {path}/{address}; `lift` (Guard, on by default): copy an upload form's CSRF field into the header the CSRF check reads |
| Options (build time) | `path` = `"/files"`, mount, Machine: Where the routes answer: uploads at {path}, files at {path}/{address}.; `public` = `false`: Serve a file to a request with no token. Off, every download needs a token. |
| Settings (run time) | `[storage_routes]`: `max_bytes`, `upload_timeout`, `max_concurrent_uploads`, `dedupe` |
<!-- end generated: capabilities -->

## Named stores

Each named store ([`storage`](storage.md#named-stores)) gets its own routes,
at `path/<name>`: uploads at `/files/public`, files at
`/files/public/{address}`. An address is 64 hex characters, so a store name
never takes its place. The routes of the named stores answer before the
default's: the default routes would answer `POST /files/public` with a 405.

| Per store | Where |
|---|---|
| Who may upload | `may_upload_<name>` in `src/plugins/storage_routes/mod.rs`; it answers no until you change it |
| `path` | `[storage_routes.<name>] path`; empty means `path/<name>`. The name is then part of a public URL: a new name breaks links already sent |
| `public`, `max_bytes` | `[storage_routes.<name>]` |
| `downloads`, `signed_ttl` | `[storage_routes.<name>]`, written for an S3, GCS or Azure store only. `redirect` on a disk or Postgres store stops the start (D33) |

A named store that redirects runs its own start check (D34): it signs one
URL, and the start stops when the `img-src` of the security headers does
not allow that store's bucket. The `help:` line names the store's section.
`check --deploy` runs the three redirect warnings for each store, by its
`[storage_routes.<name>]` and `[storage.<name>]`.

Which settings the default store gets follows its own backend: a project
with a disk default and `storage-s3@public` writes `downloads` under
`[storage_routes.public]`, and not under `[storage_routes]`.

`upload_timeout` and `max_concurrent_uploads` are the default store's: the
named stores' uploads share the one set of slots, so the bound holds for
the whole process. Each store's upload streams under its own `max_bytes`.

The thumbnails, `dedupe` and the formats are the default store's. A
thumbnail lives in the store of its object. With [`image`](image.md),
`crate::plugins::image::src_in(ctx, "public", &key, size, format)` links a
thumbnail at the path that store's routes answer at.

## What it does

- `POST /files` takes a `multipart/form-data` form and stores its `file`
  part. It answers `303` to the form's `return_to` field with `?file=` and
  `&token=` added, or `201` with the address when there is no `return_to`.
- The upload streams. The server does not collect its body: the route
  reads it as it arrives and puts the file part in the store as a stream,
  so a file of any size up to `max_bytes` holds a bounded amount of memory
  (about 2 MiB on a disk, 15 MiB on a bucket). `max_bytes` goes up to
  5 GiB, and `[server] max_body_bytes` does not cap it. A body past
  `max_bytes` is a `413` when the route reaches that byte; nothing is
  stored.
- Put the CSRF token field before the file input in a form. The `lift`
  hook reads the fields up to the first file; a token after the file is a
  `403` with a `help:` line that says so. A fetch caller that sends the
  header has no such rule.
- At most `max_concurrent_uploads` uploads (8) run at once. The next one
  waits and reads nothing; one that waits 30 s is a `503` with
  `Retry-After`. `upload_timeout` (one hour) bounds one upload, and a body
  that sends nothing for 30 s stops before.
- `GET /files/{address}?token=` serves the file. The token comes from
  `FileStore::tokens`, which your page calls after your policy allowed the
  read. Without a valid token the answer is `403`. The file streams, one
  `Range` answers `206`, and `HEAD` reads no byte.
- With [`storage-thumbnails`](storage-thumbnails.md), `&thumb=WxH` serves a
  thumbnail in a size that `thumb_sizes` lists. Any other size is a `400`.
- With [`image`](image.md), `&fmt=webp` beside `&thumb=` converts the
  thumbnail to a format `formats` lists, and a source past `max_pixels` is
  a `413`.
- A file that is not a known image is served as an attachment of type
  `application/octet-stream`, never inline. The type the client declared
  is not repeated.
- With [`storage-s3`](storage-s3.md), [`storage-gcs`](storage-gcs.md) or
  [`storage-azure`](storage-azure.md), `downloads = "redirect"` answers a
  download with a `307` to a URL the bucket signs. See
  [Redirected downloads](#redirected-downloads).

## Redirected downloads

Off by default: `downloads = "proxy"` sends the bytes from this process.
Opt in per store when the files are large or many. Reason: a redirect needs
a private bucket, a CSP change and a key that can sign, and the proxy needs
none of them (`docs/object-storage.md` §9, D28).

With `downloads = "redirect"`:

- A `GET` with a valid token answers `307` to a URL the store signs for
  `signed_ttl` seconds (default 300, from 1 to 604800). The bucket sends
  the bytes and answers a `Range` itself.
- The URL carries the type and the disposition inside its signature. A
  sniffed PNG, JPEG, GIF or WebP goes inline as its type. Every other file
  goes as an attachment of type `application/octet-stream`, SVG and PDF
  included. A URL with an override removed has no valid signature.
- The `307` holds `Cache-Control: private, max-age=<min(token time left,
  signed_ttl / 2)>` and `Referrer-Policy: no-referrer`. The process keeps
  each signed URL for half its life, so a second page view gets the same
  URL and the browser cache works.
- `HEAD`, `&thumb=` and `&fmt=` keep proxying. A URL signed for `GET`
  refuses `HEAD`, and a thumbnail is small and already cached.
- New uploads of a non-image also store `Content-Disposition: attachment`
  on the object, so any URL that reaches it downloads.

What the bucket cannot send: `X-Content-Type-Options: nosniff` and
`Content-Security-Policy: sandbox`. The forced attachment covers them: a
browser saves an attachment and renders nothing (`docs/object-storage.md`
§9.4). Keep the bucket private: a public bucket serves every object with
its stored headers to anyone who has the address.

The start refuses a mistake before the server listens:

- On a disk or Postgres store, `redirect` fails at start with a `help:`
  line. Such a store cannot sign.
- The start signs one URL. A key that cannot sign fails there.
- With [`middleware-security-headers`](middleware-security-headers.md), a
  policy whose `img-src` does not allow the bucket's origin fails the start,
  and the `help:` line names the value:

  ```toml
  [security_headers.csp.allow]
  img-src = ["https://uploads.s3.eu-west-1.amazonaws.com"]
  ```

`check --deploy` warns about `redirect` with an `http://` endpoint, a
`signed_ttl` above 3600 seconds, and an endpoint on the site's own
registrable domain.

**Who may upload is your decision.** The module writes `may_upload` in
`src/plugins/storage_routes/mod.rs`, and it answers no. It is async, so it
can await a policy check that loads a row. Nobody can upload
until you edit it. Reason: a generated "yes" is a free disk for every
stranger, and the generator cannot know your policy.

**A plain form works with no script.** The module needs `middleware-csrf`,
and reads the check's field and header from the CSRF plugin, so it keeps no
copy of either. The CSRF check reads no multipart body. The `lift` hook runs before the check and copies the form's CSRF
field into the header that the check reads (both in `Phase::Guard`, where the check is last). The `answer` hook runs in `Phase::Cache`, after
every guard, so an upload from another site stops at the check.

## What it writes

Files:

- `src/plugins/storage_routes/mod.rs`: the settings, `may_upload`, and a
  plugin that installs `brocanth_storage::routes::FileRoutes` as two request
  hooks.
- `src/modules/storage_routes.rs`: the choices below.

Slots:

- src/plugins/mod.rs (the builder chain)
- src/plugins/mod.rs (the provider list): `storage-routes crate::plugins::storage_routes::StorageRoutes`
- src/plugins/mod.rs (the hook record): `crate::plugins::storage_routes::StorageRoutes`
- src/plugins/mod.rs: `pub mod storage_routes;`
- config/<env>.toml: `[storage_routes]`
- AGENTS.md: `## File routes`

The `storage` plugin also puts the store and the token service on the
services, where this plugin reads them at its own `configure`.

## Choices

In `src/modules/storage_routes.rs`. A choice is read at build time, not per
deployment.

| Choice | Default | What it does |
|---|---|---|
| hook `answer` | always on | Answers `POST {path}` and `GET {path}/{address}`. The module is this hook. |
| hook `lift` | on | Copies an upload form's CSRF field into the header the CSRF check reads. |
| `path` | `"/files"` | Where the routes answer. |
| `public` | `false` | Serve a file to a request with no token. |

## Settings

Section `[storage_routes]`, the plugin's instance name, not the module key. Environment variable: `$<APP>_STORAGE_ROUTES__<KEY>`. Flag: `--storage_routes.<key>`. Rename or hide a flag in `src/modules/storage_routes.rs`.

| Key | Kind | File value | Flag | Help |
|---|---|---|---|---|
| `max_bytes` | integer | `2097152` | `--storage_routes.max_bytes` | The largest file accepted, in bytes. At most 5368709120 (5 GiB). The upload streams to the store as it arrives, so a large value costs no memory, and `max_body_bytes` under [server] does not cap it. |
| `upload_timeout` | integer | `3600` | `--storage_routes.upload_timeout` | Seconds one upload may take in all. 5 GiB in an hour needs about 12 Mbit/s: raise it for larger files on slow lines. An upload that sends nothing for 30 seconds stops before. |
| `max_concurrent_uploads` | integer | `8` | `--storage_routes.max_concurrent_uploads` | Uploads in flight at once; the next one waits for a slot. Each upload to a bucket holds about 15 MiB of parts. One that waits more than 30 seconds for a slot gets 503 with Retry-After. |
| `dedupe` | bool | `false` | `--storage_routes.dedupe` | Store identical uploads once, at their content address. Off, each upload has an address of its own. On, a delete removes the file for every holder: count the references before you delete. |
| `thumb_sizes` | list | `["150x150t", "300x200", "600x600f"]` | `--storage_routes.thumb_sizes` | With [`storage-thumbnails`](storage-thumbnails.md) only. The only sizes `?thumb=` may ask for; any other is a 400. |
| `downloads` | text | `"proxy"` | `--storage_routes.downloads` | With [`storage-s3`](storage-s3.md), [`storage-gcs`](storage-gcs.md) or [`storage-azure`](storage-azure.md) only. `"proxy"` sends the bytes from this process; `"redirect"` answers 307 to a signed URL of the bucket. |
| `signed_ttl` | integer | `300` | `--storage_routes.signed_ttl` | With a bucket only. Seconds a signed URL of a redirect lives, from 1 to 604800. It cannot be revoked, so this is the leak window. |

<!-- generated: upgrading -->
## Upgrading

Generated from the manifest's `Upgrade` declarations; do not edit. `brocanth upgrade` prints these steps for a project at an older revision, and records them in `brocanth.lock` until `brocanth upgrade --done storage-routes@<revision>`. This module writes revision 3; revision 1 covers a project from before revisions.

- **Revision 3**: with a named bucket store, its redirect test builds the store with its `bucket` field.
- **Revision 2**: with `image`, the services list the variants it serves, for `image-sweep`.
- **Revision 1**: uploads stream to the store under their own body plan (D102).
  - **By hand**: delete each `server_max_body` your code sets on `RoutesConfig`: it is deprecated and no longer read. Why: the upload streams under its own body plan; `src/main.rs` now calls `.with_body_plans(..)` on the server, which `brocanth upgrade` writes into an unedited main.
<!-- end generated: upgrading -->

## Read more

- [`storage`](storage.md)
- [`storage-thumbnails`](storage-thumbnails.md)
- [brocanth-storage](../../crates/brocanth-storage/README.md)
- Source: [`crates/brocanth-storage/src/scaffold.rs`](../../crates/brocanth-storage/src/scaffold.rs), [`crates/brocanth-storage/src/routes.rs`](../../crates/brocanth-storage/src/routes.rs)
