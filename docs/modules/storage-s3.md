# `storage-s3`

The object store is an S3 bucket, or one on MinIO or R2; checked at start.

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
| Crates | `brocanth-storage` (feature `s3`) |
| Without it | another child of `storage` holds the files |

<!-- generated: capabilities -->
## Capabilities

Generated from the manifest; do not edit. `docs_check` compares it. After a manifest change, run `BROCANTH_BLESS=1 cargo test -p brocanth-cli --bin brocanth -- docs_check`.
An option is set at build time in `src/modules/storage_s3.rs`. A setting is read at run time from these layers, lowest first: the default, the module file, the config file (with a `ConfigSource`), the environment, the flags.

| | |
|---|---|
| Needs | none |
| After | none |
| Provides | `ObjectStore` (an object store): objects in an S3 bucket, under `[storage] prefix` |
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

It writes no file. `storage` writes `CloudBucket::s3` behind
`ObjectStorage` into `src/plugins/storage/mod.rs`. The objects live in the
bucket under `prefix`, with the layout `storage-fs` uses on disk.

**Checked at start.** The client is built at `configure`: an empty
`bucket`, half a key or a bad endpoint stops the start there. Before the
server listens, one list of at most one object checks the bucket and the
credentials. A bucket that does not exist, a refused key and a server that
does not answer each stop the start with a `help:` line.
`--storage.probe=false` skips the check for a start with no network.

**Metadata.** The media type is the object's `Content-Type`, the original
name a metadata entry (`filename`). Postgres holds nothing for it.

**Downloads.** `storage-routes` proxies the bytes by default, so the
headers that make a hostile upload harmless stay on the response. With
`downloads = "redirect"` under `[storage_routes]`, a download answers `307`
to a signed URL instead: see
[`storage-routes`](storage-routes.md#redirected-downloads). As a named
store (`storage-s3@<name>`), the same settings sit under
`[storage_routes.<name>]`, and the store's settings under
`[storage.<name>]`, with no default bucket ([`storage`](storage.md#named-stores)).
`Storage::signed_url` answers such a URL for code that wants one. It
carries the type and the disposition inside its signature: an image inline,
anything else as an attachment of type `application/octet-stream`. A new
upload of a non-image also stores `Content-Disposition: attachment` on the
object. Keep the bucket private.

**Large uploads.** An upload streams to the bucket: up to 5 MiB in one
request, then in 5 MiB parts, two in flight, so a put holds about 15 MiB
whatever the size. A put with a content address goes to
`incoming/<seconds>-<random>` first, then is copied create-only to its
address and the staging object deleted. `max_object_bytes` goes up to
5 GiB, the most one S3 copy takes. A process that stops in the middle
leaves parts no listing shows, or a staging object. Set a lifecycle rule
on the bucket, with the bucket's own tools: abort incomplete multipart
uploads after 1 day, and expire `incoming/` (inside `prefix`) after 1
day. The application never writes the bucket's policy. With
[`storage-index`](storage-index.md), `storage-reconcile --apply` deletes
staging objects older than a day too.

**Credentials.** `access_key_id` and `secret_access_key`, or neither: then
the AWS credential chain answers (the `AWS_*` variables, a web identity
token on EKS, the container credentials on ECS, the instance role). The
secret has no flag: read it from a file.

**Temporary credentials.** `session_token` goes with a key and a secret
from STS. Like the secret, it has no flag: read it with
`--storage.session_token_file` or `--storage.session_token_env`. A token
expires, and the plugin does not renew it: whoever writes the file must
replace it, and the process must restart. For a role that renews itself,
leave the three empty and let the platform's chain answer.

**Assumed roles.** `role_arn` with a key and a secret: the key signs one
`sts:AssumeRole` call, and the role's temporary credentials sign every
request and every signed URL. The plugin renews them five minutes before
they expire, so the process needs no restart (`docs/object-storage.md`
D63). `role_session_name` (default `brocanth`), `role_external_id` (when
the role's trust policy asks for one) and `role_duration` (900 to 43200
seconds, default 3600) go with it. The call goes to
`https://sts.<region>.amazonaws.com`, or to `endpoint` when one is set
(MinIO has its own STS). The key needs `sts:AssumeRole` on the role, and
the role needs the bucket. A role with a web identity token (EKS,
`AssumeRoleWithWebIdentity`) has no setting: the platform sets
`AWS_ROLE_ARN` and `AWS_WEB_IDENTITY_TOKEN_FILE`, and the chain reads them
(D55).

```sh
./shop --storage.bucket=shop-uploads --storage.region=eu-west-1 \
  --storage.access_key_id=AKIA... --storage.secret_access_key_file=/run/secrets/s3 \
  --storage.role_arn=arn:aws:iam::123456789012:role/shop-uploads
```

```sh
brocanth create shop --with storage,storage-s3
./shop --storage.bucket=shop-uploads --storage.region=eu-west-1
# MinIO or R2:
./shop --storage.bucket=uploads --storage.endpoint=http://localhost:9000 \
  --storage.access_key_id=minioadmin --storage.secret_access_key_file=/run/secrets/s3
```

## Settings

All under `[storage]`.

| Key | Kind | File value | Flag | Help |
|---|---|---|---|---|
| `bucket` | text | `"uploads"` | `--storage.bucket` | The S3 bucket. It must exist. |
| `region` | text | `"us-east-1"` | `--storage.region` | The bucket's region. R2 takes `auto`. |
| `endpoint` | text | `""` | `--storage.endpoint` | An S3-compatible server's URL. Empty means AWS. |
| `path_style` | bool | `true` | `--storage.path_style` | Path-style requests, which MinIO wants. |
| `access_key_id` | text | `""` | `--storage.access_key_id` | The access key. Empty: the AWS credential chain. |
| `secret_access_key` | text | `""` | none (secret): `--storage.secret_access_key_file`, `--storage.secret_access_key_env` | The secret key. |
| `session_token` | text | `""` | none (secret): `--storage.session_token_file`, `--storage.session_token_env` | The session token of temporary credentials (STS). Empty for a long-lived key. |
| `role_arn` | text | `""` | `--storage.role_arn` | A role the key assumes (`sts:AssumeRole`). Empty: the key signs. |
| `role_session_name` | text | `"brocanth"` | `--storage.role_session_name` | The assumed role's session name, as CloudTrail shows it. |
| `role_external_id` | text | `""` | `--storage.role_external_id` | The external id the role's trust policy asks for. Empty: none. |
| `role_duration` | integer | `3600` | `--storage.role_duration` | Seconds one set of the role's credentials lives, from 900 to 43200. |
| `prefix` | text | `""` | `--storage.prefix` | A folder inside the bucket. |
| `probe` | bool | `true` | `--storage.probe` | Check the bucket and the credentials before the server listens. |
| `max_object_bytes` | integer | `67108864` | `--storage.max_object_bytes` | The largest object stored, in bytes. At most 5368709120 (5 GiB): a larger value is held at it. |

## Read more

- [`storage`](storage.md), and the design: [`docs/object-storage.md`](../object-storage.md)
- [brocanth-storage](../../crates/brocanth-storage/README.md)
- Source: [`crates/brocanth-storage/src/scaffold.rs`](../../crates/brocanth-storage/src/scaffold.rs)
