# `storage-azure`

The object store is an Azure Blob Storage container; checked at start.

The wizard shows it under `storage`, in the Data question.

| | |
|---|---|
| Categories | **Enhancer** |
| Wizard question | Data |
| Default | off |
| Presets | none |
| Part of | [`storage`](storage.md), off until you tick it |
| Conflicts | [`static`](static.md): this module needs a running server |
| Outside the runtime | no |
| Crates | `brocanth-storage` (feature `azure`) |
| Without it | another child of `storage` holds the files |

<!-- generated: capabilities -->
## Capabilities

Generated from the manifest; do not edit. `docs_check` compares it. After a manifest change, run `BROCANTH_BLESS=1 cargo test -p brocanth-cli --bin brocanth -- docs_check`.
An option is set at build time in `src/modules/storage_azure.rs`. A setting is read at run time from these layers, lowest first: the default, the module file, the config file (with a `ConfigSource`), the environment, the flags.

| | |
|---|---|
| Needs | none |
| After | none |
| Provides | `ObjectStore` (an object store): objects in an Azure container, under `[storage] prefix` |
| Requires | none |
| Uses | none |
| Adapts to | none |
| Contributes | none |
| Collects | none |
| Exports | none |
| Hooks | none |
| Options (build time) | none |
| Settings (run time) | none |
<!-- end generated: capabilities -->

## What it does

It writes no file. `storage` writes `CloudBucket::azure` behind
`ObjectStorage` into `src/plugins/storage/mod.rs`. The objects live in the
container under `prefix`, with the layout `storage-fs` uses on disk.

**No default account.** `account` is empty in the generated config. With
no account, the store refuses every call, and the start stops before the
server listens, with the line to add. `configure` does not stop: the
project's own tests build the application before an account is chosen.

**Checked at start.** The client is built at `configure`: an empty
`container`, a key that is not base64 or a bad endpoint stops the start
there. Before the server listens, one list of at most one blob checks the
container and the credentials. A container that does not exist, a refused
key and a server that does not answer each stop the start with a `help:`
line. `--storage.probe=false` skips the check for a start with no network.

**Metadata.** The media type is the blob's `Content-Type`, the original
name a metadata entry (`filename`). A new upload of a non-image also stores
`Content-Disposition: attachment` on the blob. Postgres holds nothing for
it.

**Downloads.** `storage-routes` sends the bytes from this process by
default. `downloads = "redirect"` under `[storage_routes]` answers a
download with a `307` to a SAS of the container, as on S3 and GCS
([`storage-routes`](storage-routes.md#redirected-downloads)). The SAS
carries the type and the disposition (`rsct`, `rscd`) inside its
signature (`docs/object-storage.md` D60). With the account key it is a
service SAS. With no key, the identity of the credential chain asks for a
user delegation key and signs with it: give that identity the Storage Blob
Delegator role too. A SAS credential (`AZURE_STORAGE_SAS_KEY`) cannot sign
another SAS: the start check of a redirecting store says so.

**Large uploads.** An upload streams to the container: up to 5 MiB in one
request, then in 5 MiB blocks, two in flight, so a put holds about 15 MiB
whatever the size. A put with a content address goes to
`incoming/<seconds>-<random>` first, then is copied create-only to its
address and the staging blob deleted. `max_object_bytes` goes up to
5 GiB, one ceiling for every backend. A process that stops in the middle
leaves blocks that expire on their own after 7 days, or a staging blob.
Set a lifecycle management rule on the storage account, with its own
tools: delete blobs with the prefix `<container>/incoming/` (inside
`prefix`) 1 day after their last change. The application never writes
the account's policy. With [`storage-index`](storage-index.md),
`storage-reconcile --apply` deletes staging blobs older than a day too.

**Credentials.** The account key, read from a file with
`--storage.access_key_file`, or none: then the Azure credential chain
answers (the `AZURE_*` variables, a client secret, an AKS workload
identity token, the managed identity). Give the identity the Storage Blob
Data Contributor role on the container.

```sh
brocanth create shop --with storage,storage-azure
./shop --storage.account=shopfiles --storage.container=uploads \
  --storage.access_key_file=/run/secrets/azure-key
```

`endpoint` is for an emulator. Azurite takes
`http://127.0.0.1:10000/devstoreaccount1`, with `account` set to
`devstoreaccount1` and its well-known key.

As a named store (`storage-azure@<name>`), the settings sit under
`[storage.<name>]`, with no default container
([`storage`](storage.md#named-stores)).

## Settings

All under `[storage]`.

| Key | Kind | File value | Flag | Help |
|---|---|---|---|---|
| `account` | text | `""` | `--storage.account` | The storage account. No default: the start stops until it is set. |
| `container` | text | `"uploads"` | `--storage.container` | The container. It must exist. |
| `access_key` | text | `""` | none (secret): `--storage.access_key_file`, `--storage.access_key_env` | The account's access key. Empty: the Azure credential chain. |
| `endpoint` | text | `""` | `--storage.endpoint` | The account's URL, for an emulator. Empty means `https://<account>.blob.core.windows.net`. |
| `prefix` | text | `""` | `--storage.prefix` | A folder inside the container. |
| `probe` | bool | `true` | `--storage.probe` | Check the container and the credentials before the server listens. |
| `max_object_bytes` | integer | `67108864` | `--storage.max_object_bytes` | The largest object stored, in bytes. At most 5368709120 (5 GiB): a larger value is held at it. |

## Read more

- [`storage`](storage.md), and the design: [`docs/object-storage.md`](../object-storage.md)
- [brocanth-storage](../../crates/brocanth-storage/README.md)
- Source: [`crates/brocanth-storage/src/scaffold.rs`](../../crates/brocanth-storage/src/scaffold.rs)
