# `docker`

A cargo-chef Dockerfile: slim Debian, a user that is not root, a HEALTHCHECK on /up.

The wizard calls it: *A container image*.

| | |
|---|---|
| Categories | **External** |
| Wizard question | Operations |
| Default | on in a non-interactive `create` |
| Presets | HTML application, JSON API, Something that does work |
| Part of | nothing |
| Conflicts | [`static`](static.md): this module needs a running server |
| Outside the runtime | no |
| Crates | none |

<!-- generated: capabilities -->
## Capabilities

Generated from the manifest; do not edit. `docs_check` compares it. After a manifest change, run `BROCANTH_BLESS=1 cargo test -p brocanth-cli --bin brocanth -- docs_check`.
An option is set at build time in `src/modules/docker.rs`. A setting is read at run time from these layers, lowest first: the default, the module file, the config file (with a `ConfigSource`), the environment, the flags.

| | |
|---|---|
| Needs | none |
| After | none |
| Provides | none |
| Requires | none |
| Uses | none |
| Adapts to | [`observability-health`](observability-health.md): the HEALTHCHECK fails on a non-2xx answer from /up (curl -f); [`db-embedded-prod`](db-embedded-prod.md): the binary bundles the pinned Postgres archive (ADD --checksum), and the data directory is a VOLUME; [`backoffice`](backoffice.md): the image builds and holds `backoffice` too, listening on 3000 like the application |
| Contributes | none |
| Collects | none |
| Exports | none |
| Hooks | none |
| Options (build time) | none |
| Settings (run time) | none |
<!-- end generated: capabilities -->

## What it writes

Files:

- `.dockerignore`
- `Dockerfile`

## How it builds

With git or registry dependencies, the default, the Dockerfile uses
cargo-chef. `planner` reduces the manifests to a recipe, and `builder`
cooks the dependencies from it in a layer that stays cached until
`Cargo.toml` or `Cargo.lock` changes. A CI cache keeps that layer.

With `brocanth create --brocanth-path`, the brocanth crates are path
dependencies, and cargo-chef cannot cook a path dependency outside the
project's workspace. The Dockerfile then has no recipe: the builder copies
the whole build context and runs one `cargo build`, with cargo's registry
and the target directory on BuildKit cache mounts, and copies the binaries
out to `/out`. The checkout must be in the context: copy it in (for
example at `vendor/brocanth`) and point the manifest's paths there.

Reason: the owner chose to keep cargo-chef's cached dependency layer in CI
for a normal project. A cache mount is not part of the image, so a CI
runner that starts empty compiles every dependency on each build; only a
project built from a local checkout pays that. See
[docs/backoffice.md](../backoffice.md) §8.9.11, item 14.

## Pinned downloads

Every image the Dockerfile pulls is pinned as `image:tag@sha256:<digest>`:
the frontend (`# syntax=`), the Rust image of the builder and the Debian
image of the runtime. The digest is the registry's digest of the
multi-platform index. Docker checks each pull against it and fails the
build on any other image. The tag tells a reader which release it is.
cargo-chef is built with `cargo install cargo-chef --version <v> --locked`.
Cargo checks each crate against the crates.io index checksum, so the
version is the whole pin.

Reason: a tag can move. Without a digest, the same Dockerfile builds on
whatever the registry serves that day.

The Rust tag is the toolchain of `rust-toolchain.toml`. A test fails when
`brocanth_scaffold::RUST_VERSION` and the image disagree. The images are
not a build `ARG`: `--build-arg` would swap one without a check. To bump
an image, change its tag and its digest together, in
`crates/brocanth-cli/src/modules/docker.rs`. Take the digest from the
registry (`docker buildx imagetools inspect <image>:<tag>`) and confirm it
a second way. Never take it from a local pull alone.

## With `db-embedded-prod`

The image carries Postgres, and the data lives on a volume:

- one `FROM scratch` stage per platform (`amd64`, `arm64`) fetches the
  pinned archive with `ADD --checksum=sha256:<pin>`, version and hash side
  by side, from `crates/brocanth-db/src/embedded_pins.rs`;
- the builder sets `BROCANTH_POSTGRES_BUNDLE`, so the binary carries the
  archive, checked again against the pin by brocanth-db's build script;
- the runtime declares `VOLUME /var/lib/<app>`, owned by the user that
  runs the server, and sets `<APP>_DB_EMBEDDED__DIR` to it;
- `.dockerignore` leaves out `/tmp/postgres`.

See [`db-embedded-prod`](db-embedded-prod.md#with-docker).

## Settings

None.

<!-- generated: upgrading -->
## Upgrading

Generated from the manifest's `Upgrade` declarations; do not edit. `brocanth upgrade` prints these steps for a project at an older revision, and records them in `brocanth.lock` until `brocanth upgrade --done docker@<revision>`. This module writes revision 3; revision 1 covers a project from before revisions.

- **Revision 3**: the Dockerfile pins each image as `tag@sha256:…` and cargo-chef with `--version`, so a build pulls only what was checked.
- **Revision 2**: the generated text names the commands in kebab-case: the volume comment says `db-backup`.
<!-- end generated: upgrading -->

## Read more

- [Getting started](../getting-started.md)
- Source: [`crates/brocanth-cli/src/modules/docker.rs`](../../crates/brocanth-cli/src/modules/docker.rs)
