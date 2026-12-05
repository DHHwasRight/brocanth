# `backoffice-standalone`

The backoffice binary with no plugin of the application: no pool, no session store; rows and staff over the signed wire.

The wizard calls it: *The backoffice binary with no plugin of the application: no database URL, rows and staff over the wire*.

| | |
|---|---|
| Categories | **Middleware**, External |
| Wizard question | Doors |
| Default | off |
| Presets | none |
| Part of | [`backoffice`](backoffice.md), off until you tick it |
| Conflicts | [`static`](static.md): this module needs a running server |
| Outside the runtime | no |
| Crates | none |

<!-- generated: capabilities -->
## Capabilities

Generated from the manifest; do not edit. `docs_check` compares it. After a manifest change, run `BROCANTH_BLESS=1 cargo test -p brocanth-cli --bin brocanth -- docs_check`.
An option is set at build time in `src/modules/backoffice_standalone.rs`. A setting is read at run time from these layers, lowest first: the default, the module file, the config file (with a `ConfigSource`), the environment, the flags.

| | |
|---|---|
| Needs | [`superuser`](superuser.md): the binary asks the application who a session is; without staff every screen is 403 and there is nothing to serve; [`middleware-csrf`](middleware-csrf.md): the binary runs the CSRF hook itself, so a form the admin hands out is checked where it posts |
| After | [`superuser`](superuser.md), [`middleware-csrf`](middleware-csrf.md) |
| Provides | none |
| Requires | none |
| Uses | `ConfigSource` (settings read from a file): `mise run backoffice` runs the binary in an environment of its own, config/backoffice.toml, which holds none of the application's secrets |
| Adapts to | [`admin-model`](admin-model.md): the generated test serves the admin's own source (`plugins::admin::source`); [`db`](db.md): the generated test signs a member of staff in over a schema of its own when BROCANTH_TEST_DATABASE_URL is set; [`roles`](roles.md): the generated test reads the roles tab through the binary |
| Contributes | `AgentsSection` `backoffice-standalone`: what the standalone backoffice binary holds, and how it starts |
| Collects | none |
| Exports | none |
| Hooks | none |
| Options (build time) | none |
| Settings (run time) | none |
<!-- end generated: capabilities -->

## What it writes

Files:

- `src/plugins/backoffice_standalone/mod.rs` (yours, written once): what
  the standalone binary serves. `Office` holds the door
  (`brocanth_backoffice::standalone::Door`), the admin's route table, the
  admin's settings plugin and the CSRF hook. `handle` answers one
  request; `serve` binds `[backoffice] addr` and drains on SIGTERM;
  `read_line` answers `--help` and `--settings` for the binary's own
  sections. Its tests run both binaries in one process, and, with a
  config file, load the two development files as `mise run backoffice`
  and `mise run serve` do.
- `config/backoffice.toml` (with a config file): the binary's
  development environment. `[backoffice]` only: `addr`, `data_url` (the
  application of `mise run serve`), `app_url` (the same application, for
  the sign-in link) and the development `service_secret`.

What other modules write because it is here:

- `backoffice`: `src/bin/backoffice.rs` in its standalone form, which
  calls `plugins::backoffice_standalone`; with a config file, `wire = true`
  and the same development `service_secret` in `config/development.toml`; in `plugins::admin_panels`, the
  admin's rows, tabs and journal on the binary's own client of the wire,
  its "Log out" button, and `remote_tabs_only()`; the `standalone`
  feature of `brocanth-backoffice`.
- `superuser`: `staff` returns `brocanth_auth::ResolvedStaff` first when
  it is on the context, and the plugin declares it (S19). Only the
  standalone binary writes it.
- `docker-kubernetes`: the backoffice's container gets no
  `OBSERVABILITY__` variable: the binary answers its probes itself, and
  refuses a variable of a section it does not read.

Slots:

- src/plugins/mod.rs (the module list): `pub mod backoffice_standalone;`.
- mise.toml: `[tasks.backoffice]`, `cargo run --bin backoffice`; with a
  config file, under `<APP>_ENV=backoffice`.
- AGENTS.md: `## The standalone backoffice binary`.

## How it runs

The binary compiles the application's modules and calls no plugin:
`plugins::register!` never runs, so no pool opens and no session store is
read (docs/backoffice.md §8.9, B). Each request:

1. The door answers `/up` at once, and `/readyz` while the last `Hello`
   to the application passed. It sends `Hello` every five seconds. The
   admin's mount answers 503 until one passed.
2. It reads the session cookie that `Hello` named, and asks the
   application who it is (`[backoffice] staff_ttl_secs` keeps the answer).
   Nobody: a 403 page of its own, with a link to the application's
   sign-in page and `next`. The link is a path on the same host, or at
   `[backoffice] app_url` when it is set. `next` is always a path, which
   the application accepts only on its own host. With `app_url`, `next` is
   the application's return path, `<mount_at>/_return?to=<the page>`: after
   the sign-in the application sends the browser back to that page at its
   own `[backoffice] office_url`, and refuses any other address with a
   `help:` line (docs/backoffice.md §8.9.11, 17).
3. The CSRF hook runs, in an application of that one plugin.
4. The context is filled by hand: the admin's settings, through the
   admin's own plugin, and the member of staff the application resolved.
5. The route table that `plugins::admin::mount` filled answers.

"Log out": the admin's sidebar has a "Log out" button in the binary. It
posts to `<mount_at>/_logout`. The door drops the member of staff it keeps
for the session, and answers 307 to the application's sign-out
(`logout_path`, at `app_url` when it is set). With a 307 the browser
posts the same form there, CSRF field included, and the application ends
the session and clears its cookie. The application binary draws no
button.

It reads `[admin]`, `[backoffice]`, `[csrf]` and `[server]` only. A flag
or a variable of any other section stops the start, and so does a secret
of another section from any layer, a `[db] url` in a config file
included. A plain value of another section in a config file is ignored:
one image ships one `config/`.

```text
# the application
my-app serve --backoffice.wire=true --backoffice.embedded=false \
    --backoffice.wire_addr=127.0.0.1:3002 --backoffice.service_secret_file=PATH
# the backoffice, with no database variable in its environment
backoffice --backoffice.data_url=http://127.0.0.1:3002 \
    --backoffice.service_secret_file=PATH
```

`backoffice --settings` prints its own sections only.

In development, run `mise run serve` and `mise run backoffice` side by
side. The task sets `<APP>_ENV=backoffice`, so the binary reads
`config/backoffice.toml` and never `config/development.toml`, which holds
`[db] url`. The development file of the application serves the wire with
the same development secret. A deploy gives both binaries a secret of its
own (`--backoffice.service_secret_file`).

In development the application listens on port 3000 and the backoffice
on 3001. `config/backoffice.toml` sets `app_url` to the application, so
the 403 page links to its sign-in page. Open the backoffice at
`http://127.0.0.1:3001`: the session cookie is set for the host
`127.0.0.1`, and a browser sends it to both ports. After the sign-in, the
application sends you back to the page on port 3001: its development file
sets `[backoffice] office_url` to `http://127.0.0.1:3001`.

## Limits

- An admin line that reads application state (`ctx.db()`, a plugin's
  item) builds, and fails when it runs: a 500 with its `help:` line.
  Read through the tab data contract instead.
- A tab with no data contract is left out of the binary's admin, with a
  `help:` line at its first build.
- Staff sign in and sign out on the application, on the same host (S11),
  or at `app_url`.
- After "Log out", the application can keep the member of staff that the
  wire resolved for up to `staff_ttl_secs` (5). The browser no longer
  sends the cookie, so only a copy of the cookie reaches the admin in that
  time.

## Tests

- `brocanth-backoffice`: `tests/standalone.rs` (the door on a real
  socket), `tests/scaffold.rs` (the shape `backoffice-standalone`, and
  the two development files loaded as the binaries load them).
- The generated test: both binaries in one process; with
  `BROCANTH_TEST_DATABASE_URL`, a member of staff signs in over a schema of
  its own. With a config file, `Office::new` passes on
  `config/backoffice.toml`.
- `mise run standalone`: the two binaries live against Postgres, and the
  image. Opt-in, on the laptop.
