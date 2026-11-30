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

## Read more

- [Getting started](../getting-started.md)
- Source: [`crates/brocanth-cli/src/modules/docker.rs`](../../crates/brocanth-cli/src/modules/docker.rs)
