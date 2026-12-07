# Object storage: one abstraction, three backends

Status: accepted (2026-11-25). Owner decision: 2026-11-24. ADR 13 in
`PLAN.md` records the reversal of the §4 cut ("no S3"). §9, named stores
and signed downloads, is built (2026-11-27): ADR 14 records it, and it
replaces D6 and D16. §10, the files index and the Files tab, is built
(2026-11-30): ADR 15 records it (D36 to D53). §11, Azure Blob Storage and
S3 session tokens, is built (2026-11-29). §12, the deferred items of §8,
is built (2026-12-02): D60 and after. §13, streaming through `Storage`
and the routes, is accepted (2026-12-05): D71 to D89.

Read first: `crates/brocanth-storage` (`storage.rs`, `local.rs`,
`postgres.rs`, `deferred.rs`, `routes.rs`), `docs/module-capabilities.md`
(Kinds, the resolver), `docs/modules/storage*.md`.

## 0. Decisions, one line each

| # | Decision | Reason |
|---|---|---|
| D1 | Two layers: `Storage` stays the content-addressed contract callers name; a new `Bucket` trait is the raw contract a backend implements. | `Storage` holds the security rules (addresses that cannot spell a path, sniffed media types, first upload owns the metadata). A backend author must not reimplement them for each cloud. |
| D2 | `ObjectStorage` implements `Storage` once, over any `Bucket`. | One copy of the address layout, the dedupe and the variant cascade for S3, GCS and a directory. |
| D3 | `LocalDisk` and `PgStorage` stay as they are and stay `Storage` backends. | No behaviour change for current projects: same files, same rows, same addresses. |
| D4 | A Kind `ObjectStore`, runtime `dyn brocanth_storage::Storage`, cardinality one. | Callers never name a backend. Two stores in one project is a bug until a project shows a need (D6). |
| D5 | Four provider modules: `storage-fs` (default), `storage-s3`, `storage-gcs`, `storage-db`. | One module per backend is what `brocanth explain`, `brocanth.toml` and `check --deploy` can see. |
| D6 | Exactly one provider per project. No named bindings in v1. **Replaced by D19 to D27 (§9).** | The routes, the tokens and the thumbnails all read one store. A second bucket (public assets) is a value the application builds itself from the same crate. |
| D7 | The resolver learns a **default provider**: a Kind with several providers may name one with `Manifest::default_for::<K>()`. A requirement with no chosen provider adds it, and says so. | The `db` rule (add the single provider) does not reach a Kind with four providers. The owner chose the filesystem as the default. |
| D8 | `brocanth add storage-s3` replaces the default provider; `brocanth remove storage-s3` puts the default back. | Swapping a backend is one command each way, and the selection never holds two stores. |
| D9 | A project recorded before the Kind existed keeps its backend: `storage` with `db` reads as `storage-db`, without `db` as `storage-fs`. | Today `storage` + `db` keeps the bytes in Postgres. An `add` must not move them to a disk in silence. |
| D10 | Client library: `object_store` 0.14 (Apache Arrow project), features `aws` and `gcp`. | One maintained crate for both clouds: streaming, ranges, listing, conditional create and signed URLs, on the tokio and reqwest 0.13 the workspace already links. See §4. |
| D11 | Backend settings stay in `[storage]`: `--storage.bucket=…`, `--storage.secret_access_key_file=…`. | One plugin file, one section. The current `[storage] root` keeps working. A swap rewrites one file. |
| D12 | Secrets have no value flag: `secret_access_key` and `credentials` are read through `_file` or `_env`. | A flag is in `ps` output and in shell history. |
| D13 | No key in the config means the platform's credential chain (AWS env, web identity, instance role; GCS ADC, workload identity). | A deployed service on EKS, ECS, GKE or Cloud Run has no key to give, and should not have one. |
| D14 | A bad config fails the start: empty `bucket` at `configure`, a missing bucket or a refused credential at the readiness check before bind. `probe = false` skips the network check. | The error comes at deploy, with a `help:` line, not at the first upload. The flag covers an offline start. |
| D15 | Metadata (media type, original name) is object metadata on S3 and GCS, a sidecar on a disk, a column in Postgres. Postgres holds no new data. | Owner rule: Postgres only for metadata, and no second database. The object carries what it needs to be served. |
| D16 | The download route keeps proxying the bytes. Signed URLs exist on the traits; the route does not redirect to one in v1. **Replaced by D28 to D34 (§9) for a store that opts in.** | The route sets `Content-Disposition`, `nosniff` and the CSP that make a hostile upload harmless. A redirect to a bucket loses them unless each URL carries response overrides; that is a design of its own. |
| D17 | Streaming is in `Bucket` (put and get). `Storage` keeps `&[u8]` and `Vec<u8>`, and gains `get_range` and `signed_url`. | The HTTP edge reads a whole multipart body under `max_body_bytes` (16 MiB) before it calls the store, so a streaming `Storage` would stream nothing today. Code that moves large files uses the `Bucket` it builds. **Replaced by D71 (§13, built 2026-12-05).** |
| D18 | Tests: one conformance suite, run on every backend. Disk always; Postgres, MinIO and fake-gcs-server when their variable is set, like the Postgres tests. | The suite is the definition of a backend. A skip is loud. |

## 1. What exists

`brocanth-storage` has one trait, `Storage`, and two backends.

| Piece | What it does |
|---|---|
| `Storage` | `put`, `put_at`, `get`, `meta`, `exists`, `delete`, `get_variant`, `put_variant`. Async, object-safe, `&self`. Bodies are slices. |
| `ObjectKey` | 32 bytes, rendered as 64 hex characters. SHA-256 or HMAC-SHA256 of the content, or random. No other value exists. |
| `LocalDisk` | `<root>/objects/ab/cd/<hex>`, a `.meta` sidecar, `<root>/variants/ab/cd/<hex>/<spec>`. Atomic writes, `fsync`, `0700`/`0600`. |
| `PgStorage` (feature `postgres`) | Two `bytea` tables, `ON CONFLICT DO NOTHING`, a cascade from object to variants, a 32 MiB default limit. |
| `Deferred` | A store set at `before_start`, for a pool that opens late. |
| routes, variants, tokens | Read `Arc<dyn Storage>` only. |

The trait already says "nothing above the trait changes when an object
store arrives". This design keeps that promise: the routes, the tokens,
the thumbnails and every generated handler keep `Arc<dyn Storage>`.

What the trait lacks for a cloud: a range read, a signed URL, and a way
to delete variants without a directory to remove. The first two are new
default methods. The third is `Bucket::list`, used by `ObjectStorage`.

## 2. The traits

### 2.1 `Bucket`: what a backend implements

A flat namespace of named objects: a directory, an S3 bucket, a GCS
bucket.

```rust
#[async_trait]
pub trait Bucket: Send + Sync + 'static {
    async fn put(&self, path: &ObjectPath, body: Body, options: PutOptions)
        -> Result<ObjectHead, StorageError>;
    async fn get(&self, path: &ObjectPath, range: Option<ByteRange>)
        -> Result<GetObject, StorageError>;      // head + a byte stream
    async fn head(&self, path: &ObjectPath) -> Result<ObjectHead, StorageError>;
    async fn delete(&self, path: &ObjectPath) -> Result<(), StorageError>; // idempotent
    async fn list(&self, prefix: &ObjectPath) -> Result<Vec<ObjectHead>, StorageError>;
    async fn signed_url(&self, method: SignedMethod, path: &ObjectPath, ttl: Duration)
        -> Result<Option<String>, StorageError>; // None: this backend cannot sign
    async fn probe(&self) -> Result<(), StorageError>; // the start-time check
}
```

- **`ObjectPath`** is validated once: segments of `[A-Za-z0-9._-]`, no
  empty, `.` or `..` segment, no leading `/`, at most 1024 bytes. A
  client-sent string is never one; `ObjectStorage` builds every path
  from hex and a `VariantSpec`. On a disk the same rule is the traversal
  defence.
- **`Body`** is bytes or a stream of chunks. `PutOptions` holds the media
  type, user metadata, `max_bytes`, and `create_only`.
- **Size limit.** The backend counts while it reads the stream and stops
  at `max_bytes` with `StorageError::TooLarge`. Nothing past the limit is
  stored.
- **`create_only`** maps to S3 `If-None-Match: *` and GCS
  `ifGenerationMatch=0`; on a disk, a link that fails on an existing
  name. It is what keeps "the first upload owns the metadata" true when
  two instances store one file at the same moment.
- **`list`** answers every object under a prefix. It is for the store's
  own bookkeeping (the variants of one object) and for code that owns a
  prefix. `Storage` still has no list: an enumeration of a
  content-addressed store is an enumeration of everything anybody
  uploaded.
- **`signed_url`** for `Get` and `Put`. A disk answers `None`.
- **Errors** are `StorageError`. A cloud error becomes `NotFound`,
  `TooLarge`, or `Backend` with a `help:` line that names the setting to
  check. The message names the operation, never the object path.

### 2.2 `Storage`: what callers name

Unchanged, plus two default methods:

```rust
async fn get_range(&self, key: &ObjectKey, range: ByteRange) -> Result<Vec<u8>, StorageError>;
async fn signed_url(&self, key: &ObjectKey, ttl: Duration) -> Result<Option<String>, StorageError>;
```

The defaults read the whole object and slice, and answer `None`.
`ObjectStorage` overrides both. A signed `Put` is not on `Storage`: the
address is the hash of the bytes, unknown before they arrive, and a
direct upload would skip the sniffing.

### 2.3 `ObjectStorage`: `Storage` over a `Bucket`

```text
objects/ab/cd/<hex>             the bytes; media type and filename as metadata
variants/ab/cd/<hex>/<spec>     a derived image
```

The layout is `LocalDisk`'s. `FsBucket` writes metadata in `LocalDisk`'s
sidecar format, so `ObjectStorage` over `FsBucket` and `LocalDisk` read
each other's files (a test proves it). `put` sniffs the type, puts with
`create_only`, and treats "already there" as success. `delete` lists and
deletes the variants first, then the object: a thumbnail of a deleted
document is still the document. `put_variant` refuses a variant of an
object that is gone, and takes it back if a delete ran during the write,
as `LocalDisk` does. `with_max_object_bytes` sets the limit (default
64 MiB).

### 2.4 Backends

| Backend | Type | Feature | Bucket ops |
|---|---|---|---|
| disk | `LocalDisk` (unchanged); `FsBucket` | none | `FsBucket`: all but signed URLs |
| Postgres | `PgStorage` (unchanged) | `postgres` | not a `Bucket`: `Storage` only |
| S3 and compatible | `CloudBucket::s3(S3Config)` | `s3` | all |
| GCS | `CloudBucket::gcs(GcsConfig)` | `gcs` | all |

S3 and GCS live in `brocanth-storage` behind features, like `postgres`
does. Reason: the generator that writes `CloudBucket::s3` lives beside
it, and a feature that is off means the code is absent (§8.2). The CLI
links the crate with no default features and none of these.

## 3. Modules and the resolver

### 3.1 The Kind

```rust
kind!(ObjectStore, group = "storage", runtime = "dyn brocanth_storage::Storage",
      gist = "an object store", One);
```

`storage` (the tokens, the secret, the `FileStore` context) declares
`requires::<ObjectStore>`. It stops declaring `uses::<PgPool>`;
`storage-db` requires `PgPool` instead.

| Module | Provides | Requires | Crate feature | Writes |
|---|---|---|---|---|
| `storage-fs` | `ObjectStore`, default | none | none | nothing; `storage` writes `LocalDisk` |
| `storage-db` | `ObjectStore` | `PgPool` | `postgres` | nothing; `storage` writes `PgStorage` |
| `storage-s3` | `ObjectStore` | none | `s3` | nothing; `storage` writes `CloudBucket::s3` |
| `storage-gcs` | `ObjectStore` | none | `gcs` | nothing; `storage` writes `CloudBucket::gcs` |

The four are children of `storage` (`part_of_but_off`), as
`cache-redis` is of `cache`; two of them in one project are refused,
because `storage` itself provides no store. The backend modules write no
file. `storage` asks
`project.provider::<ObjectStore>()` and writes the matching open code
into `src/plugins/storage/mod.rs`, with the backend's settings. Reason:
the token and secret logic is one block of a few hundred lines; four
copies of it would drift. The provider keys are this crate's own modules,
so the branch stays inside one crate (`module-capabilities.md` §9).

### 3.2 The default provider

`Manifest::default_for::<K>()` marks the module as the default provider
of `K`. Rules, enforced by a test over the registry: at most one default
per Kind, and only for a Kind of cardinality one with two or more
providers. The default is never development-only.

`resolve` adds, for a requirement nobody meets: the single deployable
provider (as for `db`), else the default, else it refuses and names each
provider. It prints `added storage-fs: storage requires ObjectStore (an
object store)`.

Requirements with a single provider resolve first. Then the defaults.
So `storage storage-db jobs` adds `db` once, for both.

### 3.3 Swapping

- `brocanth add storage-s3` in a project with `storage-fs`: a Kind with
  a default is a backend choice, so the new provider replaces the old
  one (`replaced storage-fs: storage-s3 provides ObjectStore`). Without
  that, the selection holds two stores and is refused. The old
  provider leaves as `brocanth remove` takes a module out: its module
  file goes while it holds what the generator wrote, its crate feature
  goes from `Cargo.toml`, and its keys go from `[storage]` while they
  hold the generated values. An edited module file stays, out of
  `src/modules/mod.rs`, and returns with `brocanth add <provider>`. A key
  the developer changed stops the swap, and nothing is written. The new
  provider's keys go into the `[storage]` that is already there, in the
  generated order, and a key both providers write takes the new
  comment while its comment is the generated one. No value is
  overwritten. `remove` brings the default's keys back the same way.
  Reason: after a swap the config file is the one `create` writes with
  the new provider, and no stale file, feature or setting names the old
  store.
- `brocanth remove storage-s3`: the default comes back (`added
  storage-fs`). Removing the only provider of a Kind without a default
  is still refused.
- `brocanth create <name> --with storage,storage-s3`: the requirement is met, so
  nothing is added.

### 3.4 Projects from before

`add` and `remove` read `[modules] enabled`. When it holds `storage` and
no provider of `ObjectStore`, the CLI reads `storage-db` if `db` is
there, else `storage-fs`. The generated storage file for each holds the
same open code the project already has (`storage-db` byte for byte,
`storage-fs` with one comment line changed), so the files stay where they
are.

## 4. The client library

| Option | For | Against |
|---|---|---|
| **`object_store` 0.14** (Apache Arrow, MIT/Apache-2.0) | S3, GCS, Azure, local in one crate. Streaming put (multipart) and get, ranges, list, `PutMode::Create`, a `Signer` for S3 and GCS. Credential chains for both clouds. tokio and reqwest 0.13, which the workspace already links; `aws-lc-rs` is already in the lock. Used by DataFusion, Polars, delta-rs; released monthly. | None that counts. (v1 said a signed URL could carry no response headers. 0.14.2 signs response overrides on S3 and GCS: §9.2.) |
| `aws-sdk-s3` + `google-cloud-storage` | Official. | Two SDKs, two HTTP stacks, two credential systems. `aws-sdk-s3` alone is the largest dependency tree on crates.io (smithy runtime, its own hyper client). The Google crate moved to gRPC. |
| `rust-s3` | Small. | S3 only; a second crate for GCS anyway. |
| `opendal` | Many services. | A larger abstraction of its own over ours; more surface than the four calls we need. |

`object_store` it is. Features `aws` and `gcp` only, no default features
(no `fs`: `FsBucket` keeps `LocalDisk`'s discipline: `fsync`, `0600`,
the sidecar).

## 5. Configuration

All in `[storage]`. `secret` and `token_ttl` stay as they are.

| Backend | Setting | Default | Note |
|---|---|---|---|
| fs | `root` | `var/uploads` | unchanged |
| db | `migrate` | `true` | unchanged |
| s3 | `bucket` | `uploads` | empty fails at `configure`; a missing bucket fails the start check |
| s3 | `region` | `us-east-1` | R2: `auto` |
| s3 | `endpoint` | empty (AWS) | MinIO, R2: the URL. `http://` allows plain HTTP |
| s3 | `path_style` | `true` | `false` for virtual-hosted style |
| s3 | `access_key_id` | empty | empty: the AWS credential chain |
| s3 | `secret_access_key` | empty | secret: `_file` or `_env` only |
| s3 | `session_token` | empty | temporary credentials (STS), with the key and the secret; secret: `_file` or `_env` only (D36) |
| gcs | `bucket` | `uploads` | as for S3 |
| gcs | `credentials` | empty | service-account JSON; secret: `_file` or `_env` only. Empty: ADC |
| gcs | `endpoint` | empty | an emulator's URL (fake-gcs-server) |
| azure | `account` | empty | no default: empty stops the start at the readiness check (D40) |
| azure | `container` | `uploads` | empty fails at `configure`; a missing container fails the start check |
| azure | `access_key` | empty | the account key; secret: `_file` or `_env` only. Empty: the Azure credential chain |
| azure | `endpoint` | empty | the account's URL for an emulator (Azurite: `http://127.0.0.1:10000/devstoreaccount1`) |
| s3, gcs, azure | `prefix` | empty | a folder inside the bucket, so two applications share one |
| s3, gcs, azure | `probe` | `true` | `false` skips the start-time bucket check |
| s3, gcs, azure | `max_object_bytes` | 67108864 | `ObjectStorage`'s limit |

The start check (D14) lists one object under the prefix. The answers
map so:

| Answer | Error |
|---|---|
| no such bucket | `[storage] bucket "x" does not exist` / `help: create it, or set --storage.bucket` |
| 401, 403 | `[storage] the credentials cannot read bucket "x"` / `help: check access_key_id and secret_access_key_file (or the role's policy)` |
| connect error | `[storage] cannot reach <endpoint>` / `help: check --storage.endpoint, or set --storage.probe=false to start offline` |

`brocanth check --deploy` keeps its rule for `storage-fs`: one machine's
disk, said as a warning.

## 6. Interactions

- **`storage-routes`.** Unchanged. It reads `Arc<dyn Storage>` and the
  token service. Downloads proxy the bytes (D16). The upload limit stays
  `max_bytes`, under the server's `max_body_bytes`, and the backend's own
  limit is the backstop.
- **Thumbnails and `image`.** Variants are stored through
  `Storage::put_variant`, so on S3 they live in the same bucket under
  `variants/`. Delete removes them first. Nothing changes for a caller.
- **`static`.** `static` conflicts with `storage` (it needs a server) and
  still does. An export that copies assets to a bucket is a later use of
  `Bucket`, not a v1 feature.
- **Backoffice.** The Files tab is still blocked on an index
  (`docs/backoffice.md` §4). `Bucket::list` is not the index: it lists
  addresses, not records, and holds no owner. An index is a Postgres
  table of metadata, which is in the owner's rule; it is deferred.
- **Embedded Postgres.** The default (`storage-fs`) fits the single
  binary: Postgres in the process, files beside it. `storage-db` stays
  for a deployment that wants one thing to back up.

## 7. Testing

| Suite | Backends | Runs when |
|---|---|---|
| `Storage` conformance (put, dedupe, first-owner metadata, get, range, meta, exists, delete cascade, variants, limit, signed URL shape) | `LocalDisk`, `ObjectStorage<FsBucket>`, `PgStorage`, `ObjectStorage<S3>`, `ObjectStorage<GCS>`, `ObjectStorage<Azure>` | disk always; others with their variable |
| `Bucket` conformance (put, streaming put, limit, create-only, get, range, head, metadata, delete, list, signed get and put) | `FsBucket`, S3, GCS, Azure | as above |
| cross-read | `LocalDisk` and `ObjectStorage<FsBucket>` on one root | always |

Variables: `BROCANTH_STORAGE_TEST_S3`
(`http://key:secret@host:port/bucket`; the bucket must exist) and
`BROCANTH_STORAGE_TEST_GCS` (`http://host:port/bucket`; the run makes the
bucket on the emulator) and `BROCANTH_STORAGE_TEST_AZURE`
(`http://account:key@host:port/container`, the key percent-encoded; the
run makes the container on the emulator). Each run works under a prefix of its own, so
parallel runs share a bucket and delete only what they wrote. A skip
prints a banner past libtest's capture, as the Postgres tests do. The S3
and GCS runs also check the start probe: a missing bucket, a wrong secret
and an unreachable server each fail with a `help:` line.

Images, pinned by digest:
`pgsty/minio:RELEASE.2026-08-04T00-00-00Z` (a community build of MinIO;
the `minio/minio` images are no longer published) and
`tustvold/fake-gcs-server` (the fork the `object_store` project tests
against: upstream `fsouza/fake-gcs-server`, 1.52.2 and the 2026-08 build,
sends an XML-API PUT to its JSON upload handler). CI starts both with
`docker run` in the `database` job: a service container cannot pass the
arguments both need (`server /data`, `-scheme http`).

What the emulator cannot show, and so only S3 proves: a create-only put
refused on a taken path (the emulator ignores `ifGenerationMatch=0`), and
an upload in parts (it has no XML multipart API). Real GCS has both.
§10.3 says what Azurite cannot show.

## 8. Deferred

Built since v1: named stores and the signed redirect (§9), the files
index and the Files tab (§10), Azure and S3 session tokens (§11), a
signed URL on Azure and so the redirect (§12.1), an S3 role assumed from
a key (§12.2), the files index extras: a sweep for uploads no record
uses, a change of owner, and a total in the Files tab (§12.3), and
streaming through `Storage`, ranged downloads and the streamed upload
route (§13, built 2026-12-05).

Nothing from v1 is deferred now. What §13 left out on purpose is in its
non-goals (§13.1): resumable uploads, streamed thumbnails, Postgres
streaming, multi-range answers, and a scaffold for an application's own
streamed route.

Accepted (2026-12-06): image variants, for stored images and `assets/`
images: presets, AVIF, EXIF orientation, a render revision, a sweep.
`docs/image-variants.md`, D107 on; its §13 says which phases are built.

## 9. Named stores and signed downloads

Status: accepted and built (2026-11-27). The owner took every
recommended answer in §9.7. It reverses D6 and D16 (ADR 14 in `PLAN.md`).
§0 to §8 stay as the record of v1. All five phases are done (§9.6).

Two items from §8:

1. Named bindings: two or more stores in one project, for example private
   uploads on S3 and public assets on a disk or in a second bucket.
2. A download route that redirects to a signed URL, with response
   overrides for `Content-Disposition` and the media type.

### 9.0 Decisions, one line each

| # | Decision | Reason |
|---|---|---|
| D19 | A project has one **default** store and zero or more **named** stores. `ObjectStore` keeps cardinality one for the default. Replaces D6. | D6 blocked a second store because the routes, the tokens and the thumbnails read one store. D25 to D27 give each of them one store per binding. The default path stays the path D6 describes. |
| D20 | A Kind accepts names when `kind!` says `named`. Only `ObjectStore` does. A named binding never meets a `requires`, never counts in the two-provider conflict, and goes in `brocanth.toml` under `[named_bindings]`. | `explain`, `check --deploy` and the feature merge must see each store, so the resolver records it. No other Kind needs names, so this is not a general "many" cardinality. |
| D21 | CLI: `brocanth add storage-s3@public`, `brocanth remove storage-s3@public`, `create --with storage,storage-s3@public`. `add storage-s3` without `@` still swaps the default (D8 unchanged). | One command each way, as for the default. The provider module enters `[modules] enabled` once, so its crate feature (`s3`, `gcs`, `postgres`) is merged as today. |
| D22 | A name matches `[a-z][a-z0-9_]{0,23}`. It is not `default` and not a key of `[storage]` or `[storage_routes]`. One binding per name. `storage-db` backs at most one binding. | The name is a TOML table, a flag segment, a Rust field and a URL segment. A name equal to a setting key would make one TOML key mean two things. `storage-db` has fixed table names, so two bindings would share rows. |
| D23 | The default store keeps `[storage]`. A named store reads `[storage.<name>]` and `--storage.<name>.<key>=…`. `secret` and `token_ttl` stay in `[storage]` only. | The config layer and the flag parser already take nested tables (`brocanth-config` `given_layer`, `brocanth-scaffold` `config_section`). One plugin file and one section, as D11 wants. |
| D24 | Two stores whose locations overlap fail the start: the same disk root, or the same endpoint, bucket and prefix. A named cloud store has no default bucket. | Two bindings on one location delete each other's variants and objects. A shared default (`uploads`) would make that the zero-config case. |
| D25 | Code: `FileStore` (the default) does not change. A project with names also gets `NamedStores` on the context and in the services, with one typed field per name, each `{ store, tokens }`. | A typo in a store name fails at compile time. A one-store project keeps the same files. `Services` is keyed by type, so a second `Arc<dyn Storage>` cannot go in beside the first. |
| D26 | A named store's token key derives from `[storage] secret` with the store name in the domain separator. The default store's derivation does not change. | A token then opens one address in one store. The token format does not change, so tokens minted before stay valid, and so do the goldens. |
| D27 | `storage-routes` serves the default store at `path` and each named store at `path/<name>`, with `[storage_routes.<name>]` for `path`, `public`, `max_bytes` and `downloads`. Each store has its own upload guard function. Thumbnails and variants live in the store of their object. | An address is 64 hex characters, so `path/<name>` cannot collide with `path/<address>`. A public assets store and a private uploads store need different `public` and guard answers. |
| D28 | A signed redirect is opt-in per store: `downloads = "proxy"` (default) or `"redirect"`. Replaces D16 for a store that opts in. | A redirect needs a private bucket, a CSP change and a key that can sign. Proxy needs none of them and stays the safe default. |
| D29 | What a redirect carries: a sniffed `image/png`, `image/jpeg`, `image/gif` or `image/webp` goes inline, with `response-content-type` set to the sniffed type. Every other object goes with `response-content-disposition: attachment; filename…` and `response-content-type: application/octet-stream`. The overrides are inside the signature. | D16's reason was that a redirect loses the headers that make a hostile upload harmless. `object_store` 0.14.2 signs response overrides (§9.2), and the bearer cannot remove them, because the signature then fails. §9.4 says what is lost and why the rule covers it. |
| D30 | `HEAD`, thumbnails and a request with `&fmt=` keep proxying. | A URL signed for `GET` refuses `HEAD`, and `meta` answers it locally at no cost. A thumbnail is small, derived by this process and already cached. |
| D31 | `Storage::signed_url` applies the D29 rule every time. A cloud `put` of an object that is not a safe image also stores `Content-Disposition: attachment` on the object. | Defence in depth: any URL that reaches the object, with overrides or not, downloads and does not render. Today `signed_url` hands out a URL to an object whose stored type can be `text/html`, because `ContentType::resolve` keeps a declared type that is not an image. |
| D32 | `signed_ttl`: default 300 s, from 1 s to 7 days. The redirect is `307`, with `Cache-Control: private, max-age=<min(token time left, signed_ttl / 2)>` and `Referrer-Policy: no-referrer`. | A browser must not keep a redirect past the life of its target. The signed URL is a bearer credential that cannot be revoked, like a file token, so its TTL is the leak window. |
| D33 | A disk or Postgres store cannot sign. `downloads = "redirect"` on one fails `configure` with a `help:` line. | The backend is fixed at build time, so the setting is a mistake, not a fallback. A silent proxy would hide it until production. |
| D34 | The start check of a redirecting store signs one URL. With `middleware-security-headers`, the start fails when `img-src` does not hold the bucket origin, and the `help:` line names the value to add. | Otherwise the first image fails in the browser. A GCS store with no key signs through the IAM `signBlob` call, and the start check finds a missing permission there. |
| D35 | The `object_store` requirement becomes `0.14.2`. | `Signer::signed_url_opts` and `SignedUrlOptions` are in 0.14.2 (§9.2). The current requirement `0.14` allows an earlier release that this design did not check. |

### 9.1 Named stores

**Declaration.** A named binding is a provider module and a name:

```text
brocanth add storage-s3@public      # adds the binding; storage-s3 enters [modules] once
brocanth remove storage-s3@public   # removes the binding, its config section, and the
                                    # module when no other binding uses it
brocanth add storage-s3             # unchanged: swaps the default (D8)
```

`brocanth.toml` keeps `[bindings]` for the default and adds one table:

```toml
[bindings]
ObjectStore = { provider = "storage-fs", why = "storage requires ObjectStore" }

[named_bindings]
ObjectStore = { public = "storage-s3", archive = "storage-gcs" }
```

The resolver rule: the provider in `[bindings]` is the default. Each other
provider of `ObjectStore` in `[modules] enabled` must appear in
`[named_bindings]`, or it is the two-provider conflict of today.
`Project` gains `named::<K>()`, a list of name and provider. A project
without `[named_bindings]` resolves as before.

Rejected: the module added twice, as two instances. A module is a crate
feature, a set of files and Slot lines. Instances would need every Slot
and every file path to know an instance name, for one Kind.

**Config.**

```toml
[storage]
root = "var/uploads"          # the default store, unchanged
secret = "…"
token_ttl = 120

[storage.public]
bucket = "assets"
region = "eu-west-1"
secret_access_key_file = "/run/secrets/assets-key"
```

A named disk store defaults to `root = "var/uploads-<name>"`. A named
cloud store has no default bucket (D24). `remove` takes the section out of
`config/<env>.toml` when it holds the generated values, and stops on an
edited section, as it does for a module today.

**Generated code.** `src/plugins/storage/mod.rs` stays byte for byte the
same for a one-store project. With names, the generator adds
`src/plugins/storage/stores.rs` and the lines in `mod.rs` that open it:

```rust
pub struct NamedStores {
    pub public: NamedStore,   // one field per name
}
pub struct NamedStore {
    pub store: Arc<dyn Storage>,
    pub tokens: FileTokens,
}
```

A handler reads `ctx.provided::<NamedStores, _>()?.public.store`.

**Library.** `FileTokenKey::from_secret_for(secret, name)` (D26). A
`StoreName` type holds the name rule (D22). `FileRoutes` does not change:
`storage-routes` builds one `FileRoutes` per store, each with its own
store, tokens, path and guard.

**The reserved words** (`named::RESERVED`): `default`, and every key of
`[storage]` and `[storage_routes]`, of every backend, with the `_file` and
`_env` forms of a secret. A test in `scaffold.rs` reads each backend's
settings and fails on a key the list lacks. **Reason:** the list missed
`session_token` and the Azure keys once (2026-12-05). The list stays a
constant, not derived: `StoreName` runs without the `scaffold` feature,
which holds the settings.

**Who sees it.**

- `brocanth explain`: `ObjectStore <- storage-fs (default)` and
  `ObjectStore[public] <- storage-s3`.
- `check --deploy`: `deploy/storage-local` runs per store and names it.
- `image`: `src()` and `srcset()` stay for the default store. A named
  store gets `src_in(ctx, "public", …)` in phase 4.
- Backoffice: the Files tab is still blocked on an index (§6). When it
  arrives, it shows one store per tab, so RBAC can grant each one.

### 9.2 What `object_store` 0.14.2 signs

Read in `object_store-0.14.2`, the version in `Cargo.lock`:

| Fact | Evidence |
|---|---|
| `SignedUrlOptions` holds `extra_query` (signed query pairs) and `signed_headers`. | `src/signer.rs:47-58` |
| `Signer::signed_url_opts` exists. The default answers `NotSupported` for options that are not empty, so a backend never drops an override in silence. | `src/signer.rs:115-130` |
| S3 implements it. Only names that start with `x-amz-` are refused. | `src/aws/mod.rs:189-203`, `src/util.rs:356-390` |
| S3 appends the extra pairs before it computes the canonical query, so they are signed. | `src/aws/credential.rs:327` |
| The crate's own S3 test signs a GET with `response-content-disposition` and checks that the server echoes it. | `src/aws/mod.rs:1077-1117` |
| GCS implements it (V4). Only `x-goog-` names are refused. The TTL is at most 7 days. | `src/gcp/mod.rs:350-372` |
| GCS appends the extra pairs before signing. | `src/gcp/credential.rs:791` |
| GCS with no private key signs through the IAM `signBlob` call: one network call per URL. | `src/gcp/credential.rs:813` |
| The signing date is private (`date: Option<…>`, no public setter), so two URLs for one object are never equal. | `src/aws/credential.rs:132`, `src/gcp/credential.rs:751` |
| `Attribute::ContentDisposition` is sent on put for S3 and GCS. | `src/attributes.rs:29`, `src/aws/client.rs:380`, `src/gcp/client.rs:200` |

So the overrides need no signer of our own and no upstream change.
`response-content-disposition` and `response-content-type` are response
overrides on S3 and on the GCS XML API. The §4 note "no per-request
response headers on a signed URL" is not true of 0.14.2.

`CloudBucket` adds its prefix itself (`full()`) and holds
`Arc<dyn Signer>`. So `Bucket::signed_url` gains a `SignedGet` argument
(disposition and type) and calls `signed_url_opts`. `FsBucket` still
answers `None`.

Fallbacks, if a later release removes the API: for S3, sign the URL
ourselves (SigV4 query signing is about 150 lines, and the credential
provider of `object_store` is public); for GCS, sign only with a
service-account key and proxy otherwise. Neither is needed now.

### 9.3 The redirect

```text
GET /files/<address>?token=…
  token checked as today -> meta read -> rule D29 -> signed URL
  307 Location: https://<bucket origin>/…&response-content-disposition=…&X-Amz-Signature=…
      Cache-Control: private, max-age=<min(token time left, signed_ttl / 2)>
      Referrer-Policy: no-referrer
```

- **Settings.** In `[storage_routes]` (or `[storage_routes.<name>]`):
  `downloads` and `signed_ttl`. The generator writes them only for a
  cloud backend, so the disk and Postgres goldens do not change.
- **Range.** The bucket answers `Range` itself. Today the route reads the
  whole object into memory; a redirect removes that cost for large files.
- **Caching.** The browser caches the bucket's answer under the signed
  URL. Each redirect mints a new URL (§9.2), so a second page view
  downloads the object again. An in-process cache of signed URLs, for
  `signed_ttl / 2` per store, address and disposition, gives the same URL
  back and also saves the GCS `signBlob` call (open question 5).
- **Public routes.** `public = true` with `redirect` still signs. A
  public bucket URL with no signature is a later item.
- **Disk and Postgres.** They proxy, and `redirect` on them fails the
  start (D33).
- **`check --deploy`.** New warnings: `redirect` with an `http://`
  endpoint (the bearer URL travels in clear text), `signed_ttl` above
  3600 s, and an endpoint on the application's own registrable domain
  (§9.4).

### 9.4 What the bucket cannot send, and why the rule covers it

A signed URL carries response overrides for a few headers only. S3 has
`response-content-type`, `-content-disposition`, `-cache-control`,
`-content-language`, `-content-encoding` and `-expires`. The GCS XML API
has `response-content-type` and `response-content-disposition`. Neither
can send `X-Content-Type-Options: nosniff` or `Content-Security-Policy`.

| Header | Proxy | Redirect |
|---|---|---|
| `Content-Type` | sniffed image, else `octet-stream` | the same, by override |
| `Content-Disposition` | `attachment` for a non-image | the same, by override, and stored on the object (D31) |
| `X-Content-Type-Options: nosniff` | yes | lost |
| `Content-Security-Policy: sandbox` | yes, for a non-image | lost |
| `Cache-Control` | `private, max-age=<token ttl>` | S3 by override; GCS as the bucket stores it |

What this means for a hostile upload:

- **HTML, SVG, XML, PDF with script.** None of them is a safe image, so
  the URL forces `attachment` and `octet-stream`. A browser downloads an
  attachment and does not render it. `nosniff` matters only for a body
  the browser renders, and `sandbox` matters only when the attachment
  header is lost. A proxy or a client can lose a header. Here the header
  comes from the signed query: a URL without it has no valid signature.
- **A polyglot that starts with real image bytes.** The type is the
  sniffed image type, so the browser renders it as an image. A browser
  does not sniff an `image/*` response into HTML. This is the answer the
  proxy gives today, without `nosniff`.
- **The origin.** The body comes from the bucket's origin, not the
  application's. Script there, if it ever ran, has no access to the
  application's cookies or pages. The residual risk is a custom endpoint
  on a sibling of the application's domain (`files.example.com`): a page
  rendered there could set cookies for the parent domain. The rule stops
  the render, and `check --deploy` warns about such an endpoint.
- **SVG stays an attachment.** It is not a safe image today, and the
  redirect does not change that.

The bucket must be private. A public bucket serves every object with its
stored headers to anyone who has the address. D31 makes that a download
for new objects, but the address is then the only secret. `check
--deploy` cannot see a bucket policy, so the AGENTS section says it.

### 9.5 Tests

| Suite | Adds | Proven by |
|---|---|---|
| `Bucket` conformance | signed GET with overrides: status 200, both headers echoed | MinIO |
| | the same URL with `response-content-disposition` removed: 403 | MinIO |
| | a TTL of 1 s, read after 2 s: 403 | MinIO |
| | a `HEAD` on a GET URL: 403 (the reason for D30) | MinIO |
| | the URL holds both overrides and `X-Goog-SignedHeaders` | fake-gcs-server, by reading the query |
| | `FsBucket`: `None` | always |
| `Storage` conformance | `signed_url` of a non-image holds `attachment` and `octet-stream`; of a PNG, the PNG type | disk (`None`), MinIO, fake-gcs-server |
| | a cloud `put` of a non-image stores `Content-Disposition: attachment` | MinIO, fake-gcs-server (`head`) |
| routes (`brocanth-test`) | a PNG redirects inline; HTML and SVG redirect as attachments; `HEAD` and `?thumb=` proxy; the cache and referrer headers; `redirect` on a disk store refused at start | always, with a signing test double |
| named stores | a token of one store is 403 on another; the default token key matches a fixed vector; overlap refused; variants in their own store; a delete in one store leaves the other | always (two disk stores) |
| CLI | resolver tests for `@name`; every current golden unchanged; new shapes `storage-named` (disk default, `storage-s3@public`) and `storage-s3-redirect` | always; a generated run of the two new shapes |

What the emulators cannot prove:

- fake-gcs-server does not check V4 signatures or expiry, and it does not
  echo the response overrides (checked on the pinned image, 2026-11-27).
  The GCS test checks the URL and the bytes, and asserts the headers only
  when the emulator sends them. A real bucket proves the rest, once by
  hand, before the owner accepts phase 2.
- fake-gcs-server drops `Content-Disposition` from an XML-API put, though
  `object_store` sends it. So D31 is proven on MinIO only; the GCS run
  skips that row.
- The `signBlob` path needs real IAM.
- MinIO proves SigV4 and the overrides. It does not prove AWS
  virtual-hosted URLs per region, or a custom endpoint.
- No emulator proves what a browser does with CSP and a redirect. The
  route test checks the headers; a browser test is out of scope.

### 9.6 Phases

| Phase | Work | Hours |
|---|---|---|
| 1 | Library: `SignedGet`, `Bucket::signed_url` over `signed_url_opts`, rule D29 in `Storage::signed_url`, `Content-Disposition` on put (D31), `object_store` 0.14.2, conformance rows. **Done 2026-11-27.** | 8-10 |
| 2 | Redirect: `downloads` and `signed_ttl` in `FileRoutes` and in the routes generator (cloud only), D30, D32, D33, start check D34, `check --deploy` rules, golden `storage-s3-redirect`. **Done 2026-11-27.** | 10-12 |
| 3 | Resolver and CLI: `named` Kinds, `[named_bindings]`, `@name` in `add`, `remove`, `create`, `explain`, `check --deploy` per store. **Done 2026-11-27.** | 14-18 |
| 4 | Generator and library for names: `[storage.<name>]`, `NamedStores`, token keys per store, overlap check, routes and guards per store, `image::src_in`, golden `storage-named`. The redirect of phase 2 per named store. **Done 2026-11-27.** | 14-18 |
| 5 | Docs: this section into §0, ADR 14, `docs/modules/storage*.md`, AGENTS sections. **Done 2026-11-27.** | 3 |
| | Total | 49-61 |

Phases 1 and 2 do not depend on phases 3 and 4. They ship first.

**How phases 1 and 2 were built.** The decisions above hold. These are
the smaller choices the code made, each with its reason:

- `Storage` gains `can_sign` (sync) and `signing_origin` (async).
  `FileRoutes::new` reads `can_sign` for D33, because `configure` cannot
  await. `signing_origin` signs one URL for an address nothing is stored
  at, with the attachment overrides, and answers its origin for D34.
  `Storage::signed_url` reads the object's metadata first (one `head`), so
  a missing object is `NotFound` and not a URL to a 404.
- The signed-URL cache lives in `FileRoutes`, keyed by address. An address
  has one disposition, because the first upload owns the metadata, so
  the address is the whole key. A cached URL is served for at most
  `signed_ttl / 2`, and the `307` is cached for at most the same, so a
  browser never follows a dead URL. At 4096 entries the expired ones go.
- The start check (D34) runs as a readiness check of `storage_routes`,
  whatever `[storage] probe` says. It reads the policy that
  `SecurityHeaders` now publishes on the services
  (`SecurityHeadersConfig::enforced_csp`: none when the policy is off or
  report-only). After `img-src` (or `default-src`) the source path is not
  compared, as CSP 3 says for a redirect. Once it passed, it signs no
  more: `/readyz` runs it on each probe, and GCS with no key would call
  `signBlob` each time.
- `check --deploy` reads the site's own address from `[meta] base_url`,
  `[sitemap] base_url` or `[feed] site_url`; with none set, it cannot
  compare and says nothing. The registrable domain is the last two labels,
  or three under a country code with `co`, `com`, `net`, `org`, `ac`,
  `gov` or `edu`. No public suffix list: a miss is one warning too many,
  never one too few for a shared `example.com`.
- The generator writes `downloads` and `signed_ttl` only with
  `storage-s3` or `storage-gcs`, so every earlier golden is unchanged. The
  shape `storage-s3-redirect` writes `downloads = "proxy"` (answer 2) and
  the start check.

**How phases 3 and 4 were built**, inside D19 to D27:

- **`picks` holds no provider that serves only names.** The resolver works
  on the default bindings as before, so D20 holds with no change to
  `doubled` or `requires`. `[modules] enabled` lists `picks` and the
  providers of the named bindings, once each. The record reads a provider
  in `[named_bindings]` that `[bindings]` does not record as a named-only
  one.
- **A named provider's own requirements hold.** `storage-db@archive` brings
  `db`; it meets no requirement of another module.
- **The fixed-tables rule is general.** A provider with `Manifest::tables`
  backs at most one binding. Only `storage-db` has tables, so this is D22
  and answer 7.
- **A named cloud store with no bucket stops the start, not `configure`.**
  The store is a deferred store that refuses every call, and a readiness
  check fails with the `help:` line. Reason: the project's own tests build
  the application, and they must pass before a bucket is chosen.
- **Overlap is equality** (D24): the canonical directory, or the endpoint,
  bucket and prefix. A nested directory and another prefix in one bucket
  hold different keys, so they are apart.
- **`ProvidesBoth<A, B>`** in the core lets the storage plugin put `FileStore`
  and `NamedStores` on the context. A one-store project keeps
  `ProvidesContext<FileStore>`.
- **Routes:** `brocanth_storage::named::AnyRoutes` runs the routes of each
  store as one hook, the named ones first. `FileRoutes` does not change.
- **The redirect per store.** A named S3 or GCS store gets `downloads`
  and `signed_ttl` under `[storage_routes.<name>]`. Its routes take the
  default store's configuration with its own path, `public`, `max_bytes`,
  `downloads`, `signed_ttl` and the enforced CSP. `FileRoutes::new` refuses
  `redirect` on a store that cannot sign (D33), and each redirecting store
  registers its own start check, so each bucket origin is checked against
  `img-src` (D34). The messages name `[storage_routes.<name>]`. `check
  --deploy` runs the three redirect warnings once per store.
- **The default store's settings follow its own backend.** P2 wrote
  `downloads` when the project had `storage-s3` or `storage-gcs`. With
  names, `storage-s3` may be there only for `storage-s3@public`, so
  `storage-routes` asks `Project::chosen`: `has`, less a module that is in
  the project only as a named store's provider. It is `has` in a project
  with no names, so no earlier golden moved. Not the `ObjectStore`
  provider: `uses::<ObjectStore>` would add the default store to the
  `adapted_to` of every project with routes.
- **`image::src_in(ctx, "<name>", ..)`** reads the path a named store's
  routes answer at. `storage-routes` publishes it on the store:
  `NamedStore` gains `path`, set once at start, beside `store` and
  `tokens`. `NamedStores::get(name)` is for a caller that holds the name
  as text; a handler names the field.

### 9.7 Questions answered by the owner

The owner accepted each recommended answer below (2026-11-27).

1. **Where a named store's settings live.** Recommended: `[storage.<name>]`
   and `--storage.<name>.bucket`. Trade-off: a future `[storage]` key can
   collide with a name that a project already uses; the CLI then refuses
   to regenerate and asks for a rename. `[storage.stores.<name>]` has no
   collision and costs a longer flag.
2. **Redirect by default for a cloud store.** Recommended: no, opt-in.
   Trade-off: until a project opts in, every download goes through the
   application, and the whole object (64 MiB at most) sits in memory.
3. **Redirect a non-image, or proxy it.** Recommended: redirect it as a
   forced attachment. Trade-off: it loses `nosniff` and `sandbox`, and
   relies on the signed `Content-Disposition`. The careful choice is a
   third value, `redirect-images`, which proxies every non-image and
   gives up the large-file gain for PDFs and videos.
4. **CSP `img-src` for the bucket origin.** Recommended: refuse the start
   and name the value to add. Trade-off: one manual step. The alternative
   is that `storage` writes into the security headers config: a write
   from one module into the section of another.
5. **An in-process cache of signed URLs.** Recommended: yes, for
   `signed_ttl / 2`. Trade-off: a little memory and one more part. In
   return, the browser cache works across page views, and GCS without a
   key makes one `signBlob` call per object per window, not per view.
6. **One secret for all stores.** Recommended: yes, with the name in the
   domain separator (D26). Trade-off: a rotation invalidates the tokens
   of every store at once. A secret per store adds a setting per store,
   and one more secret to forget.
7. **`storage-db` as a named store.** Recommended: at most one `storage-db`
   binding, default or named. Trade-off: no two Postgres stores. A table
   prefix per binding would lift that, with a migration per name.
8. **`Content-Disposition` stored on new cloud objects.** Recommended: yes,
   for new puts, with no backfill. Trade-off: objects stored before keep
   no stored disposition. The signed override still covers them on the
   redirect, but not a URL that application code builds by hand.
9. **The path of a named store's routes.** Recommended: `path/<name>` by
   default, and `[storage_routes.<name>] path` to move it. Trade-off: the
   name is then part of a public URL, so a rename breaks links already
   sent.

## 10. The files index and the Files tab

Status: accepted (2026-11-29) and built (2026-11-30). The owner took
every recommended answer in §10.8. All six phases are done (§10.7); §10.9
records the choices the code made. ADR 15 in `PLAN.md` records it. It
closes the §8 item "a metadata index in Postgres, and the backoffice
Files tab on it", and the Files row of `docs/backoffice.md` §3 and §4.

### 10.0 The problem

- `Storage` cannot enumerate, by design (§2.1). An address is a hash or a
  random value, so there is nothing to list from
  (`docs/backoffice.md:207-210`).
- `Bucket::list` is not an index (§6). It answers paths and sizes only
  (`crates/brocanth-storage/src/bucket.rs:353-358`), all in one `Vec`
  (`bucket.rs:533`). It holds no owner and no time. `LocalDisk` and
  `PgStorage` are not a `Bucket` (§2.4).
- The store does not know who uploaded a file. `ObjectInfo` holds a
  filename and a declared type only
  (`crates/brocanth-storage/src/meta.rs:278-284`). `UploadGuard` answers a
  `bool` (`crates/brocanth-storage/src/routes.rs:271-275`).
- `delete` removes bytes that every holder of the address shares, because
  "this crate has no database"
  (`crates/brocanth-storage/src/storage.rs:138-143`).
- The owner rule (D15): Postgres only for metadata, and no second
  database. An index is a table of metadata, so it is in the rule (§6).

### 10.1 Decisions, one line each

| # | Decision | Reason |
|---|---|---|
| D36 | The index is an opt-in module, `storage-index`: a child of `storage` (`part_of_but_off`), `requires::<PgPool>`, `Manifest::tables(&["brocanth_files"])`. Not always on with `db`. | Nothing ships unless it is asked for (PLAN.md §8). A project with `db` for other reasons must not get a write per upload that it did not ask for. A project with no `db` keeps a disk store and no Postgres; it has no index and no Files tab. |
| D37 | One table, `brocanth_files`, one row per stored object: `id bigserial PRIMARY KEY`, `store text NOT NULL`, `address bytea NOT NULL CHECK (octet_length(address) = 32)`, `size bigint NOT NULL`, `content_type text NOT NULL`, `filename text`, `owner text`, `created_at timestamptz NOT NULL DEFAULT now()`, `backfilled boolean NOT NULL DEFAULT false`. `UNIQUE (store, address)`. Indexes `(store, id DESC)` and `(owner, id DESC)`. | Each column has one reader, listed in §10.2. `id` is the one key that keyset pages need (`crates/brocanth-pagination/src/keyset.rs:9-16`). `address` is `bytea` for the reasons of `brocanth_objects` (`crates/brocanth-storage/src/postgres/sql.rs:10-24`). |
| D38 | The index is the record of what this application stored, not the source of truth for bytes or for serving. The download route and `meta` never read it. | D15 holds for serving: the object carries what it needs to be served. A missing or stale row never breaks a download, and a download costs no query. |
| D39 | A `Storage` decorator, `Indexed<S>`, writes the index. The generated plugin wraps each store (default and named) with its store name. `put` and `put_at` store the object, read `meta`, then `INSERT … ON CONFLICT (store, address) DO NOTHING`. `delete` deletes the object (the variant cascade, D2), then the row. Variants have no row. | The routes, the tokens, the thumbnails and application code keep `Arc<dyn Storage>` (§1), and every write path passes one place. The row copies what the object holds, so the tab and the download agree. `DO NOTHING` is "the first upload owns the metadata" (`storage.rs:74-80`). A variant is derived and dies with its object. |
| D40 | The owner comes with the write: `ObjectInfo::with_owner(subject)`, and a default method `UploadGuard::uploader`, which answers `None`. The owner is text (the account key, as `brocanth_notifications.account`). Backends do not store it on the object. | The guard already reads the session (`routes.rs:232-275`). A default method changes no current guard. The owner is an access input and personal data, not a serving input: a bucket listing then leaks no account. |
| D41 | A failed index write fails the call with `StorageError::Backend` and a `help:` line. The object stays. | An upload that the tab cannot see is a silent gap for moderation. The object that stays is "an object with no row", and the reconcile adds it (D42). |
| D42 | A reconcile command, `cargo run -- storage-reconcile [--store NAME] [--apply] [--prune]`, generated under `src/commands/` with `commands`. Without flags it reports. `--apply` adds a row for each object with no row (`backfilled = true`, owner NULL). `--prune` deletes each row with no object. It lists by shard (`objects/00/` to `objects/ff/`). | The bucket is not transactional, so the index and the bucket can drift: a crash between the two writes, a write by other code, a restore. A report first, because a first run makes one `head` per object. Shards keep one listing in memory at a time, since `Bucket::list` answers a `Vec`. The CLI cannot open a store (it links no backend), so the command runs in the application, as `createsuperuser` does (`crates/brocanth-auth/src/scaffold/staff.rs:93-96`). |
| D43 | Objects stored before the index get rows from `storage-reconcile --apply`. `brocanth add storage-index` prints a `help:` line that says so. | The bucket is the only record of them. Their owner is unknown, so it stays NULL, and only staff see them (D44). |
| D44 | Who sees a row: a generated `FilePolicy` over the entity `FileRecord in "brocanth_files"`. `list`, `view`, `delete`: `who.admin => always`, else `owner == who.account else deny`. `create` and `update`: `never`. `#[db]` with `rls`, as `notifications` does (`crates/brocanth-notifications/src/scaffold.rs:232-262`). No route lists files to a visitor. A `public` store is the same. | One rule for the application's `WHERE` and for the database (ADR 11). A NULL owner fails closed. `public = true` means "download without a token", not "listable": the address stays the secret. |
| D45 | The index writes as a system role, `storage_index`: `SELECT`, `INSERT` and `DELETE` on `brocanth_files`, every row. `brocanth-rls` gains `RulePolicies::writer(role, ops)` beside `inserter`. The request role only reads, through D44. | Decision 17 of `docs/policy-rls-bridge.md`: a system writer is not a user. The store writes for any account (a delete from application code, a reconcile), and `Storage` has no request identity. `inserter` has `INSERT` only, and a `DELETE … WHERE` also needs `SELECT`. |
| D46 | The Files tab is one tab per store: key `files` for the default store, `files_<name>` for a named one. Its data contract is `FilesData` in `brocanth_storage::admin` (new feature `admin`): `page`, `file`, `delete`, with owned serde types and a `PanelServe`. | §9.1 said one store per tab, so RBAC grants each one. A contract from the start, so the tab crosses the wire with no edit (P1, P4 of `docs/backoffice.md` §7.6). |
| D47 | The data side builds the row scope from the call's claim with the policy (`condition()`), ANDs it into the page query, and runs as the staff identity (decision 13). It does not take a scope from the caller. | P7: the data side must not trust the screen. The application links the policy (B1), so the rule has one copy. No filter after a paginated load. |
| D48 | **The total: replaced by D70 (§12.3).** A page: newest first, keyset on `id DESC`, at most 100 rows, no total. Filters: owner (exact), type (`image` or `other`, or one media type), filename prefix, created before or after, backfilled. | A count under RLS on a large table is a scan per page view. Each filter is a column condition that the planner can use with the two indexes or with `LIMIT`. A "contains" search needs a trigram index, which is a later item. |
| D49 | The detail shows the row and a preview through the existing download route. The data side checks `view`, mints a short token with the store's `FileTokens`, and answers the URL. A safe image shows as a thumbnail (`?thumb=`) when the store has thumbnails; any other type is a download link, never inline. | One serving path keeps `nosniff`, the sandbox CSP and the redirect rule (D29). The token opens one address in one store (D26). The browser reads the file from the application host, which is the backoffice host too (B6). |
| D50 | **The change of owner: replaced by D69 (§12.3).** "Edit" on the tab means delete, one file at a time, with a confirmation. The delete goes through the policy (`Verified` from `delete`), then `Indexed::delete`. On a store with `dedupe = true`, the confirmation says that the bytes are shared. No rename, no replace, no change of owner. | The filename belongs to the first upload and to the object (`storage.rs:74-80`). An address is its content or a random value, so a replace is a new file. A deduplicated address can belong to several records (`routes.rs:58-63`). |
| D51 | `[storage_index] migrate = true` creates the table at start (`CREATE TABLE IF NOT EXISTS`), as `[storage] migrate` does for `storage-db`. `check --deploy` gains `deploy/migrate` for `[storage_index]`. | The same shape as every module with a table. A deployment that runs its own migrations turns it off and takes `brocanth_storage::index::SCHEMA`. |
| D52 | `brocanth remove storage-index` takes the decorator, the command and the tab out, and prints the `DROP TABLE brocanth_files` statement. It never drops (G16). A later `add` prints the reconcile `help:` line. | A dropped table cannot come back, and a remove is often followed by an add. The rows go stale while the module is out, and the reconcile repairs them. |
| D53 | `storage-db` keeps its own tables. Its objects are indexed in `brocanth_files` like those of any other store. | One index for every backend. A join with `brocanth_objects` for one backend is a second code path for three columns of copy. |

### 10.2 The columns, and why each one

| Column | Read by | Why it is here |
|---|---|---|
| `id` | keyset pages, the detail URL | `Keyset` breaks ties with one key column. A `bigserial` is also insertion order, so "newest first" needs no second sort column. |
| `store` | the tab of each store, the reconcile | D19: a project can have several stores. The default store is `default`, the word that `named.rs:34-35` reserves for it. |
| `address` | preview, delete, reconcile | The only way back to the object. `UNIQUE (store, address)` makes a second row for one object impossible. |
| `size` | the list | One `head` per row on a page is too many calls. |
| `content_type` | the type filter, the preview choice | The sniffed type that the object holds. It decides thumbnail or link (D49). |
| `filename` | the list, the filename filter | The first upload's name, as the object holds it (`meta.rs:322-329`). |
| `owner` | the policy (D44), the owner filter | The bucket does not know it (D40). NULL for a system write or a backfilled row. |
| `created_at` | the list, the date filter | The bucket's time is not in `Listed`. For a backfilled row it is the time of the reconcile, and `backfilled` says so. |
| `backfilled` | the tab, a filter | Staff must see that the owner and the time of a row are unknown. |

Not in the table: variants (D39), a reference count (an application that
dedupes counts its own references, `storage.rs:138-143`), the token
secret, and anything that the download route needs (D38).

### 10.3 Consistency

| Event | Bucket | Row | Repaired by |
|---|---|---|---|
| upload, success | stored | inserted | nothing to repair |
| upload, the insert fails | stored | none | `--apply` (D41) |
| crash between object and row | stored | none | `--apply` |
| delete, success | gone | gone | nothing to repair |
| delete, the row delete fails | gone | stays | a second delete (idempotent), or `--prune`. The detail shows "missing" when `meta` answers `NotFound`. |
| a write by code with no `Indexed` (a script with its own `Bucket`) | stored | none | `--apply` |
| a store removed or renamed (`remove storage-s3@public`) | as it is | rows of a store the project does not have | the reconcile reports them and prints the `DELETE FROM brocanth_files WHERE store = '…'` statement. It does not run it, for the reason of G16. |

Orphans: in v1, an orphan is drift, one of the rows above. An upload that
no record uses (a form that was not sent) is not an orphan to the index,
because the index cannot see the application's records. Open question 4,
built in §12.3: the application claims, the sweep takes the rest.

### 10.4 The Files tab

```text
files (one tab per store)
  list    GET   ?owner=&type=&name=&after=&before=&backfilled=&cursor=   files.read
  detail  GET   /<id>         row, preview URL (D49), "missing" if gone     files.read
  delete  POST  /<id>/delete  confirmation, then Indexed::delete             files.edit
```

`FilesData`:

```rust
#[async_trait]
pub trait FilesData: Send + Sync + 'static {
    async fn page(&self, who: &Principal<'_>, query: FilesQuery) -> Result<FilesPage, String>;
    async fn file(&self, who: &Principal<'_>, id: i64) -> Result<Option<FileView>, String>;
    async fn delete(&self, who: &Principal<'_>, id: i64) -> Result<(), String>;
}
```

- `FilesQuery`: the filters of D48, a `limit` (capped at 100 on the data
  side) and a cursor. `FilesPage`: rows and the next cursor. `FileView`:
  the row, `missing: bool`, `preview: Preview` (`Thumbnail(url)`,
  `Download(url)` or `None`), and `shared: bool` for a deduplicating store.
- The data side is one per store. It holds the store's `Indexed`, its
  `FileTokens`, its routes path and the policy function. `file` and
  `delete` read the row with `id = $1 AND <view or delete condition>`. A
  row the rule refuses is `None`, the same as a missing row.
- `PanelServe::allows` keeps the default: `files.read` for `page` and
  `file`, `files.edit` for `delete`. The `owner` level is the roles tab's
  business, as for every tab.
- Without `policy`, the tab grant is the whole rule, as for the jobs and
  cache tabs. With `policy`, D44 applies. With `rls` too, the database
  checks the same rule.

### 10.5 Code and generated files

- `brocanth-storage`, feature `index` (implies `postgres`): `SCHEMA`,
  `FileIndex` (record, forget, page, get, the reconcile), `Indexed<S>`,
  and `Inventory` with three sources: a `Bucket` (`ObjectStorage`), the
  same root through `FsBucket` for `LocalDisk` (the cross-read of §2.3),
  and a `SELECT` on `brocanth_objects` for `PgStorage`.
- `meta.rs`: `ObjectInfo` gains `owner: Option<String>` and `with_owner`.
  A struct literal of `ObjectInfo` outside the crate breaks; none exists
  in the workspace.
- `routes.rs`: `UploadGuard::uploader`, default `None`. `upload` passes
  its answer to `ObjectInfo::with_owner`.
- Feature `admin`: `FilesData`, the serde types, `FilesServe`,
  `RemoteFiles`, `FilesPanel`.
- `brocanth-rls`: `RulePolicies::writer(role, ops)` (D45).
- The `storage-index` module writes: the `Indexed` wrap in
  `src/plugins/storage/mod.rs` (and `stores.rs` with names), the uploader
  in the generated guard when `auth` is there, `[storage_index]` in the
  config file, `src/commands/storage_reconcile.rs` with `commands`, the
  `FilePolicy` with `policy` (`#[db]` and `db_policies` with `rls`), and
  one `FilesPanel` line per store in `plugins::admin_panels` with
  `backoffice`.

### 10.6 Tests

| Suite | What it proves | Runs when |
|---|---|---|
| `Storage` conformance over `Indexed<LocalDisk>` and `Indexed<ObjectStorage<…>>` | the decorator changes no behaviour of the store | with `BROCANTH_TEST_DATABASE_URL`; cloud rows with their variable |
| index (own schema per test) | a put writes one row with size, sniffed type, filename, owner; a second put of the same bytes keeps the first row; `put_at` writes a row; a delete removes the object, its variants and the row; a failed insert fails the put and leaves the object; two stores keep separate rows | with a database |
| reconcile | the report writes nothing; `--apply` adds backfilled rows; `--prune` removes dangling rows; a row of an unknown store is reported, not deleted; the shards cover the whole layout | disk always with a database; MinIO, fake-gcs-server and `PgStorage` with their variables |
| routes (`brocanth-test`) | an upload records the guard's `uploader`; a guard with no `uploader` records NULL | with a database |
| RLS (forced table) | an account reads only its rows; staff read all; a NULL owner is staff only; `app_user` cannot insert or delete; `storage_index` inserts, reads and deletes; the agreement test of `FilePolicy` | with a database |
| panel | each call and answer survives JSON; the screens are the same in process and over `Loopback`; `delete` without `files.edit` is refused on the data side; the scope is ANDed before `LIMIT` (a page of an account with few rows among many is full, not short); keyset pages neither skip nor repeat; a non-image never previews inline; the preview token opens that address only, in that store; a deduplicating store shows the shared warning | with a database |
| CLI | every current golden unchanged; `storage-index` adds `db`; `remove` prints `DROP TABLE brocanth_files`; new shape `storage-index` (`backoffice`, `policy`, `rls`, `commands`, one named store); a generated run of that shape only | always; the generated run per the scoped rule |

### 10.7 Phases

| Phase | Work | Hours |
|---|---|---|
| 1 | Library: `SCHEMA`, `FileIndex`, `Indexed`, `ObjectInfo::with_owner`, `UploadGuard::uploader`, conformance over `Indexed`, index and route tests. | 10-12 |
| 2 | Reconcile: `Inventory` for the three sources, shards, report, `--apply`, `--prune`, unknown stores, tests on disk, MinIO, GCS and `PgStorage`. | 8-10 |
| 3 | Policy and RLS: `RulePolicies::writer`, the generated `FilePolicy` and `db_policies`, the agreement and forced-table tests. | 6-8 |
| 4 | Files tab: `FilesData`, the serde types, `FilesServe`, `RemoteFiles`, the three screens, preview and delete, panel tests. | 12-14 |
| 5 | Scaffold: the `storage-index` module, the wrap per store, the guard's uploader, the command, the tab line per store, `[storage_index]`, `check --deploy`, the new shape and its generated run. | 10-12 |
| 6 | Docs: §0 rows, ADR 15, `docs/backoffice.md` §3, §4 and §7.6, `docs/modules/storage*.md`, AGENTS sections, the gap table. | 3 |
| | Total | 49-59 |

Phases 1 and 2 do not depend on phases 3 and 4. Phase 5 needs phases 1
to 4.

All six are built (2026-11-30). Where the code is:

| Phase | Code | Tests |
|---|---|---|
| 1, 2 | `brocanth-storage` feature `index`: `src/index.rs` (`SCHEMA`, `FileIndex`, `FilesQuery`, `FileRow`), `src/index/indexed.rs`, `src/index/reconcile.rs`; `ObjectInfo::with_owner`; `UploadGuard::uploader` | `src/index/tests.rs`: Postgres, the conformance suite over `Indexed`, the reconcile on a disk, `ObjectStorage` on a disk, `PgStorage`, MinIO, fake-gcs-server and Azurite |
| 3 | `RulePolicies::writer` in `brocanth-rls` | `brocanth-rls/tests/rules.rs`; `brocanth-storage/tests/files_index.rs` (forced table, agreement test) |
| 4 | feature `admin`: `src/admin.rs` (`FilesData`, `FilesSource`, `FilesServe`, `RemoteFiles`, `FilesPanel`) | `tests/files_index.rs`: the tab in process and over `Loopback`, routes |
| 5 | `src/scaffold/index.rs` (`StorageIndex`), lines in `storage`, `storage-routes`, `policy`, `rls`; `Manifest::added`; the CLI registry | `tests/scaffold_index.rs`, golden `storage-index.txt`, two generated runs |
| 6 | this section, ADR 15, `docs/backoffice.md`, `docs/modules/storage-index.md` | `docs_check`, `readme` |

### 10.9 Built: the choices the code made

Each one fits a decision above; none adds one.

- **`FileIndex::wrap` holds the list of stores (D39, D42).** The generated
  plugin calls `index.wrap(name, store, inventory)`, which wraps the store
  with `Indexed` and remembers the name, the wrapped store and where its
  objects are listed from. The reconcile command reads that list
  (`FileIndex::registered`), so it opens each store with the
  application's own settings: it builds the application, as `serve` does,
  and runs the readiness checks first. The inventory comes from the
  concrete store before it is erased: `Inventory::disk(root)` for a
  disk, `Inventory::bucket(objects.bucket())` for S3, GCS and Azure. A
  `storage-db` store opens late behind a `Deferred`, so it has none, and
  the command lists `brocanth_objects` on the index's own pool (D53).
- **The request role deletes no row (D45).** With `rls`, the files
  policy's `delete` rule is `#[app_only]`, and `db_policies` gives it the
  floor `.manual(Command::Delete, SqlExpr::never())`. The tab checks the
  rule; the database lets only `storage_index` delete. The request role
  still holds `DELETE`, with a policy that admits no row: a `DELETE` from a
  request removes nothing. `RulePolicies` has no way to drop a command's
  grant, and adding one is a change to the bridge that this design did not
  ask for.
- **The tab's delete check is the admission query (D50).** The library
  cannot name the project's `Verified<FileRecord>`, so the data side asks
  the generated scope function for the `delete` rule's condition and runs
  `SELECT … WHERE store = $ AND id = $ AND <condition>` as the member of
  staff: the statement `Pred::admission` writes. A refused row and a
  missing row give one error. A row whose object is gone is deleted all
  the same.
- **Staff are the policy's `admin` (D47).** The scope function and the tab's
  identity build `Visitor { admin: !principal.is_anonymous(), .. }`, as
  `rls::staff` does for the model screens. RBAC still decides who reaches
  the tab. `Visitor` gains `account` with `storage-index` and `policy`.
- **The uploader lives in the index's plugin (D40).** `storage_index::Uploader`
  reads the session with the auth services; `Signed<G>` gives any guard
  its `uploader`. `storage-routes` passes each guard, default and named,
  through `uploader.guard(..)`. So `storage-routes` asks for
  `storage-index` only, and every current golden keeps its
  `adapted_to`. Without `auth`, `Uploader` answers `None`, and a row has
  no owner.
- **`dedupe` reaches the tab through a service.** `storage-routes`
  publishes `storage_index::Dedupe` at `after_config`; the index's plugin
  reads it at `before_start`, and the tab warns with it (D50).
- **The preview size is the first default thumbnail size** (`150x150t`,
  D49). A project that drops it from `thumb_sizes` sees a broken
  thumbnail in the tab; its downloads are unchanged.
- **Dates in the filter are days, UTC** (`YYYY-MM-DD`), and the list shows
  `YYYY-MM-DD HH:MM UTC`. The crate has no date dependency.
- **`brocanth add` prints a module's `help:` line: `Manifest::added`
  (D43, D52).** `remove` already prints `DROP TABLE IF EXISTS
  brocanth_files;` from `Manifest::tables`.
- **`everything` leaves `storage-index` out.** It has its own shape
  (`backoffice`, `policy`, `rls`, `commands`, `storage-s3@public`), so
  every current golden keeps its files. Each one changes only in its
  `AGENTS.md`: the absent list names the new module, and the digest
  follows.
- **A page reads one row more than it shows,** so "next" is never a link
  to an empty page (D48).

### 10.8 Questions answered by the owner

The owner accepted each recommended answer below (2026-11-29).

1. **Opt-in module or always on with `db`.** Recommended: opt-in
   `storage-index` (D36). Trade-off: one more choice on the menu, and a
   project that skips it has no Files tab. Always on gives every `db`
   project the tab, and a row write per upload that nobody asked for.
2. **A failed index write fails the upload.** Recommended: yes (D41).
   Trade-off: a Postgres outage stops uploads, also on S3 or GCS. The
   other answer (log and continue) keeps uploads alive and hides files
   from the tab until a reconcile.
3. **The owner as text, from the guard.** Recommended: yes (D40).
   Trade-off: no foreign key to the accounts table, so a deleted account
   leaves rows with its key. A foreign key ties `storage` to `auth` and to
   one key type.
4. **Uploads that no record uses.** Recommended: not in v1. Later, a
   `claimed_at` column, `FileIndex::claim` for the application to call
   when a record takes a file, and an opt-in sweep of unclaimed rows older
   than a setting. Trade-off: until then, abandoned uploads stay in the
   bucket until the application deletes them. A sweep in v1 deletes every
   file of an application that does not call `claim` yet.
5. **The reconcile reports by default.** Recommended: yes, with `--apply`
   and `--prune` (D42). Trade-off: one more flag to type. In return, a
   first run on a large bucket shows the cost before it writes.
6. **"Edit" is delete only.** Recommended: yes (D50). Trade-off: staff
   cannot give a file to another account from the tab. A change of owner
   needs `UPDATE` for the writer role and a write rule. It can come later
   with no change to the table.
7. **No total on the list.** Recommended: no total, "next" only (D48).
   Trade-off: staff do not see how many files match. A total costs a
   count under RLS on each page view.
8. **A system writer role, or a role that bypasses RLS.** Recommended: the
   writer role (D45). Trade-off: work in `brocanth-rls`, and one more role
   whose membership the login needs. A bypassing role is less work, and
   it can write every table, not one.
9. **Index every store, or a list of stores.** Recommended: every store,
   default and named. Trade-off: a public assets store fills the index
   with rows that nobody moderates. A setting `[storage_index] stores =
   […]` can come later.

## 11. Azure Blob Storage and S3 session tokens

Status: built (2026-11-29). Two items of §8: Azure Blob Storage, and S3
session tokens and assumed roles from settings.

### 11.0 Decisions, one line each

| # | Decision | Reason |
|---|---|---|
| D54 | `[storage] session_token` for S3: a secret (`_file` or `_env`, no value flag), only with `access_key_id` and `secret_access_key`. Alone it fails at `configure`. | Temporary credentials from STS are three values, and the token is as secret as the key (D12). A token without its key signs nothing. |
| D55 | **Replaced by D63 (§12.2) for a role assumed from a key.** No assumed-role setting. | `object_store` 0.14.2 assumes a role only with a web identity token (§11.1), from `AWS_ROLE_ARN` and `AWS_WEB_IDENTITY_TOKEN_FILE`, which the platform sets and the credential chain reads (D13). A role assumed from a key (`sts:AssumeRole`) is not in the crate: it needs an STS call signed with the key and a provider that renews the answer, code of our own. Deferred until a project needs a cross-account role. |
| D56 | A fifth provider, `storage-azure`, over `CloudBucket::azure` (feature `azure`, `object_store/azure`). Settings: `account`, `container`, `access_key` (a secret), `endpoint`, and the cloud settings `prefix`, `probe`, `max_object_bytes`. | The same client crate as S3 and GCS, so no second HTTP stack; the feature adds `httparse` only. `container` is Azure's word: a setting named `bucket` would send a reader to the wrong page of the Azure docs. |
| D57 | **Replaced by D60 (§12.1).** An Azure bucket signs no URL: `can_sign` is false, `signed_url` answers `None`, `storage-routes` writes no `downloads` for it, and `redirect` set by hand fails at `configure` (D33). | `object_store` signs no extra query pair on Azure (§11.1), so a URL cannot carry the D29 overrides inside its signature. A URL without them is the hole D16 named. A bucket that signs some calls and not others would make `can_sign` lie, so it signs none. |
| D58 | Azure has no default account. An empty `account` stops the start at the readiness check, with a `help:` line, and the store refuses every call. A named Azure store has no default container either (D24). | No account name is a safe placeholder: a real name may belong to somebody else. Not at `configure`: the project's own tests build the application before an account is chosen (the rule of a named store with no bucket, §9.6). |
| D59 | Conformance: the `Storage` and `Bucket` suites against Azurite 3.38.0, pinned by digest, started by `docker run` in the CI `database` job. The run makes its container with one Shared Key call. | Azurite is Microsoft's emulator and checks the Shared Key signature. `object_store` has no call that makes a container. |
| D151 | A metadata key is `[a-z][a-z0-9]*` on every backend. `PutOptions::check` refuses any other key (`-`, `_`, a capital, a leading digit) with a `help:` line, before the client sends, on the disk as on a cloud. No backend encodes a key. The framework writes one key, `filename` (`ObjectStorage`); it passes. The `Bucket` conformance stores `filename` and `plainsha256` and reads them back, and checks that `plain-sha256`, `plain_sha256`, `1st` and `Filename` are refused and nothing is stored. (2026-12-07.) | Azure takes only a C# identifier as a metadata name, so the rule of before (`a-z 0-9 -`) let a key through that S3 and GCS store and Azure refuses: a project that moves to Azure would fail at its first write. An encoding in the Azure backend (`-` as `_`, a prefix for a leading digit) would keep `-`, but a blob read by another tool (`az`, the portal, a second service) would show a key the code never wrote, and a decode would have to guess what a stored `_` was. `_` is out too: nginx drops a request header with `_` by default (`underscores_in_headers off`), so an S3 or MinIO behind it would lose the key with no error. One rule that every backend and every proxy takes is simpler than a translation per backend. |

### 11.1 What `object_store` 0.14.2 supports

Read in `object_store-0.14.2`, the version in `Cargo.lock`:

| Fact | Evidence |
|---|---|
| A session token goes with a static key: `with_token`, or `AWS_SESSION_TOKEN` through `from_env`. | `src/aws/builder.rs:891-897`, `:1169-1184`, `:587` |
| The only role it assumes is `AssumeRoleWithWebIdentity`, built when a web identity token file and a role ARN are both set. | `src/aws/builder.rs:1185-1212`, `src/aws/credential.rs:743-775` |
| `from_env` reads the role ARN and the token file from `AWS_ROLE_ARN` and `AWS_WEB_IDENTITY_TOKEN_FILE`. | `src/aws/builder.rs:587-591` |
| No plain `sts:AssumeRole`: no call with a source credential. A custom provider plugs in through `with_credentials`. | `src/aws/builder.rs:932`, `:1167` |
| The Azure `Signer` implements `signed_url` only, and says that it does not implement `signed_url_opts`. | `src/azure/mod.rs:192-241` (doc at `:196-201`) |
| The default `signed_url_opts` refuses options that are not empty. | `src/signer.rs:115-130` |
| The SAS string to sign leaves `rscd` and `rsct` (response disposition and type) empty, for a service SAS and a user delegation SAS. | `src/azure/credential.rs:451-455`, `:503-507` |
| With no key, the Azure chain tries a bearer token, an access key, a workload identity, a client secret, a SAS, the Azure CLI (when asked), then the managed identity. | `src/azure/builder.rs:1046-1094` |
| An endpoint replaces `https://<account>.blob.core.windows.net`; with `allow_http`, a plain-HTTP emulator works. | `src/azure/builder.rs:895-926`, `:1264-1278` |

Fallback for D57, if a project needs the redirect on Azure: sign the SAS
ourselves, with `rscd` and `rsct` in the string to sign (a service SAS
with the account key; a user delegation SAS with an identity). About 150
lines, beside the crate. Built in §12.1 (D60).

### 11.2 How it was built

- **`CloudBucket` holds `Option<Arc<dyn Signer>>`.** S3 and GCS hold
  theirs; Azure holds none. The messages say `container` for Azure.
  `REFUSED` gains Azure's `AuthenticationFailed`, `AuthorizationFailure`
  and `AuthorizationPermissionMismatch` and S3's `InvalidToken`;
  `MISSING` gains `ContainerNotFound`.
- **`Location::azure(account, endpoint, container, prefix)`.** With no
  endpoint, the account's own URL stands in, so two accounts with one
  container name are apart (D24).
- **Generated code.** The default Azure store and a named one each write
  their own empty-account check. The named stores' `no_bucket` helper is
  written only when an S3 or GCS store is there, so an Azure-only project
  holds no dead function.
- **Every golden moved by one line.** The `AGENTS.md` brief lists each
  absent module, so a new module adds `storage-azure` to that line and
  changes the digest in every golden. The S3 goldens also gain
  `session_token`.
- **`storage-named` sets `downloads = "redirect"`.** The shape edits its
  config file as a developer does (bucket, endpoint, `redirect` on
  `public`), so the project's own tests build the application through
  the config path of a redirect. A redirect on the disk store `archive`,
  tried once by hand, stops that build with the D33 message.

### 11.3 Tests, and what Azurite cannot prove

| Suite | Proven by |
|---|---|
| `Bucket` conformance: put, streaming put in blocks, create-only, range, head, metadata, stored `Content-Disposition`, delete, list; no signed URL | Azurite |
| `Storage` conformance under a prefix; `signed_url` is `None`; D31 stored on the blob | Azurite |
| a metadata key Azure cannot store is refused on every backend; `filename` and `plainsha256` round-trip (D151) | disk, MinIO, the GCS emulator, Azurite (the check runs before the client sends) |
| a missing container, a wrong key and an unreachable endpoint fail the probe with `help:` | Azurite |
| `redirect` on an Azure store fails at start | always (the client sends nothing) |
| a forged session token is refused; temporary credentials from STS keep the `Bucket` contract, signed URLs included; the temporary key without its token is refused | MinIO (its STS `AssumeRole`) |

What Azurite cannot prove:

- **Identities.** Azurite takes the account key and SAS. It does not
  prove the managed identity, an AKS workload identity or a client
  secret, nor the RBAC role a real account checks
  (`AuthorizationPermissionMismatch`). A real account proves them, once
  by hand.
- **The account's own URL.** Azurite serves `host/<account>/<container>`.
  Real Azure serves `<account>.blob.core.windows.net/<container>` over
  HTTPS, and the Shared Key resource differs between the two.
- **Service limits.** Block sizes, the 50,000-block limit, throttling
  (503 `ServerBusy`) and soft delete belong to the real service.
- **A signed URL.** Built later (§12.1). Azurite checks a service SAS;
  §12.1 says what it cannot check.

## 12. The deferred items of §8

Status: built (2026-12-02). Three items of §8, one commit each. The
decisions number on from D59.

### 12.1 A signed URL on Azure, and so the redirect

| # | Decision | Reason |
|---|---|---|
| D60 | An Azure bucket signs a blob SAS of its own (`cloud/sas.rs`), with `rsct` and `rscd` in the string to sign. The version is `2023-11-03`, the one `object_store` 0.14.2 sends. `can_sign` is true, `storage-routes` writes `downloads` and `signed_ttl` for an Azure store, and the redirect works as on S3 and GCS. Replaces D57. | `object_store` leaves `rscd` and `rsct` empty (§11.1), so its URL cannot carry the D29 rule. The SAS format is public and short: two strings to sign and an HMAC. The same version as the client keeps one service version per store. |
| D61 | With the account key (the `access_key` setting or `AZURE_STORAGE_ACCESS_KEY`), a service SAS. With no key, a user delegation SAS: the bearer token of the credential chain asks `Get User Delegation Key`, and the key is kept while it outlives the next URL. A new key lives at least one day and at most seven. A SAS credential cannot sign another SAS: the start check of a redirecting store (D34) says so with a `help:` line. | A deployed service has no key to give (D13). The delegation call is a network round trip that Azure throttles, so one key signs many URLs. Seven days is Azure's limit for the key and for `signed_ttl`. |
| D62 | The SAS has no `st` (start). A read SAS (`sp=r`) also answers `HEAD`. | A SAS with no start is valid at once, so a clock a little behind the service refuses nothing. Azure grants a permission, not a method. The route answers `HEAD` itself all the same (D30). |

Tests:

| Suite | Proven by |
|---|---|
| A service SAS with no override has the `sig` that `object_store` signs, for the same `st` and `se`: the client is the known vector. The same for a user delegation SAS, with a delegation key from a local test server. | always (unit tests in `cloud/sas.rs`) |
| A user delegation key is asked for once and kept for the next URL. | always (the local test server counts the calls) |
| `Bucket` and `Storage` conformance with `signs` and `verifies`: a signed GET and PUT, both overrides echoed, a URL with `rscd` removed refused (403), an expired URL refused (403), the download rule (D29) on a PNG and on a non-image. | Azurite |
| A redirect on an Azure store passes `configure`. | always |

What Azurite cannot prove: a user delegation SAS. It needs an OAuth
bearer token, which Azurite takes only over HTTPS with a certificate. The
unit test proves the string to sign against the client's; a real account
proves the role (Storage Blob Delegator) and the call, once by hand.

### 12.2 An S3 role assumed from a key

| # | Decision | Reason |
|---|---|---|
| D63 | `[storage] role_arn` with `access_key_id` and `secret_access_key`: the key signs one `sts:AssumeRole` call, and the role's temporary credentials sign every request and every signed URL. A provider of our own (`cloud/sts.rs`) plugs into `object_store` through `with_credentials`, and signs the call with `object_store`'s own `AwsAuthorizer`. `role_arn` without a key fails at `configure`. Replaces D55 for a role assumed from a key; a web identity role still comes from the environment. | A cross-account role is the usual way to reach a bucket of another account, and the client has no `AssumeRole` of its own (§11.1). The client's SigV4 is the one every request already uses, so no second signer. A key is the source because the platform's chain already assumes a web identity role. |
| D64 | The call goes to `https://sts.<region>.amazonaws.com`, or to `endpoint` when one is set. Settings: `role_session_name` (default `brocanth`, 2 to 64 of `A-Z a-z 0-9 + = , . @ _ -`), `role_external_id` (plain text, empty for none), `role_duration` (900 to 43200 seconds, default 3600). A bad name or duration fails at `configure`. | A regional endpoint, as AWS recommends, in the bucket's region. An S3-compatible server with STS (MinIO) answers at its own URL. The external id guards against the confused deputy, and AWS says it is not a secret, so it is not a `.secret()` setting; the source key stays one. |
| D65 | The provider keeps the credentials and asks again when five minutes or less are left. One call at a time: a request that needs a credential while it renews waits for it. The expiry is the earlier of the one STS names and the one asked for. | Renewing before the expiry means no request signs with a credential that dies in flight. One call at a time keeps a burst of requests from making a burst of STS calls. The earlier expiry covers a clock that differs from STS's. |

Tests:

| Suite | Proven by |
|---|---|
| The call posts the role, the session name, the duration and the external id, signed with the source key for `sts` in the region; the answer's credentials and token are what a request signs with. | always (a local test server) |
| A credential with more than five minutes left is kept; one with less is renewed. | always (a local test server) |
| A role without a key, a duration outside 900 to 43200 and a bad session name fail at `configure` with `help:`. | always |
| A role from settings keeps the `Bucket` contract, signed URLs included (they carry `X-Amz-Security-Token`); a key the server does not know fails the probe with a `help:` line that names `role_arn`. | MinIO (its STS `AssumeRole`) |

What MinIO cannot prove: AWS's trust policy, the external id check and
`role_duration` against the role's maximum session. MinIO takes
`RoleArn` and `ExternalId` and does not check them. A real AWS account
proves them, once by hand.

### 12.3 The files index: a sweep, a change of owner, a total

The three follow §10.8 answers 4, 6 and 7.

| # | Decision | Reason |
|---|---|---|
| D66 | Two columns: `claimed_at` (NULL until a record takes the file) and `put_at` (the last put). `FileIndex::claim(store, key)` sets `claimed_at` and answers `false` when there is no row or no object. `storage-sweep` (generated with `commands`) reports the rows of each store that are unclaimed, not backfilled, and older than `[storage_index] sweep_after` since their last put; `--apply` deletes each object, its variants and its row. `sweep_after = 0`, the default, is off. | Answer 4: a claim the application calls, and an opt-in sweep of unclaimed rows older than a setting. A report first, as for the reconcile (answer 5). Off by default, because a sweep in an application that does not claim yet deletes every new file. |
| D67 | `sweep_after` is at least an hour. With the sweep on, a second put of the same bytes moves `put_at` to now (`ON CONFLICT … DO UPDATE`). The sweep locks each row (`FOR UPDATE SKIP LOCKED`), checks it again, deletes the object through the store below the wrap, then the row, in one transaction. A claim that comes after a sweep checks that the object is there. | The grace period covers an upload in flight. On a store that dedupes, an old unclaimed row can be the address of a new upload; the touch keeps it. The lock makes a claim or a put wait, or win. The check after the claim closes the last window: a put whose object the sweep deleted just before its row came back. The record then refuses the file instead of keeping a dead address. |
| D68 | A backfilled row is never swept. A table from before the sweep gains its two columns once, and each row it holds counts as claimed. Without the sweep, a put writes as before, with no `UPDATE`. | Neither the reconcile's rows nor the rows written before `claim` existed say whether a record holds them: the only safe answer is to keep them. A deployment whose database policies predate this change gives the writer no `UPDATE`, and an upload must not fail on a column only the sweep reads. |
| D69 | A change of owner: `FileIndex::set_owner`, a form on the tab's detail (`files.edit`), the call `FilesCall::Owner` on the wire, and the policy's `update` rule, staff only. Under `rls` the rule is `#[app_only]`, the request role gets the floor `.manual(Command::Update, SqlExpr::never())`, and `storage_index` gains `UPDATE`. An empty owner is nobody. | Answer 6: `UPDATE` for the writer role and a write rule, with no change to the table. The same shape as the delete (D50, §10.9): the tab checks the rule, the writer writes. Only staff, because an account that gives a file away gives it to somebody who did not ask. |
| D70 | A page answers `total`, the rows its filters match, counted up to 10,000 (`COUNT_CAP`), and `more` past it: `SELECT count(*) FROM (SELECT 1 … LIMIT 10001)`. The tab says "N files match" or "More than 10000 files match". | Answer 7 kept the cost off each page view. A capped count costs at most a scan of 10,001 index entries under the same `WHERE`, whatever the table's size, and staff see the number in the common case. |

Tests:

| Suite | Proven by |
|---|---|
| The sweep is off at 0 and refused under an hour; a report deletes nothing; `--apply` deletes the unclaimed row, its object and its variant, and keeps a claimed row, a backfilled row, a fresh row and a row put again; a claim of a swept file says no. | Postgres (own schema) |
| A claim of a row with no object says no, and the row goes. A table from before the sweep keeps its rows from it. | Postgres |
| A page counts its matches, on every page and with a filter, and stops at the cap; a change of owner moves a row between owners. | Postgres |
| On a forced table: the writer has `SELECT`, `INSERT`, `UPDATE`, `DELETE`; a request changes no row; an account cannot change an owner from the tab, staff can; the writer touches, claims and sweeps under row-level security. | Postgres, the RLS test |
| The generated module: `sweep_after`, `storage-sweep`, the `update` rule, the writer's `UPDATE`. | the `storage-index` golden and its generated run |

Upgrade note: a project with `rls` regenerates its policies with
`brocanth rls make <name>` before it sets `sweep_after`. The writer then
holds `UPDATE`. Until then, puts work as before (D68), and a claim, a
sweep or a change of owner fails with the database's error. The module
page says it where an upgrading user reads it
(`docs/modules/storage-index.md`, "Upgrading"): a config comment reaches
only a new project, because `brocanth add` never rewrites a key.

## 13. Streaming

Status: accepted and built (2026-12-05), all eight phases (§13.12; ADR
17 in `PLAN.md`). It answers the last item of §8:
"Streaming through `Storage` and the upload route". The owner accepted
the recommended answer to each question of §13.10, so D71 replaces D17.
The decisions number on from D70; the build added D90 to D106. Code
references in §13.0 to §13.11 are to `main` before the build.

What changed from the design as accepted, each with its decision: S3
keeps a head then a copy for create-only (D90); an Azure copy is done
when the call returns (D91); Postgres holds six caps, not three (D92);
the server keeps a stream's `content-length` (D93); the reader is push
and pull (D94); a stream's faults come at the first bad byte (D95); a
plan has its own timeouts and is a shared handle (D96, D97); the test
client streams (D98); the CSRF lift reads the fields before the guard
(D99); a waiting upload is a 503 after 30 s (D100); the slots are a
value in the configuration (D101); the generated `main` always hands the
plans over (D102); `ObjectStorage` holds its limit at 5 GiB (D103); a
failed upload deletes its own object (D104); `explain` shows the
settings, not a plan (D105); the staging sweep is a public function
(D106).

### 13.0 What buffers today

Every path below holds a whole object in memory at least once.

| Path | Where | What it holds |
|---|---|---|
| Request body | `brocanth-server/src/lib.rs:1085-1099` | `Limited::new(incoming, max_body).collect()`: the whole body, before any hook runs. One cap for every route (`MAX_BODY`, 16 MiB, `:145`) and one timeout for the whole body (`BODY_TIMEOUT`, 60 s, `:153`). |
| Bridge | `brocanth-server/src/bridge.rs:372` | `CoreRequest::new(body.to_vec())`: a second copy. The core request is `http::Request<Vec<u8>>` (`brocanth/src/plugin_hooks.rs:104`). |
| Multipart | `brocanth-input/src/multipart.rs:252`, `:324` | `FilePart` owns a `Vec<u8>` copy of the file. `parse_with` takes `&[u8]`. |
| CSRF lift | `brocanth-storage/src/routes.rs:884-910` | `Multipart::fields_only` reads the whole body a second time to find the token. |
| Upload | `routes.rs:520`, `:543-556` | `store.put(file.bytes(), ..)`. `max_bytes` must sit under `max_body` (`:361-366`). |
| `ObjectStorage::put_at` | `objects.rs:150-188` | `content.into()` copies the slice into `Bytes` (`bucket.rs`, `From<&[u8]> for Body`). |
| `Storage` | `storage.rs:91`, `:113`, `:198` | `&[u8]` in, `Vec<u8>` out. The module doc says why (`:35-40`). |
| Download | `routes.rs:692-713` | `meta`, then `get` whole, then `Body::from(Vec)`. A `HEAD` also reads the whole object and drops it (`:696`). No `Range`. |
| `FsBucket::get` | `fs_bucket.rs:340-366` | `read_to_end` of the range into one chunk. |
| `LocalDisk` | `local.rs:202`, `:324` | `get_blocking` reads whole; `write_atomic` writes a slice. |
| `PgStorage` | `postgres.rs:340-350` | one `bytea` value, 32 MiB default, 256 MiB ceiling (`:109`, `:117`). |
| Thumbnails | `variants.rs:142` | `store.get(key)` of the source, then the decode. |

So one upload of N bytes holds about 3N at its peak: the request `Vec`,
the `FilePart` and the `Bytes` copy. One download holds N, a `HEAD`
included.

What already streams:

- **`Bucket`.** `Body::Stream` (`bucket.rs:187`) and `GetObject.body`
  (`:361`) are `ByteStream`s (`:42`). `CloudBucket::put` reads up to
  `SINGLE_PUT_BYTES` (8 MiB, `cloud.rs:91`), then goes up in parts with
  `put_multipart_opts` and `WriteMultipart`, and aborts on a stream error
  or a size past the limit (`cloud.rs:849-948`). `CloudBucket::get` streams
  `GetResult::into_stream` (`cloud.rs:951-998`). `FsBucket::put` writes a
  stream to `tmp/` and renames (`fs_bucket.rs:252-336`).
- **The response.** `Body::Streaming` and `BodyStream` (`plugin_body.rs:90`,
  `:278`) are built (G1). Compression and conditional GET leave a stream
  and a `206` alone (`brocanth-middleware/src/compression.rs:12-26`, `:237`;
  `conditional_get.rs:144`).

What does not need whole bytes:

- **The files index.** `Indexed::record` reads `meta` after the put and
  writes size, type and filename (`index/indexed.rs:66-80`). It stores no
  content hash: the address is the hash, or a random value. The size is
  known when the put ends, and the row is written then.
- **The backoffice wire.** `FilesData` carries rows and a preview URL
  (D49), never bytes.
- **Sniffing.** `ContentType::sniff` reads at most 12 bytes
  (`meta.rs:84-100`).
- **The address.** SHA-256 and HMAC-SHA256 hash incrementally
  (`key.rs:133-136`).

What `object_store` 0.14.2 gives, read in the version in `Cargo.lock`:

| Fact | Evidence |
|---|---|
| `WriteMultipart::new` cuts 5 MiB parts. `put` spawns a part as soon as one is full, whatever is in flight. `wait_for_capacity(n)` is the backpressure. | `src/upload.rs:136-147`, `:167`, `:202-215` |
| `abort` stops the tasks and aborts the upload. Nothing aborts on drop: no `Drop` for `WriteMultipart` or for the S3, GCS or Azure upload. | `src/upload.rs:220-224`; `grep 'impl Drop'` finds only `local.rs` and `client/http/spawn.rs` |
| Azure's `abort` does nothing: uncommitted blocks expire after 7 days. | `src/azure/mod.rs:323-326`, `:430-434` |
| The S3 client says a crash can leave parts, and a lifecycle rule is the caller's job. | `src/aws/mod.rs:457-460` |
| A completed multipart upload on S3 overwrites: `CompleteMultipartMode::Overwrite`. | `src/aws/mod.rs:710` |
| `copy_opts` with `CopyMode::Create`: GCS sends `x-goog-if-generation-match: 0`, Azure `If-None-Match: *`. S3 needs `copy_if_not_exists` set, else `NotSupported`; its `multipart` mode copies no attributes. | `src/gcp/client.rs:575-594`, `src/azure/client.rs:1000-1002`, `src/aws/mod.rs:405-470`, `src/aws/precondition.rs:48-55` |
| S3 copy is one `CopyObject` call, so 5 GiB at most on AWS. Azure copy does not wait for `x-ms-copy-status`. | `src/aws/client.rs:651`, `src/azure/client.rs:944-1011` |
| `get_opts` takes a `GetRange` and answers `GetResult` with `meta`, `range`, `attributes`; `into_stream` is the body. | `src/lib.rs:1075`, `:1816-1831`, `:1891` |

hyper 1.12 (the lock's version) sends `100 Continue` only when the
handler first polls the body (`hyper/src/proto/h1/conn.rs`, the
`Reading::Continue` arm). A route that refuses before it reads makes the
client send nothing.

### 13.1 Goals and non-goals

Goals:

1. **Download streams.** The proxy route reads one chunk at a time. It
   answers `Range` with `206`. A `HEAD` reads no bytes.
2. **Upload streams.** The upload route reads the multipart body as it
   arrives and puts the file part as a stream. The route's own
   `max_bytes` is the limit, not `[server] max_body_bytes`.
3. **`Storage` streams.** A caller that is not the route (a job, an
   import, a command) puts and reads a stream through `Arc<dyn Storage>`,
   with the same rules: sniffed type, first upload owns the metadata,
   dedupe, the index row.
4. **Memory has a bound per request** that does not grow with the
   object: about 16 MiB for a cloud put, 1 MiB for a disk put, 1 MiB for
   any download (D77).
5. **No partial object is ever visible**, after any failure (D78).

Non-goals:

- **Server-side copy for callers.** Content addressing makes a copy the
  same address (`storage.rs`, "No copy or rename"). A copy exists only
  inside `ObjectStorage`, to publish a staged upload (D73, D88).
- **Resumable uploads** (tus, S3 presigned parts from the browser). A
  signed `Put` stays off `Storage` (§2.2).
- **Streaming thumbnails.** A decoder needs the whole source (D85).
- **Postgres streaming** (D76).
- **Multi-range responses** (`multipart/byteranges`) (D84).
- **Streaming request bodies for every handler.** The server change is
  general, but this design wires one user: `storage-routes` (question 6).

### 13.2 Decisions, one line each

| # | Decision | Reason |
|---|---|---|
| D71 | `Storage` gains four methods with defaults: `put_stream`, `put_stream_at`, `open`, and `streams`. The buffered methods stay required and unchanged. Replaces D17 when built. | Every current backend, decorator and test double compiles unchanged. A default that buffers is correct, only not bounded. Buffered defaults over streaming ones would break every implementor; defaults both ways recurse forever when neither is written. |
| D72 | Each decorator forwards the four methods: `Arc<T>` (`storage.rs:254`), `Deferred` (`deferred.rs:58`), `Indexed` (`index/indexed.rs:85`). The conformance suite asserts that `streams()` survives each wrap. | A decorator that keeps a default buffers in silence, and the memory bound is gone with no error. The check makes the omission fail a test. |
| D73 | A streamed put with a content address hashes and sniffs on the fly. `ObjectStorage` puts the stream at `incoming/<unix seconds>-<random hex>`, then at the end `Bucket::copy`s it create-only to `objects/<hash>` and deletes the staging object. `put_stream_at` (a random or caller key) streams straight to `objects/<key>`. `LocalDisk` writes to `tmp/` while it hashes, then links, as today. | The address is the hash of bytes that have not arrived yet, and a multipart upload names its path at the start. A copy inside the bucket costs no transfer through the application. The routes' default is `dedupe = false` (`routes.rs:222`), so most uploads take the straight path. |
| D74 | `Bucket` gains `copy(from, to, create_only)`. `FsBucket`: a hard link (create-only and atomic), with the check-then-rename fallback it already has. `CloudBucket`: `copy_opts`. On S3, create-only is a `head` then an overwrite, unless the phase 1 spike shows `If-None-Match: *` works on `CopyObject` (question 2). | `copy_opts` is the only server-side copy in the client. GCS and Azure have an atomic create-only copy; S3 has one only through a setting whose AWS form drops the attributes. Both copies hold the same bytes by construction, so the race on S3 can only change which upload's filename and declared type win. |
| D75 | `ObjectStorage` holds the first 512 bytes (or the whole stream, if shorter) before its first bucket call. The type, the disposition (D31) and the filename are fixed from them. | `put_multipart_opts` takes the attributes at the start. `sniff` needs 12 bytes; 512 leaves room for a later sniffer at no real cost. |
| D76 | `PgStorage` does not stream. It keeps the defaults: `put_stream` collects up to the smaller of the caller's limit and its own (32 MiB, ceiling 256 MiB) and refuses with `TooLarge` as soon as the count passes; `open` reads the value and answers one chunk. `streams()` is false. | Large objects stay rejected for the reasons in `postgres.rs:13-37`. Chunked rows are a new schema, a migration and a second read path, for a backend chosen for "one thing to back up", not for large files. The cap keeps the memory bounded: at most one cap per request. |
| D77 | The bound for a cloud put: 5 MiB parts, at most 2 in flight (`wait_for_capacity(2)`), and `SINGLE_PUT_BYTES` equal to the part size. So at most about 15 MiB per put (one part filling, two in flight). `FsBucket::get` and `LocalDisk::open` read 64 KiB chunks. | Today a cloud put can hold 8 MiB plus four 5 MiB parts in flight plus one filling: about 33 MiB (`cloud.rs:892`, `:939`). 5 MiB is the S3 and GCS minimum part. Two in flight keep one upload busy while the next part fills. |
| D78 | A failed or dropped streamed put leaves nothing visible and cleans what it can. A guard on the multipart writer spawns `abort` when it drops before `finish`. A guard on a temp file removes it on drop. A failed promote deletes the staging object. The backstops: a bucket lifecycle rule (AGENTS text), `storage-reconcile` reports and deletes staging objects older than a day, and `LocalDisk` and `FsBucket` remove `tmp/` files older than a day at open. | hyper drops the handler's future when the client leaves, and nothing in `object_store` aborts on drop. A process crash still leaks, so a sweep must exist. The time in the staging name gives the age with no change to `Listed` (`bucket.rs:353`). |
| D79 | The core gains `BodyPlans`: a list of (method, exact path, max bytes) that plugins fill at `configure`. The server reads it at the request head. A planned request gets an empty `Vec` body and a take-once `RequestStream` in its extensions. Every other request is collected under `max_body` as today. | The core request stays `http::Request<Vec<u8>>`, so no hook changes. The server must decide before it reads, and only a plugin knows which route takes a large body. An exact path keeps the rule simple to read in `brocanth explain`. |
| D80 | A streamed body has an idle timeout (30 s with no frame) and a total timeout (`[storage_routes] upload_timeout`, default 3600 s). Uploads in flight share a process-wide semaphore (`[storage_routes] max_concurrent_uploads`, default 8), taken before the first read. | The 60 s whole-body timeout cuts a large upload on a slow line. The idle timeout keeps the slowloris defence. A waiting upload does not read, so TCP holds the client back. The semaphore bounds the sum of D77 across uploads: 8 × 15 MiB. |
| D81 | `brocanth-input` gains a sans-IO multipart reader, `multipart::Reader`: `push(chunk)` answers events (field, file start, file bytes, file end, end), under the same `Limits` and `Fault`. `Multipart::parse_with` becomes a loop over it. | One grammar, not two that drift. Sans-IO keeps the crate free of a runtime, as the core is. The buffered tests then test the streaming reader too. |
| D82 | The upload route: the guard runs before the first byte; the file part streams into `put_stream` or `put_stream_at` with `max_bytes` as the limit; text fields before and after the file are kept (64 KiB in total); other file parts are read and dropped. For a streamed route the check `max_bytes <= max_body` (`routes.rs:361-366`) goes. | A refused upload costs no body (and no `100 Continue`). `return_to` may come after the file in a form, so fields after it must still count. Today the route ignores other files; dropping them as they pass keeps that, with no memory. |
| D83 | `CsrfLift` reads only the fields before the first file part. The generated form already puts the hidden token first; a token after the file is not lifted, and the CSRF check answers 403 with a `help:` line that says to put the token field before the file input. The reader's state goes back into the extension for the upload hook. | The body can be read once. A browser sends fields in document order. A header (`fetch`) still works as today. |
| D84 | Download: one `open` call (head and stream in one request on a cloud), `Body::Streaming`, `Content-Length` from the head. One `bytes=` range answers `206` with `Content-Range`; a suffix range (`-500`) works; `If-Range` with the strong ETag works; several ranges answer `200` whole; a range past the end answers `416` with `Content-Range: bytes */<size>`. Every proxy answer says `Accept-Ranges: bytes`. `HEAD` reads `meta` only. The redirect (D28 to D34) does not change. | RFC 9110 lets a server ignore a multi-range request. Video players and resumed downloads ask one range. The address is the content, so the ETag is strong and `If-Range` is exact. |
| D85 | Thumbnails stay buffered. The route reads `meta` first and refuses a source over `MAX_SOURCE_BYTES` (64 MiB) with 413 before it reads a byte. | The decoder needs the whole image. With streaming uploads a source can be gigabytes; today the pixel cap stops the decode, but only after `get` (`variants.rs:142`). |
| D86 | The files index and the backoffice wire do not change. `Indexed` forwards the streaming methods and records after the put ends, from `meta`. | The index stores no hash and reads the size after the put (§13.0). The wire carries no bytes. |
| D87 | A streamed object is at most 5 GiB. `max_object_bytes` and `[storage_routes] max_bytes` accept up to that ceiling. The defaults do not change (64 MiB, 2 MiB). | S3 `CopyObject` stops at 5 GiB, and D73 copies. One ceiling for every cloud keeps a store swap from changing what fits. |
| D88 | `Storage` gains no `copy`. `Bucket::copy` is for `ObjectStorage` and code that owns a prefix. | Under content addressing a copy is the same address (`storage.rs:35-46`). |
| D89 | A download stream keeps the default `BodyStream::finish` (end when done). A stop cuts it at the drain budget. | A file that stops halfway is a broken file, so it should end if it can. A client that was cut resumes with `Range` (D84). |
| D90 | S3 keeps the create-only copy of D74: a `head`, then a copy that replaces. `copy_if_not_exists` stays unset. (Phase 1 spike, 2026-12-05.) | MinIO (the pinned image) takes a `CopyObject` with `If-None-Match: *` onto a taken key and replaces the object (`tests.rs`, `minio_ignores_if_none_match_on_a_copy`). Question 2 asked that both MinIO and AWS refuse it; MinIO does not, so AWS was not tried. |
| D91 | An Azure copy is taken as done when the call returns. `CloudBucket::copy` does not poll `x-ms-copy-status`. (Phase 1 spike, 2026-12-05.) | Azurite answers `x-ms-copy-status: success` at once for a copy inside one account, with the whole object in place (`an_azure_copy_is_done_when_it_returns`). Real Azure was not tried: no test credentials. If it answers `pending` for a copy inside one account, a read soon after the promote can fail, so this stays open for a check by hand. |
| D92 | The memory test holds `PgStorage` to six caps, not the three of §13.8, for a put and for a read at the cap. The source of `stream_memory.rs` allocates each chunk afresh, where §13.8 reused one shared chunk. | Measured with sqlx 0.9: a buffered put of one cap peaks at about five caps, a read at about four. The driver's buffers are most of it, and the buffered `put` costs the same without a stream. D76 needs a bound that is a multiple of the cap, and six caps is one. A fresh chunk per poll is what a socket gives; a store that kept the chunks without a copy would pass with a shared one and fails with fresh ones. |
| D93 | `brocanth-server` keeps the `content-length` a streaming response states (`bridge::from_core`); it still drops it from a buffered one, and drops `transfer-encoding` always. A `HEAD` of a file answers an empty stream with the length. | D84 sends `Content-Length` with a streamed body, and `from_core` dropped it from every core response, so a download went out `chunked` with no size. A `HEAD` with an empty buffered body went out as `content-length: 0`, today as well. hyper frames an unknown-size body by a stated `content-length`, and keeps it for a `HEAD`. No hook rewrites a stream's bytes; one that wraps a stream removes the header. |
| D94 | `multipart::Reader` is push and pull: `push(chunk)` adds bytes, `close()` marks the end, and `next()` answers one event or `Ok(None)` for "push more". A file's bytes are lent (`Event::Bytes(&[u8])`) until the next call. (Phase 5, 2026-12-05.) | D81 had `push` answer the events. An answer from `push` must own its bytes, so each chunk is copied once more; a pull lends them from the reader's own buffer. The caller's loop is the same: push, then `while let Some(event) = reader.next()?`. |
| D95 | The reader answers a fault at the first byte that breaks a rule. Two faults differ from the buffered parser of before: `BodyTooLarge` comes at the byte that passes the total, with the count pushed so far; and a file is `FileTooLarge` at the byte that passes `file_bytes`, also in a body that would later prove truncated. `parse_with` keeps its old answers: it checks the whole length first, and for a file over the cap it answers `Truncated` when no delimiter follows in the body. (Phase 5, 2026-12-05.) | A stream has no end in hand, and to wait for one would hold or read gigabytes before a 413. A buffered caller keeps the same fault for the same body, as the task asked: the old parser is kept as the test oracle and every sample, split anywhere, answers alike. |
| D96 | A `BodyPlan` carries its own timeouts: idle (default 30 s, `BODY_IDLE`) and total (default 3600 s, `BODY_TOTAL`, question 10). Both start at the stream's first poll, not at the request head. The server's `body_timeout` does not apply to a planned route. (Phase 4, 2026-12-05.) | The server has no settings of its own, so `[storage_routes] upload_timeout` reaches it through the plan the storage plugin writes (phase 6). A timer from the head would cut a route that waits for its upload slot (D80) before it reads, and a client that waits for `100 Continue` would fail its first poll at once. |
| D97 | `BodyPlans` is a shared handle, like `Readiness`. A plugin adds to it at any build stage (`Lifecycle::body_plans`), and code adds to it after the build (`App::body_plans`); a clone the server took sees each addition. A plan for the same method and path replaces the old one. `bridge::Bridge::serve` hands the application's plans to its `Server`. (Phase 4, 2026-12-05.) | A route source is mounted after the build, at a prefix the plugin may not know at `configure`. A shared list lets the mount add the plan, and keeps the server's read one lock per request head. The generated `main` line (§13.4 item 4) is phase 6, with the goldens. |
| D98 | `TestClient` builds a planned request as the server does: an empty `Vec` and a `RequestBody` stream counted against the plan. `TestRequest::body_in_chunks` sets the chunks; a plain `body` is one chunk. An unplanned route gets the chunks joined. It does not answer the early 413 on `Content-Length`. (Phase 4, 2026-12-05.) | §13.4 had the test client always send a `Vec` and the route fall back to it. Then a route test would never drive the stream path the wire takes. A route that reads `RequestBody::take` first and falls back to `RequestBody::once(body)` passes both ways. |
| D99 | For a plain form, the CSRF lift reads the fields before the first file part (64 KiB at most) before the upload guard runs, and leaves the reader in the request for the upload. So the guard runs before the first byte of the file, not before the first byte of the body. A fetch caller that sends the header has nothing read before the guard. The CSRF check, not the lift, refuses a multipart post with no token before its file: 403, with a `help:` line that says to put the field before the file input. (Phase 6, 2026-12-05.) | The CSRF check runs before the guard (`Phase::Guard`, then `Phase::Cache`), and it needs the token, so the token must be read first. D82 asked that a refused upload cost no body; it now costs at most the fields. The check refuses, so `[csrf] exempt` still lets an upload with no token through, which a refusal in the lift would break. |
| D100 | An upload that waits for a slot longer than `UploadSlots::wait` (30 s, the idle timeout) answers 503 with `Retry-After` and a `help:` line. Until then it waits, and reads nothing. (Phase 6, 2026-12-05.) | Question 4: the ninth upload waits and does not fail. But the body's timers start at its first poll (D96), so with no limit a queue that never moves holds each waiting connection for ever. 30 s keeps a short queue a wait and makes a stuck one a clear answer. |
| D101 | The slots are an `UploadSlots` value in `RoutesConfig` (default 8), shared by clone, beside `upload_timeout` (default 3600 s). The routes of each named store copy the default store's configuration, so all of them share one set of slots. (Phase 6, 2026-12-05.) | D80 asks for one bound per process. A value in the configuration needs no global, and a test gets slots of its own. |
| D102 | The generated `main` always calls `.with_body_plans(…)`, with or without `storage-routes`. `RoutesConfig::server_max_body` stays, not read and deprecated: its note says to remove it and to add that line to `main`. (Phase 6, 2026-12-05.) | Question 6 made `BodyPlans` public for an application's own routes, so the line must be there before the first plan, not added by one module. A project generated before keeps compiling, and the warning names the one line it needs to stream. |
| D103 | The 5 GiB ceiling: `FileRoutes::new` refuses a `max_bytes` above `MAX_STREAM_BYTES` with a `help:` line. `ObjectStorage::with_max_object_bytes` holds a larger limit at the ceiling, and `LocalDisk` caps a streamed put at it. The setting notes say so. (Phase 6, 2026-12-05.) | Question 5. `with_max_object_bytes` returns `Self`, so a refusal there would change its signature and each generated cloud plugin. Above 5 GiB a streamed put with a content address cannot be published on S3, so no larger value can work. |
| D104 | When an upload fails after its file is stored (fields past 64 KiB after the file, a body that breaks after it), the route deletes the object if it has an address of its own. A deduped address stays. (Phase 6, 2026-12-05.) | The client got an error and holds no link, so the object has no holder. A deduped address may also be another upload's, so a delete could remove a file somebody holds (the reason `dedupe` is off by default). |
| D105 | `brocanth explain` shows no body plan of its own. It shows `max_bytes`, `upload_timeout` and `max_concurrent_uploads` as settings, and the `answer` hook says the body streams. (Phase 6, 2026-12-05.) | `explain` reads the manifests and builds nothing (`commands/explain.rs`); the plan is made at run time, from the settings it already shows. §13.11 had it show the plan. |
| D106 | The staging sweep is a public function, `objects::sweep_staging(bucket, older_than, delete)`. `storage-reconcile` calls it for each store listed from a bucket, reports what is older than a day (`STAGING_STALE`), and deletes it with `--apply`. The `tmp/` sweep at open goes by each file's last change, since a temporary name holds no time. (Phase 7, 2026-12-05.) | `storage-reconcile` exists only with `storage-index`. A project without the index calls the function from a job, or relies on the bucket's rule. `--apply` already means "repair what the report found" (D43), so it needs no flag of its own. |

### 13.3 The `Storage` change

```rust
/// What `open` answers: the object's metadata, the bytes it covers, and
/// the body.
pub struct Opened {
    pub meta: ObjectMeta,
    pub range: std::ops::Range<u64>,
    pub body: ByteStream,
}

#[async_trait]
pub trait Storage: Send + Sync + 'static {
    // … every current method, unchanged …

    /// Stores a stream at the address its bytes hash to. At most
    /// `max_bytes`; past it, `TooLarge`, and nothing is stored.
    async fn put_stream(&self, body: ByteStream, about: &ObjectInfo, max_bytes: u64)
        -> Result<ObjectKey, StorageError> {
        let bytes = collect(body, max_bytes).await?; // stops at max_bytes + 1
        self.put(&bytes, about).await
    }

    /// The same at a caller's address (`ObjectKey::random`).
    async fn put_stream_at(&self, key: &ObjectKey, body: ByteStream, about: &ObjectInfo,
        max_bytes: u64) -> Result<(), StorageError> {
        let bytes = collect(body, max_bytes).await?;
        self.put_at(key, &bytes, about).await
    }

    /// Opens an object, or the part `range` covers, as a stream.
    async fn open(&self, key: &ObjectKey, range: Option<ByteRange>)
        -> Result<Opened, StorageError> {
        let meta = self.meta(key).await?;
        let (range, bytes) = match range {
            Some(r) => (r.within(meta.size)?, self.get_range(key, r).await?),
            None => (0..meta.size, self.get(key).await?),
        };
        Ok(Opened { meta, range, body: once(bytes.into()) })
    }

    /// True when the methods above hold a bounded amount in memory.
    fn streams(&self) -> bool { false }
}
```

- **Object-safe.** No generic method; `ByteStream` is already a boxed
  `dyn Stream` (`bucket.rs:42`); `async_trait` boxes the futures.
- **Backward compatible.** A backend that does nothing gets correct,
  buffering behaviour. `put` and `get` stay for small objects and every
  current caller.
- **`max_bytes` is the caller's.** A backend applies its own limit too
  (`ObjectStorage::max_object_bytes`, `PgStorage`'s cap) and refuses at the
  smaller one.

Per backend:

| Backend | `put_stream` | `put_stream_at` | `open` | `streams()` |
|---|---|---|---|---|
| `ObjectStorage<CloudBucket>` (S3, GCS, Azure) | peek 512 B (D75), hash on the fly, `Bucket::put` with `Body::Stream` to `incoming/…`; at the end `head(objects/<hash>)`: there, delete staging (dedupe); not there, `copy` create-only, delete staging. `Exists` on copy is success (the first upload won). | peek, `head` (there: answer `Ok`), `Bucket::put` streamed to `objects/<key>`, create-only | `Bucket::get` with the range: one request; `meta` from the head (the mapping of `objects.rs:206-221`) | true |
| `ObjectStorage<FsBucket>` | as above; `copy` is a hard link, so the promote moves no data | as above | `FsBucket::get` in 64 KiB chunks (D77) | true |
| `LocalDisk` | write chunks to `tmp/<random>` on the blocking pool while hashing; at the end the same link or rename publish as `write_atomic` (`local.rs:324`), sidecar first as today | the same, with the key given | open the file, seek, read 64 KiB chunks | true |
| `PgStorage` | default (D76) | default | default | false |
| `Deferred`, `Indexed`, `Arc<T>` | forward (D72); `Indexed` records after the inner call ends | forward | forward | forward |

`CloudBucket::put` changes in three places (`cloud.rs:849-948`):
`SINGLE_PUT_BYTES` becomes 5 MiB, `wait_for_capacity(4)` becomes 2, and
the `WriteMultipart` sits in a guard whose `Drop` spawns its `abort` on
the current runtime when `finish` did not run (D78). The
`wait_for_capacity` error path also aborts (today it returns without an
abort, `cloud.rs:939-941`).

`FsBucket::put` (`fs_bucket.rs:252-336`) holds the temp path in a guard
that removes the file on drop. Today a dropped future leaves the file.

### 13.4 The request side

Today a handler cannot read a body as a stream: the server collects it
before it builds the `Request` (`lib.rs:1085`), and the core type is a
`Vec`. The change, in four parts:

1. **Core (`brocanth`, `plugin_body.rs`).** `BodyPlans` (method, exact
   path, `max_bytes`) and `RequestStream`, a poll trait like `BodyStream`
   (`poll_chunk(&mut self, cx) -> Chunk`), so the core gains no
   dependency. `RequestBody::take(&Request) -> Option<Box<dyn
   RequestStream>>` reads it from the extensions. The extension holds
   `Arc<Mutex<Option<…>>>`, because `http::Extensions` needs `Clone +
   Send + Sync`. `App::body_plans()` sits beside `App::streams()`
   (`plugin_app.rs:1239`).
2. **Server (`brocanth-server`).** `Server::with_body_plans(plans)`
   beside `with_streams` (`lib.rs:579`). In `read` (`lib.rs:1066`): when
   a plan matches the method and path, the body is not collected.
   `Request` gains `stream: Option<…>` over hyper's `Incoming`: it counts
   bytes against the plan's limit, applies the idle timeout (D80), and
   turns `Bytes` into `Vec<u8>` with `Vec::from` (no copy when the
   buffer is unique). A `Content-Length` above the plan's limit is 413
   at once. `to_core` (`bridge.rs:356-372`) moves the stream into the
   extension. The 413, 400 and 408 that `read` answers today come from
   the route instead, through the error the stream yields.
3. **Input (`brocanth-input`).** `multipart::Reader` (D81). It holds one
   partial header block and a boundary's worth of look-behind, so its
   memory is the chunk plus about 1 KiB.
4. **Generated `main`.** `.with_body_plans(app.core.body_plans().clone())`
   after `.max_body(…)` (`brocanth-cli/src/commands/create.rs:2825`), and
   the same in `bridge.rs` for a hand-written `main`.

**Backpressure** is hyper's: nothing reads the socket until the reader
polls, and `WriteMultipart::wait_for_capacity(2)` holds the reader while
two parts are in flight. **`max_body` per route** is the plan's
`max_bytes`: `max_bytes + 64 KiB` for the upload route (the file, the
fields, the boundaries; the same margin as `routes.rs:499-509`).

**Tests that build requests by hand** (`brocanth-test`) send a `Vec`
body. The upload hook reads `RequestBody::take` and falls back to the
`Vec` as one chunk, so every current route test runs unchanged.
`TestClient` gains a way to send a body in chunks.

### 13.5 The response side

```text
GET /files/<address>?token=…        token, thumb and fmt checks as today
  redirect store, GET, no thumb  -> 307 (unchanged, D28-D34)
  HEAD                           -> meta only; 200 with Content-Length, Accept-Ranges
  Range: bytes=a-b, If-Range ok  -> open(key, Some(range)); 206, Content-Range: bytes a-b/size
  Range past the end             -> 416, Content-Range: bytes */size
  several ranges, or If-Range no -> open(key, None); 200
  otherwise                      -> open(key, None); 200, Content-Length: size
```

- The body is `Body::stream(StorageBody(opened.body))`: an adapter from
  `ByteStream` to `BodyStream`. It maps a chunk error to `StreamError`;
  the transport then closes the connection, and the client sees a short
  body against its `Content-Length`.
- The headers stay as `routes.rs:713-740` sets them: the type rule,
  `nosniff`, `attachment` and `sandbox` for a non-image, the ETag and the
  cache line. `If-None-Match` still answers 304 first.
- A `206` carries the same `Content-Type` and `Content-Disposition` as a
  `200`. Compression never touches it (`compression.rs:237`).
- `?thumb=` stays buffered (D85): a variant is small and this process's own.

### 13.6 What depends on whole bytes, decided

| Need | Today | Decision |
|---|---|---|
| Content address (dedupe) | `ObjectKey::of(content)` (`key.rs:133`) | hash on the fly; staging plus copy (D73) |
| Keyed address | `ObjectKey::keyed` (HMAC) | the same; HMAC is incremental |
| Content-type sniffing | `ContentType::resolve(content, ..)` | the first 512 bytes (D75) |
| Size limit | `content.len()` before the put | counted per chunk; `TooLarge` the moment it passes |
| Files index | `meta` after the put | unchanged (D86) |
| Thumbnails, `image` | `store.get` whole | stay buffered, source capped by `meta` first (D85) |
| Backoffice wire | carries no bytes | unchanged (D86) |
| Signed redirect | no bytes through the process | unchanged |
| Postgres | one `bytea` | stays buffered, capped (D76) |

### 13.7 Failure modes

| Event | What happens | What stays |
|---|---|---|
| Client leaves mid-upload | hyper drops the handler; the writer guard spawns `abort`; the temp file guard removes the file | nothing visible. On Azure the uncommitted blocks expire in 7 days. |
| Client sends past `max_bytes` | the count passes the limit: `TooLarge`, abort, 413; the server closes the connection (the body is unread) | nothing |
| Stream error from the client (bad chunking) | the error goes up the stream: abort, 400 | nothing |
| Idle 30 s, or past `upload_timeout` | the stream yields a timeout: abort, 408 with `connection: close` | nothing |
| Backend error on a part | `WriteMultipart` fails; `finish` aborts (`upload.rs:232-235`); the route answers 503 with `help:` | nothing |
| Crash between the last part and `complete` | the process is gone | an incomplete multipart upload: the lifecycle rule takes it |
| Crash between `complete` and the promote | the staging object is complete | `incoming/…`: `storage-reconcile` reports it; `--apply` deletes it after a day |
| Crash between the promote and the staging delete | the object is published | the staging copy: as above |
| Crash between the put and the index row | as §10.3 | an object with no row: `--apply` |
| Backend error mid-download | headers are sent; the stream yields an error; the transport closes | the client has a short body and resumes with `Range` |
| Stop during a download | drain budget, then the transport drops the stream (D89) | as above |
| Two identical uploads promote together | GCS, Azure: one copy wins, the other gets `Exists`, which is success. S3: both copies land; the bytes are equal | the metadata of one of them (D74) |

**Abandoned multipart uploads.** An explicit abort covers every failure
the process sees. It cannot cover a crash. The backstop is the bucket's
own rule: S3 and GCS `AbortIncompleteMultipartUpload` after one day, and
an `incoming/` prefix rule (delete after one day) on S3, GCS and Azure.
The application cannot read a bucket's lifecycle with the credentials it
has, so `check --deploy` cannot check it. The AGENTS section of
`storage-s3`, `storage-gcs` and `storage-azure` says to set it, and the
sweep in `storage-reconcile` covers `incoming/` without it.

### 13.8 Tests

Rows added to §7:

| Suite | Adds | Backends |
|---|---|---|
| `Storage` conformance | `put_stream` of 20 MiB in odd-sized chunks gives the address `put` gives for the same bytes | every backend |
| | the type is sniffed from a stream whose first chunk is 3 bytes; the disposition (D31) is stored | every backend; disposition on clouds |
| | a stream past `max_bytes` is `TooLarge`; `exists` is false; `incoming/` is empty | every backend |
| | a stream that yields an error mid-way: the error comes back; nothing visible; `incoming/` empty | every backend |
| | a second `put_stream` of the same bytes keeps the first filename (first owner) | every backend |
| | `put_stream_at` streams to the key; a second one at that key is a no-op | every backend |
| | `open` with no range, a bounded range, an open range, and a range past the end (`InvalidRange`) | every backend |
| | `streams()` is true through `Arc`, `Deferred` and `Indexed` for `ObjectStorage` and `LocalDisk`, false for `PgStorage` | always; Postgres with its variable |
| `Bucket` conformance | `copy` create-only: a copy to a free path; `Exists` on a taken path (not S3 unless the spike passes); the attributes survive the copy | `FsBucket`, MinIO, fake-gcs-server (no create-only, §7), Azurite |
| unit (`cloud.rs`) | a writer dropped before `finish` calls `abort` once; a `wait_for_capacity` error aborts | always: an `object_store::memory::InMemory` behind a counting wrapper |
| unit (`fs_bucket.rs`, `local.rs`) | a dropped put leaves no file in `tmp/`; `open` removes `tmp/` files older than a day and keeps newer ones | always |
| reconcile | `incoming/` objects older than a day are reported and, with `--apply`, deleted; newer ones stay | disk; MinIO, GCS, Azurite with their variables |
| multipart (`brocanth-input`) | the reader and `parse_with` agree on every current test body, fed one byte at a time and in random splits; every `Fault` at the same point | always |
| server | a planned route gets no collected body; `Content-Length` over the plan is 413 at once; over the plan while streaming is 413 from the route; idle past 30 s is 408; an unplanned route keeps `max_body`; a guard refusal sends no `100 Continue` and reads no body | always |
| routes (`brocanth-test`) | `206` for `bytes=0-9`, `bytes=-10`, `bytes=10-`; `416` past the end; `If-Range` with another ETag answers `200`; two ranges answer `200`; `HEAD` calls no `get` (a counting store); `Accept-Ranges`; the token, CSRF, `return_to` after the file; a token after the file is 403 with `help:`; a second file part is dropped | always |
| CLI | goldens gain `upload_timeout` and `max_concurrent_uploads` under `[storage_routes]` and the `with_body_plans` line in `main`; one generated run of the `storage-s3-redirect` and `storage-index` shapes | always; generated run per the scoped rule |

**How the memory bound is proven.** A test binary of its own,
`crates/brocanth-storage/tests/stream_memory.rs`, installs a
`#[global_allocator]` that wraps `System` and counts live bytes and the
peak. nextest runs each test in its own process, so each test has its own
peak. Each test warms up (one small put and get), resets the peak, then
moves 256 MiB from a generator that yields one shared 64 KiB `Bytes`
again and again (so the source allocates nothing), and reads it back
through `open` into a hasher. Assertions on peak minus baseline:

| Backend | Put bound | Open bound |
|---|---|---|
| `LocalDisk`, `ObjectStorage<FsBucket>` | 1 MiB | 1 MiB |
| `ObjectStorage` on MinIO, fake-gcs-server, Azurite | 24 MiB (15 MiB of parts plus the HTTP client) | 4 MiB |
| `PgStorage` | `TooLarge` past the cap; a put at the cap peaks under 3 × cap | under 3 × cap |

A second binary, `tests/upload_memory.rs`, starts a real
`brocanth_server::Server` with `FileRoutes` on a disk store, sends a
256 MiB multipart body from a hyper client with a streamed body, and
asserts the peak under 4 MiB, the stored size and the address. It also
sends 8 MiB to a route with `max_bytes = 2 MiB` and checks that the 413
comes after about 2 MiB was read. The nightly job runs the cloud rows at
1 GiB. An RSS check was rejected: it counts the pages the allocator keeps
and the test harness, and it varies by platform.

### 13.9 Options considered

**How a content-addressed stream finds its address.**

| Option | For | Against |
|---|---|---|
| **Stage in the bucket, then copy (recommended, D73)** | Memory stays bounded; no local disk; the copy runs inside the provider; the same code on every cloud | One extra request and one delete per new object; S3 copy stops at 5 GiB; S3 create-only copy is a head then an overwrite; an Azure copy may report pending (spike in phase 1) |
| Spool to a local temp file, then upload with create-only | No copy; an atomic create-only single put up to the threshold | Needs disk equal to the object; on Cloud Run `/tmp` is memory; the upload starts only after the client finished, so latency doubles |
| Buffer whole in memory | No new code | The problem this design exists to solve |
| No dedupe for a stream: always a random address | Simplest; streams straight | `put_stream` would mean something other than `put`; a project that dedupes loses it for large files |

**How the server hands a body to a handler.**

| Option | For | Against |
|---|---|---|
| **A plan per route, a stream in an extension (recommended, D79)** | No hook signature changes; the core type stays; opt-in per route; default unchanged | The server must know the route at the head: an exact path match only |
| `http::Request<RequestBody>` with `Buffered` and `Streaming`, as the response has | The general shape; every handler could stream | Every request hook and handler reads `body()` as a `Vec` today; a large change for one route |
| A side handler before the pipeline | Small | Skips auth, CSRF, rate limits and the guard's session: the security rules live in the pipeline |

**Postgres.**

| Option | For | Against |
|---|---|---|
| **Stay buffered with the cap (recommended, D76)** | No schema change; the cap bounds memory; `streams()` says false | Objects over 256 MiB need another backend |
| Chunked rows (`brocanth_object_chunks`) | Streams both ways; transactional; RLS and `pg_dump` cover it | A new table and migration, a second read path, dedupe through a rename in SQL |
| Large objects | Stream and seek | Rejected in `postgres.rs:13-29`: outside RLS and grants, leaks on a missed `lo_unlink` |

**The trait shape.**

| Option | For | Against |
|---|---|---|
| **New streaming methods, buffered defaults (recommended, D71)** | Every implementor compiles; opt-in per backend | A decorator that forgets to forward buffers in silence; D72's test covers it |
| Streaming methods required, buffered ones defaults | The clean end state | Breaks `LocalDisk`, `PgStorage`, `Deferred`, `Indexed` and every test double at once |
| Code that streams uses `Bucket` (D17, today) | No change | Skips the sniffing, the first-owner rule and the index; no `LocalDisk` or Postgres |

### 13.10 Questions answered by the owner

The owner took each recommended answer below (2026-12-05).

1. **Staging plus copy for a dedupe stream.** Recommended: yes (D73).
   Trade-off: an extra request and a delete per new object, a 5 GiB cap
   on S3, and a staging prefix to sweep. Spooling to disk avoids the copy
   and needs a disk the size of the file.
2. **Create-only copy on S3.** Recommended: a `head` then an overwrite,
   unless the phase 1 spike shows that MinIO and AWS both refuse a
   `CopyObject` with `If-None-Match: *` on a taken key; then set
   `copy_if_not_exists` to that header. Trade-off: in the race, the later
   upload's filename and declared type can win on S3, for objects whose
   bytes are equal.
3. **Postgres stays buffered.** Recommended: yes (D76). Trade-off: a
   `storage-db` project keeps a 256 MiB ceiling per object.
4. **`max_concurrent_uploads` default.** Recommended: 8. Trade-off: the
   ninth upload waits (it does not fail) while 8 run; 8 × 15 MiB is
   120 MiB of parts at most.
5. **5 GiB ceiling for every backend.** Recommended: yes (D87).
   Trade-off: a disk or Azure store could go further; one ceiling keeps a
   store swap from changing what fits.
6. **Streaming bodies for application handlers.** Recommended: make
   `BodyPlans` and `multipart::Reader` public, document them, and wire
   only `storage-routes` now. Trade-off: no scaffold helps an application
   that wants its own streamed route until a later item.
7. **The CSRF token before the file.** Recommended: yes (D83). Trade-off:
   a hand-written form with the token after the file input fails with a
   403 and a `help:` line, where it works today.
8. **The lifecycle rule.** Recommended: AGENTS text for each cloud module,
   and the `storage-reconcile` sweep of `incoming/`; no write to a bucket
   policy. Trade-off: incomplete multipart parts after a crash cost money
   until somebody sets the rule.
9. **A minimum upload rate.** Recommended: no; the idle timeout, the total
   timeout and the semaphore are enough. Trade-off: a client that sends
   one byte every 29 s holds an upload slot up to `upload_timeout`.
10. **`upload_timeout` default.** Recommended: 3600 s. Trade-off: 5 GiB in
    an hour needs about 12 Mbit/s; a slower client must raise it.

### 13.11 Phases

| Phase | Work | Tests it adds | Hours |
|---|---|---|---|
| 1 (built) | Library: `Opened`, the four methods and their defaults; forwarding in `Arc`, `Deferred`, `Indexed`; `Bucket::copy` (`FsBucket`, `CloudBucket`); `ObjectStorage` streaming put (peek, hash, staging, promote) and `open`; `LocalDisk` streaming put and `open`; `FsBucket::get` in chunks; `CloudBucket` part size, concurrency, abort guard; temp file guards. Spikes: S3 `If-None-Match` on `CopyObject` (MinIO; AWS by hand), Azure copy status on Azurite. | `Storage` and `Bucket` conformance rows; the abort and temp-file unit tests | 18-22 |
| 2 (built) | Memory tests: the counting allocator binary, the generator, the bounds per backend. | `stream_memory.rs` | 4-6 |
| 3 (built) | Download route: `open`, `Range`, `206`, `416`, `If-Range`, `Accept-Ranges`, `HEAD` from `meta`, the `BodyStream` adapter; thumbnail source cap (D85). | route rows for ranges and `HEAD` | 8-10 |
| 4 (built) | Core and server: `BodyPlans`, `RequestStream`, `RequestBody::take`; `Server::with_body_plans`, the streamed `read`, idle timeout, early 413; the bridge; `TestClient` chunks. | server rows | 12-16 |
| 5 (built) | Input: `multipart::Reader`; `parse_with` and `fields_only` over it. | the agreement test, byte by byte and in random splits | 8-10 |
| 6 (built) | Upload route: the plan from `FileRoutes`, `CsrfLift` on the prefix, the streamed upload into `put_stream` and `put_stream_at`, the semaphore, `upload_timeout`, `max_concurrent_uploads`; the generator (settings, `main` line), goldens, `brocanth explain` shows the plan. | route rows for uploads; `upload_memory.rs`; CLI goldens; generated runs of two shapes | 12-14 |
| 7 (built) | Cleanup: `incoming/` in `storage-reconcile`; `tmp/` sweep at open; AGENTS lifecycle text for S3, GCS, Azure. | reconcile and sweep rows | 5-7 |
| 8 (built) | Docs: §0 rows, D17 marked replaced, ADR 17 in `PLAN.md`, `docs/modules/storage*.md`, the `storage.rs` module doc, the `postgres.rs` doc. | `docs_check`, `readme` | 3 |
| | Total | | 70-88 |

Phases 1 to 3 need no server change and ship first: they give `Storage`
streaming to code that is not the route, and bounded, ranged downloads.
Phases 4 and 5 do not depend on each other. Phase 6 needs 1, 4 and 5.

### 13.12 Built: what the code chose

Phase 1 is built (2026-12-05).

- **`Storage`** has `Opened`, `put_stream`, `put_stream_at`, `open` and
  `streams`, with the defaults of §13.3. `storage::collect` is the
  buffered read the defaults use: it stops at the chunk that passes the
  limit. `PgStorage` keeps the defaults but caps the read at its own limit
  (D76).
- **Wrappers.** `Arc<T>`, `Deferred` and `Indexed` forward the four
  methods. `src/tests/streams.rs` wraps a probe store that logs
  each call, and fails when a wrapper reaches a buffered method in place
  of a streaming one, or when `streams()` does not pass through (D72).
- **`Bucket::copy`** has a default (a get, then a streamed put), so a
  bucket of an application's own keeps compiling. `FsBucket` links;
  `CloudBucket` copies on the server (D90, D91).
- **The staging guard.** A `put_stream` future dropped between the
  upload and the promote spawns the delete of its staging object.
- **The emulators.** fake-gcs-server drops the media type and the
  metadata on a copy, where real GCS keeps them. The conformance flag
  `Can::copies` is `false` for it, so the GCS run checks the bytes of a
  copy and of a streamed put with a content address, and checks the sniff
  through `put_stream_at`. It still has no multipart API, so its streams
  stay under one part (300 KiB); S3, Azure, the disks and Postgres move
  20 MiB.

Phase 2 is built (2026-12-05). `tests/stream_memory.rs` counts live
bytes with a global allocator. Measured at 256 MiB:

| Backend | Put peak | Open peak | Bound |
|---|---|---|---|
| `LocalDisk` | 65 KiB | 64 KiB | 1 MiB |
| `ObjectStorage<FsBucket>` | 128 KiB | 64 KiB | 1 MiB |
| `ObjectStorage` on MinIO | 13.1 MiB | 1.2 MiB | 24 MiB, 4 MiB |
| `ObjectStorage` on Azurite | 13.1 MiB | 1.1 MiB | 24 MiB, 4 MiB |
| fake-gcs-server, open of 32 MiB (no multipart put) | | 1.2 MiB | 4 MiB |
| `PgStorage`, 8 MiB cap | about 5 caps | about 4 caps | 6 caps (D92) |

A test that wraps `LocalDisk` and keeps the buffered default fails the
disk bound, so the bound catches a store that buffers.
`BROCANTH_STREAM_MEMORY_MIB` sets the size, for a nightly run at 1 GiB.

Phase 3 is built (2026-12-05). The proxy download is one `open`, a
`Body::Streaming` over the store's chunks, and the size as its
`Content-Length`. One `bytes=` range (`a-b`, `a-`, `-n`) answers `206`
with `Content-Range`; `bytes=-0` and a range past the end answer `416`
with `Content-Range: bytes */<size>` and a `help:` line; several ranges,
bad syntax, another unit, or an `If-Range` other than the strong ETag
(a weak tag and a date included) answer `200` whole. A `HEAD` calls
`meta` only. A thumbnail source past `MAX_SOURCE_BYTES` (64 MiB) is `413`
from `meta`, before the source is read; the check is in
`derive_variant_with`, so every caller has it. The one change outside
the storage crate is D93.

Phase 5 is built (2026-12-05). `brocanth_input::multipart::Reader` is
the one grammar (D81, D94, D95). It holds the last chunk, a boundary of
look-behind, one partial header line under `header_bytes` (a longer line
is dropped as it arrives and fails at its CRLF), and the text field it
reads. A file's bytes pass through. `Multipart::parse_with` and
`fields_only` push the body in 64 KiB slices and copy a file once, from
the body. The old buffered parser stays in the tests as the oracle. Every
test body, its every prefix, 3000 mutated bodies, and every split (one
byte at a time, two pieces at each offset, random cuts) give the same
result through the old parser, `parse_with`, and the reader. A 4 MiB
file in 4 KiB chunks keeps the reader under one chunk and a boundary.

Phase 4 is built (2026-12-05). The core has `BodyPlan`, `BodyPlans`,
`RequestStream`, `RequestBody` (`take`, and `once` for a body in
memory), `next_chunk` (the poll as a future) and `BodyError`, whose
`status` is 413, 408 or 400 with a `help:` line (D79, D96, D97). The
server reads the plans at the request head. For a planned request it
collects nothing: `Request::body` is empty and `Request::take_stream`
gives the stream; `bridge::to_core` moves it into the `RequestBody`
extension. A `Content-Length` over the plan is 413 before the handler.
The stream counts the bytes, turns each `Bytes` into a `Vec` with no
copy, and fails at the idle or the total timeout. A handler that answers
before it polls reads nothing, and hyper sends no `100 Continue`.
`tests/body_plans.rs` proves each rule over a real socket, and
`bridges.rs` proves a plan that the application adds after the build.
`TestClient` sends a body in chunks (D98). The same file closes the end
to end check D93 left open: a streamed response that states
`content-length` reaches a client over a real socket with that length,
no `chunked`, and that many bytes on GET; a HEAD gets the same length,
no body, and the stream is never polled.

Phase 6 is built (2026-12-05). The upload route streams.

- **The plan.** `FileRoutes::plan_uploads` adds `POST {path}` with
  `max_bytes` and 64 KiB, and `upload_timeout` as its total time. The
  generated plugin calls it at `after_config`, and `AnyRoutes` does it for
  each named store. The generated `main` hands the plans to the server
  (D102).
- **The body.** `routes/upload.rs` holds the request stream and a
  `multipart::Reader` over it. The CSRF lift reads up to the first file
  part and leaves the two in the request (D99). The upload takes them, or
  the stream, or the collected body as one chunk (a request with no plan,
  a test that calls `upload` by hand). The first file part in the field
  goes to `put_stream` (with `dedupe`) or `put_stream_at`, as a stream
  that ends at the part's end and gives the reader back, so the fields
  after the file are still read. Any other file part is read and dropped.
  An empty file is a 400 before the store is called.
- **The answers.** A body that stops is the status of its cause, with
  `connection: close`: 413 past `max_bytes` (from the reader, or the
  store), 408 idle or slow, 400 broken or bad multipart, 413 for fields
  past 64 KiB. The store aborts, so nothing stays (D78, D104).
- **The slots.** `UploadSlots` (D100, D101). An upload takes one after the
  guard and before its first read.
- **The ceiling.** 5 GiB on every backend (D103).

Measured over a real socket, with the CSRF check and the routes, 256 MiB
sent in 64 KiB chunks (`tests/upload_memory.rs`):

| Store | Peak above the baseline | Bound |
|---|---|---|
| `LocalDisk` | 1.9 MiB | 4 MiB |
| `ObjectStorage<FsBucket>` | 1.9 MiB | 4 MiB |
| `ObjectStorage` on MinIO | 15 MiB | 24 MiB |

The peak counts the client's chunks too, as it runs in the same process.
A chunked body to a route with `max_bytes = 2 MiB` is a 413 after the
client wrote 3 to 6 MiB of a 256 MiB body: the route stopped reading, and
the socket buffers took the rest. Nothing is stored.

Phase 7 is built (2026-12-05). The backstops of D78:

- **`tmp/` at open.** `LocalDisk::open` and `FsBucket::open` remove the
  files in `tmp/` last changed more than a day ago (`TMP_STALE`). A young
  file stays: its writer may be another process. Errors are ignored; the
  next open tries again.
- **`incoming/` in the reconcile.** `objects::sweep_staging` lists the
  staging prefix and reads the age from the name
  (`incoming/<seconds>-<hex>`). A name with no time stays. The reconcile
  report says `N staging uploads older than a day, M deleted`, and
  `--apply` deletes them (D106). The conformance suite checks the sweep
  on the disk bucket, MinIO, fake-gcs-server and Azurite; the reconcile
  tests on a disk, S3 and Azure.
- **AGENTS text.** `storage-s3`, `storage-gcs` and `storage-azure` say to
  set the bucket's lifecycle rule: abort incomplete multipart uploads after
  a day (S3, GCS), and expire `incoming/` after a day (all three; Azure's
  uncommitted blocks expire in 7 days on their own). Nothing writes a
  bucket policy (question 8).

Phase 8 is built (2026-12-05): this section's status, §0 (D17 replaced),
§8, ADR 17 in `PLAN.md`, the module pages (`storage`, `storage-routes`,
`storage-s3`, `storage-gcs`, `storage-azure`, `storage-index`) and the
`postgres.rs` module doc.

Left open: D91 asks for a check by hand on real Azure, which may answer a
copy inside one account as `pending`.

The nightly run of the memory rows at 1 GiB (§13.8) is wired (2026-12-05):
the `database` job of `.github/workflows/ci.yml` runs `stream_memory` and
`upload_memory` a second time with `BROCANTH_STREAM_MEMORY_MIB=1024`, on
the schedule and on demand only. It is a step of that job, not a job of
its own, because that job already starts Postgres, MinIO, the GCS emulator
and Azurite. A pull request runs the rows once, at the default 256 MiB.

