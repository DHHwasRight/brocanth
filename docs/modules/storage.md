# `storage`

Uploads addressed by content hash, in the project's object store: a disk, S3, GCS or Postgres.

The wizard calls it: *Uploads, addressed by content hash*.

| | |
|---|---|
| Categories | **Enhancer**, Middleware |
| Wizard question | Data |
| Default | off |
| Presets | none |
| Part of | nothing |
| Conflicts | [`static`](static.md): this module needs a running server |
| Outside the runtime | no |
| Crates | `brocanth-storage`; the backend module adds its feature |
| Without it | no file storage; an upload has nowhere to go and no address to be read back from |

<!-- generated: capabilities -->
## Capabilities

Generated from the manifest; do not edit. `docs_check` compares it. After a manifest change, run `BROCANTH_BLESS=1 cargo test -p brocanth-cli --bin brocanth -- docs_check`.
An option is set at build time in `src/modules/storage.rs`. A setting is read at run time from these layers, lowest first: the default, the module file, the config file (with a `ConfigSource`), the environment, the flags.

| | |
|---|---|
| Needs | none |
| After | none |
| Provides | none |
| Requires | `ObjectStore` (an object store): the files live in the project's object store; with none chosen, a directory on this machine; providers: [`storage-fs`](storage-fs.md), [`storage-db`](storage-db.md), [`storage-s3`](storage-s3.md), [`storage-gcs`](storage-gcs.md), [`storage-azure`](storage-azure.md) |
| Uses | none |
| Adapts to | [`storage-index`](storage-index.md): each store, default and named, is wrapped by the files index, which records each put and delete |
| Contributes | `AgentsSection` `storage`: where the files live, and how code reaches them |
| Collects | none |
| Exports | none |
| Hooks | none |
| Options (build time) | none |
| Settings (run time) | `[storage]`: `root`, `secret` (secret), `token_ttl` |
<!-- end generated: capabilities -->

## What it writes

Files:

- `src/plugins/storage/mod.rs`
- `src/plugins/storage/stores.rs`, with a named store only (see below)

Slots:

- src/plugins/mod.rs (the builder chain)
- src/plugins/mod.rs (the context): `let files: &plugins::storage::FileStore = cx.extract();`
- src/plugins/mod.rs: `pub mod storage;`
- src/plugins/mod.rs (the provider list): `storage crate::plugins::storage::Files`
- config/<env>.toml: `[storage]`

## Settings

Section `[storage]`. Environment variable: `$<APP>_STORAGE__<KEY>`. Flag: `--storage.<key>`. Rename or hide a flag in `src/modules/storage.rs`.

| Key | Kind | File value | Flag | Help |
|---|---|---|---|---|
| `root` | text | `"var/uploads"` | `--storage.root` | With `storage-fs` only. Where uploads are stored. The store writes a `.gitignore` that holds `*` into it, so the ignore rule follows this setting. |
| `migrate` | bool | `true` | `--storage.migrate` | With `storage-db` only. Create the two storage tables at startup if they are absent. Development only. |
| `bucket`, `region`, `endpoint`, `path_style`, `access_key_id`, `secret_access_key`, `session_token`, `role_arn`, `role_session_name`, `role_external_id`, `role_duration`, `prefix`, `probe`, `max_object_bytes` | | | `--storage.<key>` | With `storage-s3`. See [`storage-s3`](storage-s3.md). |
| `bucket`, `credentials`, `endpoint`, `prefix`, `probe`, `max_object_bytes` | | | `--storage.<key>` | With `storage-gcs`. See [`storage-gcs`](storage-gcs.md). |
| `account`, `container`, `access_key`, `endpoint`, `prefix`, `probe`, `max_object_bytes` | | | `--storage.<key>` | With `storage-azure`. See [`storage-azure`](storage-azure.md). |
| `secret` | text | `"development only: replace before anything is uploaded in anger"` | none (secret) | Signs file tokens and keys object addresses. |
| `token_ttl` | integer | `120` | `--storage.token_ttl` | Seconds a file token lives. |

Outside development, the plugin refuses to start with the generated secret
or a secret under 32 characters. Reason: anybody who read this repository
knows the generated one, and with it can mint a token for any object.

## Where the files live

`storage` requires the `ObjectStore` Kind. Four children provide it, and a
project takes exactly one:

| Module | The files live | Every instance sees them |
|---|---|---|
| [`storage-fs`](storage-fs.md) (default) | in a directory under `root` | no: `check --deploy` warns with `deploy/storage-local` |
| [`storage-s3`](storage-s3.md) | in an S3 bucket, or one on MinIO or R2 | yes |
| [`storage-gcs`](storage-gcs.md) | in a Google Cloud Storage bucket | yes |
| [`storage-azure`](storage-azure.md) | in an Azure Blob Storage container | yes |
| [`storage-db`](storage-db.md) | in two Postgres tables on the `db` pool | yes |

With none chosen, `brocanth create` adds `storage-fs` and says so. `brocanth
add storage-s3` replaces the current backend; `brocanth remove storage-s3`
puts `storage-fs` back. A swap takes out what the old backend wrote, by
the rules of `brocanth remove`: its module file, its crate feature, and
its keys in `[storage]`. An edited module file stays, and a key you
changed stops the swap. The new backend's keys go into `[storage]`, so
the config file is the one `create` writes. A backend module writes only its module file: this module
writes the open code for the bound one into `src/plugins/storage/mod.rs`,
and every caller holds `Arc<dyn Storage>`. A project made before the Kind
keeps its backend: `storage` with `db` reads as `storage-db`. The design is
in [`docs/object-storage.md`](../object-storage.md).

## Large files

`Storage` moves a file as a stream as well as a slice. `put_stream` and
`put_stream_at` take a `ByteStream` and a limit; `open` answers the file,
or one range of it, as a stream. They keep the rules of `put` and `get`:
the type sniffed from the bytes, the first upload's filename, dedupe, and
the files index row. A job or a command that moves a large file uses
them, through the same `Arc<dyn Storage>`.

| Backend | Streams | Memory per put | Largest object |
|---|---|---|---|
| `storage-fs` | yes | about 64 KiB | 5 GiB |
| `storage-s3`, `storage-gcs`, `storage-azure` | yes | about 15 MiB (5 MiB parts, two in flight) | `max_object_bytes`, at most 5 GiB |
| `storage-db` | no: it collects the stream under its cap | the object | 256 MiB (`max_object_bytes` ceiling) |

`Storage::streams` says which. 5 GiB is one ceiling for every backend
(`MAX_STREAM_BYTES`): a stream with a content address is staged under
`incoming/` and copied to its address, and S3 copies at most 5 GiB. A
process that stops in the middle leaves a staging object or a temporary
file. A disk store removes temporary files older than a day when it
opens; for a bucket, see the lifecycle rule in its module page, and
`storage-reconcile` with [`storage-index`](storage-index.md). The upload
route ([`storage-routes`](storage-routes.md)) streams the same way.

## Named stores

A project has one default store and zero or more named ones
([`docs/object-storage.md`](../object-storage.md) §9.1):

```text
brocanth add storage-s3@public      # a named store on S3, beside the default one
brocanth remove storage-s3@public   # takes it out, and its config section
brocanth add storage-s3             # still swaps the default store
```

`create --with storage,storage-s3@public` works the same. A named binding
meets no requirement and is no second provider: `storage` beside
`storage-s3@public` alone still brings `storage-fs` as the default. The
provider enters `[modules] enabled` once, and the binding goes in
`[named_bindings]` of `brocanth.toml`.

| Rule | Reason |
|---|---|
| A name is `[a-z][a-z0-9_]{0,23}`, not `default`, not a key of `[storage]` or `[storage_routes]`, not a Rust keyword | it is a TOML table, a flag segment, a Rust field and a URL segment |
| One binding per name | the name addresses the store |
| `storage-db` backs one binding at most, default or named | its tables have fixed names |

What the project gets:

- `src/plugins/storage/stores.rs`: `NamedStores` on the context and in the
  services, one field per name, each a `NamedStore { store, tokens }`. A
  handler reads `ctx.provided::<NamedStores, _>()?.public.store`. `FileStore`
  does not change.
- `NamedStore::bucket`: the bucket under a disk, S3, GCS or Azure store,
  for a caller that writes a layout of its own
  ([`db-embedded-backup`](db-embedded-backup.md)). `None` for a store in
  Postgres, and for a cloud store with no bucket set. `stores::bucket`
  opens the same bucket from the settings, for a command that runs while
  the server is stopped.
- Settings in `[storage.<name>]`, flags `--storage.<name>.<key>`. A named
  disk store defaults to `root = "var/uploads-<name>"`. A named cloud store
  has no default bucket: with none, the start stops with a `help:` line.
  `secret` and `token_ttl` stay in `[storage]`.
- A token key per store: the one secret, with the store name in the domain
  separator. A token of one store opens nothing in another. The default
  store's key does not change.
- Two stores at one location stop the start: the same directory, or the
  same endpoint, bucket and prefix.
- A named S3 or GCS store may redirect its downloads to a signed URL,
  with `downloads` and `signed_ttl` under `[storage_routes.<name>]`
  ([`storage-routes`](storage-routes.md#named-stores)).
- `check --deploy` runs `deploy/storage-local` per store, and names a named
  store on a disk.

<!-- generated: upgrading -->
## Upgrading

Generated from the manifest's `Upgrade` declarations; do not edit. `brocanth upgrade` prints these steps for a project at an older revision, and records them in `brocanth.lock` until `brocanth upgrade --done storage@<revision>`. This module writes revision 3; revision 1 covers a project from before revisions.

- **Revision 3**: with named stores and `storage-index`, the test of two disk stores prints `!! SKIPPED` without a database.
- **Revision 2**: with named stores, `NamedStore` has a `bucket` field, and `stores::bucket` opens one from the settings.
<!-- end generated: upgrading -->

## Read more

- [brocanth-storage](../../crates/brocanth-storage/README.md)
- Source: [`crates/brocanth-storage/src/scaffold.rs`](../../crates/brocanth-storage/src/scaffold.rs)
