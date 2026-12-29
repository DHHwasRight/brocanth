# `rsx-htmx`

A click swaps what changed; the server renders from the shared layout down.

The wizard calls it: *A click swaps what changed, not the whole page*.

| | |
|---|---|
| Categories | **Renderer** |
| Wizard question | Pages |
| Default | off |
| Presets | HTML application, Static site |
| Part of | [`rsx`](rsx.md), ticked with its parent |
| Conflicts | none |
| Outside the runtime | yes |
| Crates | none |

<!-- generated: capabilities -->
## Capabilities

Generated from the manifest; do not edit. `docs_check` compares it. After a manifest change, run `BROCANTH_BLESS=1 cargo test -p brocanth-cli --bin brocanth -- docs_check`.
An option is set at build time in `src/modules/rsx_htmx.rs`. A setting is read at run time from these layers, lowest first: the default, the module file, the config file (with a `ConfigSource`), the environment, the flags.

| | |
|---|---|
| Needs | none |
| After | none |
| Provides | none |
| Requires | none |
| Uses | none |
| Adapts to | [`i18n-routing`](i18n-routing.md): `<Link>`'s example passes the locale to the route helper; [`middleware`](middleware.md): a test in `src/pages/mod.rs` holds a region and a write that name one key |
| Contributes | none |
| Collects | none |
| Exports | none |
| Hooks | none |
| Options (build time) | none |
| Settings (run time) | none |
<!-- end generated: capabilities -->

## What it writes

Files:

- `public/dpswap.min.js`
- `src/assets.rs`
- `src/pages/link.rsx`

## Settings

None.

<!-- generated: upgrading -->
## Upgrading

Generated from the manifest's `Upgrade` declarations; do not edit. `brocanth upgrade` prints these steps for a project at an older revision, and records them in `brocanth.lock` until `brocanth upgrade --done rsx-htmx@<revision>`. This module writes revision 9; revision 1 covers a project from before revisions.

- **Revision 9**: `public/dpswap.min.js` carries a dp-window that also runs a table's select-all box: copy the file from a new project. The box in the header of a table with an action shows, ticks every row box on the page, and is mixed when only some are ticked.
- **Revision 8**: `public/dpswap.min.js` carries dp-window after dp-query: copy the file from a new project. A table declared with `.window(..)` now keeps its windows after a `dp-boost` visit, not only after a full load; a page that loads `dpwindow.js` itself can drop that `<script>`.
- **Revision 7**: `public/dpswap.min.js` carries dp-swap 0.2.1: copy the file from a new project. `delay:` on `dp-trigger` is now a debounce: a new event restarts the wait, so `input changed delay:250ms` asks once when the user stops typing, with the fields the form holds then, and pushes one URL.
- **Revision 6**: `public/dpswap.min.js` carries a dp-query that sends a write's keys to the user's other tabs, refetches a region invalidated while the tab was hidden when it shows, and follows `dp-live="/realtime/events"`: copy the file from a new project. `AGENTS.md`'s section on regions says how to turn on `dp-live`.
- **Revision 5**: `public/dpswap.min.js` carries dp-swap 0.2 and dp-query: copy the file from a new project. A `dp-get` on a `<form>` now sends the form's fields, the last request to a target wins, a GET response morphs `dp-swap-oob="morph"`, every request marks its target `aria-busy`, and a region with `dp-key` refetches on `DP-Invalidate`.
- **Revision 4**: `public/dpswap.min.js` carries a dp-morph that also merges an out-of-band element marked `dp-swap-oob="morph"` in a dp-mutate response: copy the file from a new project.
- **Revision 3**: `public/dpswap.min.js` carries dp-morph after dp-swap: copy the file from a new project, and `dp-swap="morph"` then merges a response into the page and keeps focus, typed values and open `<details>`.
- **Revision 2**: with `i18n-routing`, `<Link>`'s example passes the locale to the route helper.
<!-- end generated: upgrading -->

## Read more

- [Getting started](../getting-started.md)
- Source: [`crates/brocanth-cli/src/modules/rsx.rs`](../../crates/brocanth-cli/src/modules/rsx.rs)
