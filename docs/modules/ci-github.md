# `ci-github`

.github/workflows/ci.yml: fmt, clippy, tests, a Postgres service when there is a database, the image.

The wizard calls it: *GitHub Actions*.

| | |
|---|---|
| Categories | **External** |
| Wizard question | Operations |
| Default | on in a non-interactive `create` |
| Presets | HTML application, JSON API, Something that does work, Static site |
| Part of | [`ci`](ci.md), ticked with its parent |
| Conflicts | none |
| Outside the runtime | yes |
| Crates | none |

<!-- generated: capabilities -->
## Capabilities

Generated from the manifest; do not edit. `docs_check` compares it. After a manifest change, run `BROCANTH_BLESS=1 cargo test -p brocanth-cli --bin brocanth -- docs_check`.
An option is set at build time in `src/modules/ci_github.rs`. A setting is read at run time from these layers, lowest first: the default, the module file, the config file (with a `ConfigSource`), the environment, the flags.

| | |
|---|---|
| Needs | none |
| After | none |
| Provides | none |
| Requires | none |
| Uses | `PgPool` (a Postgres pool): CI starts a database for the tests |
| Adapts to | [`static`](static.md): CI keeps the exported site as an artifact; [`docker`](docker.md): CI builds the image; [`rls`](rls.md): CI runs `rls diff`, which fails when `schema()` has a change no migration holds |
| Contributes | none |
| Collects | none |
| Exports | none |
| Hooks | none |
| Options (build time) | none |
| Settings (run time) | none |
<!-- end generated: capabilities -->

## What it writes

Files:

- `.github/workflows/ci.yml`: `cargo fmt --check`, clippy and
  `cargo test`. With a database, a Postgres service. With
  [`rls`](rls.md), `cargo run -- rls diff`: it fails when `schema()` has
  a change that no migration holds. With [`static`](static.md), the
  export as an artifact. With [`docker`](docker.md), an image job.

Each action is pinned by commit SHA, with its release in a comment
(`actions/checkout@<sha> # v4.4.0`), and the Postgres service by digest
(`postgres:16.16@sha256:<digest>`). Reason: a tag can move, a commit or a
digest cannot. To bump one, change the pin and its comment together, from
the action's release page or the image's index digest in the registry.

## Settings

None.

<!-- generated: upgrading -->
## Upgrading

Generated from the manifest's `Upgrade` declarations; do not edit. `brocanth upgrade` prints these steps for a project at an older revision, and records them in `brocanth.lock` until `brocanth upgrade --done ci-github@<revision>`. This module writes revision 2; revision 1 covers a project from before revisions.

- **Revision 2**: ci.yml pins each action by commit SHA and the Postgres service by digest, so a moved tag changes nothing.
<!-- end generated: upgrading -->

## Read more

- [Getting started](../getting-started.md)
- Source: [`crates/brocanth-cli/src/modules/ci.rs`](../../crates/brocanth-cli/src/modules/ci.rs)
