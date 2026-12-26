# `debug-reload`

each open page reloads after the server restarts, in development only.

The wizard calls it: *Reload the open pages after a restart, in development*.

| | |
|---|---|
| Categories | **Middleware** |
| Wizard question | Operations |
| Default | off |
| Presets | none |
| Part of | [`debug`](debug.md), ticked with its parent |
| Conflicts | [`static`](static.md): this module needs a running server |
| Outside the runtime | no |
| Crates | `brocanth-debug` (feature `config` with [`config`](config.md)) |

<!-- generated: capabilities -->
## Capabilities

Generated from the manifest; do not edit. `docs_check` compares it. After a manifest change, run `BROCANTH_BLESS=1 cargo test -p brocanth-cli --bin brocanth -- docs_check`.
An option is set at build time in `src/modules/debug_reload.rs`. A setting is read at run time from these layers, lowest first: the default, the module file, the config file (with a `ConfigSource`), the environment, the flags.

| | |
|---|---|
| Needs | none |
| After | none |
| Provides | none |
| Requires | none |
| Uses | none |
| Adapts to | none |
| Contributes | `AgentsSection` `debug-reload`: what restarts the page, and why a stylesheet change needs a rebuild |
| Collects | none |
| Exports | none |
| Hooks | `serve` (Identify, on by default): answer `/_dev/reload` (the boot id, over SSE) and `/_dev/reload.js`, first of all request hooks; `script` (Identify, on by default): write `<script src="/_dev/reload.js">` before `</body>` of each HTML answer |
| Options (build time) | none |
| Settings (run time) | `[debug_reload]`: `enabled` |
<!-- end generated: capabilities -->

## What it does

In development, each HTML answer (a 404 too) ends with one tag, before
`</body>`:

```html
<script src="/_dev/reload.js" data-boot="18c2…-4f1a" defer></script>
```

`data-boot` is the boot id of the process that drew the page: its start
time and its process id. The script opens an `EventSource` on
`/_dev/reload`. That stream sends the boot id of the process that answers
now, once, as `event: boot`, and stays open. When the server stops, the
stream ends and the browser reconnects. The new process sends a new id,
the two differ, and the page reloads.

What restarts the server is yours: run `mise run serve` again, or a
watcher that reruns it on a change (`watchexec -r -- cargo run -- serve`,
or `bacon`). This module starts no watcher: no command in brocanth does
yet, and `cargo-watch` is archived (PLAN.md §6, loss 3). Stylesheets,
templates and Rust code are all compiled into the binary, so each change
is a rebuild and a restart, and the reload follows.

A JSON answer and a `dp-partial` fragment get no tag. Outside development
there is no tag, `/_dev/reload` and `/_dev/reload.js` are not answered
(the route table answers them, with a 404), and no hook is installed.

## Decisions

- **Development by the environment, as the mail preview.** The plugin
  installs its hooks only when `$<APP>_ENV` is `development` or unset:
  the rule `/_dev/mail` follows. The generated
  `src/plugins/debug_reload/mod.rs` reads the variable and hands it to
  `ReloadConfig::environment`. A config file cannot set it, so no file
  turns the stream on in production. The manifest is `development_only`
  too, as the whole `debug` group is: `brocanth check --deploy` refuses the
  project until the module is removed.
- **A child of `debug`, not a module of its own.** It is a development
  tool, and `debug` is where those sit in the menu. A key with no parent
  has no hyphen, and `livereload` reads worse. The deploy refusal costs
  nothing: a project that deploys removes `debug` already.
- **A boot id over SSE, not a WebSocket.** The page needs one message in
  one direction, and `EventSource` reconnects by itself after a restart.
  The stream sends `retry: 300`, so the browser asks again after 300 ms.
  The page carries the id of the server that drew it, so a page drawn by
  the old process reloads even when its first connection reaches the new
  one.
- **A full reload, never a stylesheet swap.** `brocanth-assets` embeds the
  stylesheets at build time and fingerprints their names. A changed
  stylesheet is a new process, and the running process has no signal for
  a stylesheet change alone.
- **A same-origin script file, not inline code.** The default policy of
  [`middleware-security-headers`](middleware-security-headers.md) is
  `script-src 'self'` (and the dp-swap hashes) and `connect-src 'self'`.
  A file at `/_dev/reload.js` runs under it with no nonce and no hash, so
  no security-headers setting changes for live reload. The value that
  differs per process, the boot id, rides in a `data-` attribute, the
  pattern the CSP documentation asks for.
- **A request hook, not a route.** The hook `serve` runs first in
  `Identify`: before the locale redirect, the guards and the route cache.
  None of them has anything to say about these two paths, and the route
  table stays the application's.
- **The stream ends at shutdown.** It implements `BodyStream::finish`, so
  a stop does not wait for an open tab.

Each open tab holds one connection. A browser allows six per host over
HTTP/1.1, so a seventh tab on the same server waits.

## What it writes

Files:

- `src/plugins/debug_reload/mod.rs`: `environment()`, and tests that load
  `/` through the application and check the tag, the script and the
  stream.
- `src/modules/debug_reload.rs`: the two hooks, each one a toggle.

Slots:

- src/plugins/mod.rs: `pub mod debug_reload;`
- src/plugins/mod.rs (the builder chain), the provider list, the hook record
- config/<env>.toml: `[debug_reload]`
- AGENTS.md: `## Live reload`

## Settings

| Setting | Default | Meaning |
|---|---|---|
| `enabled` | `true` | Reload the open pages after the server restarts. Only in development. |

## Read more

- [`debug`](debug.md), [`debug-toolbar`](debug-toolbar.md), [`mail`](mail.md) (the same development guard)
- Source: [`crates/brocanth-debug/src/reload.rs`](../../crates/brocanth-debug/src/reload.rs), [`crates/brocanth-debug/assets/reload.js`](../../crates/brocanth-debug/assets/reload.js), [`crates/brocanth-debug/src/scaffold.rs`](../../crates/brocanth-debug/src/scaffold.rs)
