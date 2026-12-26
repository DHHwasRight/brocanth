# `errors-tracking`

Every 5xx and every panic sent to Sentry or GlitchTip, with its route and request id. Off without a DSN.

The wizard calls it: *Send failures to Sentry or GlitchTip*.

| | |
|---|---|
| Categories | **Enhancer**, External |
| Wizard question | Operations |
| Default | off |
| Presets | none |
| Part of | [`errors`](errors.md), off until you tick it |
| Conflicts | [`static`](static.md): this module needs a running server |
| Outside the runtime | no |
| Crates | `brocanth-errors` (feature `tracking`; `config` with [`config`](config.md); `testing` for the tests) |

<!-- generated: capabilities -->
## Capabilities

Generated from the manifest; do not edit. `docs_check` compares it. After a manifest change, run `BROCANTH_BLESS=1 cargo test -p brocanth-cli --bin brocanth -- docs_check`.
An option is set at build time in `src/modules/errors_tracking.rs`. A setting is read at run time from these layers, lowest first: the default, the module file, the config file (with a `ConfigSource`), the environment, the flags.

| | |
|---|---|
| Needs | none |
| After | [`errors`](errors.md) |
| Provides | none |
| Requires | none |
| Uses | none |
| Adapts to | [`i18n-routing`](i18n-routing.md): its test asks for paths under the `/en` segment, which the redirect leaves alone |
| Contributes | `AgentsSection` `errors-tracking`: what an event holds and what it never holds |
| Collects | none |
| Exports | none |
| Hooks | none |
| Options (build time) | none |
| Settings (run time) | `[error_tracking]`: `dsn`, `environment`, `release`, `queue`, `timeout_secs`, `repeats_per_minute`, `flush_secs` |
<!-- end generated: capabilities -->

## What it does

The `errors` module tells its reporters about every 5xx and every panic.
This module adds one reporter, `brocanth_errors::Tracker`. It sends each
failure to Sentry or GlitchTip as a Sentry envelope: three lines of JSON
in one POST to `/api/<project>/envelope/`. GlitchTip reads the same
protocol, so one DSN form serves both.

```sh
brocanth add errors-tracking
my-blog --error_tracking.dsn=https://<key>@o1.ingest.sentry.io/<project>
```

With no DSN the plugin is registered and does nothing. A wrong DSN stops
the start with a `help:` line.

**The request path never waits.** The reporter runs on the request's
thread. It copies the fields it sends into an event and puts the event on
a bounded queue (`queue`, 64). It never blocks: a full queue drops the
event and counts it. One task posts the events in order, each with a
timeout (`timeout_secs`, 5). A post is not retried: a lost event is
counted, and the log line of the failure stays.

**A stop sends what is queued.** In `shutdown`, the plugin waits until the
task has posted every event queued so far, for at most `flush_secs` (2)
and never past the grace period. The events still queued after that are
counted as dropped.

**A repeat is counted, not sent.** One failure is one status, origin,
method, route and message. It is sent `repeats_per_minute` (1) times a
minute; the rest are counted. A failure in a loop does not use the
project's quota.

**A 429 pauses the sending.** When the server answers 429, the tracker
sends nothing until its `retry-after` (seconds) ends. Without the header,
it reads the longest pause in `x-sentry-rate-limits`, else it waits a
minute. An event reported in a pause is counted and left out.

`Tracker::stats()` gives the counts: queued, sent, dropped, repeated,
rate limited and failed. The tracker is in the application's services
when a DSN is set: `app.core.services().get::<brocanth_errors::Tracker>()`.

## What an event holds

| Field | From |
|---|---|
| `exception` | the message, and its causes, innermost first (a hook's error `source()` chain) |
| `level` | `fatal` for a panic, `error` for the rest |
| `transaction` | the method and the route pattern: `GET /users/{id}` |
| `request.method` | the method |
| `tags` | `origin` (`page`, `hook`, `panic`), `status`, `method`, `route`, `request_id` |
| `release` | `[error_tracking] release`, else `<name>@<version>`, with `+<sha>` when `GIT_SHA` was set at build time |
| `environment` | `[error_tracking] environment` |

The request id is the `x-request-id` header. The
[`observability`](observability.md) module puts one on every request, so
an event names the log lines of its request. Without that module, the id
is the one the client sent, if any.

The route is the pattern of the page table that the path matches. A
failure in a hook, before the table, has no route.

## What an event never holds

The scrub list. Nothing on it leaves the process, and no setting turns it
on:

- the path, which holds ids: the route pattern goes instead;
- the query string;
- every request header: `cookie`, `authorization`, `proxy-authorization`,
  `x-api-key`, and the rest;
- the request body and any form field;
- the client address and the user agent;
- the request state and the session.

The message is the error's own text. A message that holds a secret sends
it. Put the cause in a message, never a token or a password.

## What it writes

Files:

- `src/plugins/error_tracking/mod.rs`: names the crate's plugin
  (`ErrorTracking`) with the binary's release, and its settings. Its test
  starts a fake Sentry endpoint, sends a 500, a panic and a 404 through
  the application, and checks two envelopes with no secret in them.

Slots:

- src/plugins/mod.rs: `pub mod error_tracking;`
- src/plugins/mod.rs (the builder chain)
- src/plugins/mod.rs (the provider list)
- config/<env>.toml: `[error_tracking]`
- AGENTS.md: `## Error tracking`

## Settings

Section `[error_tracking]`, the plugin's instance name, not the module key.
Environment variable: `$<APP>_ERROR_TRACKING__<KEY>`. Flag:
`--error_tracking.<key>`. Rename or hide a flag in
`src/modules/errors_tracking.rs`.

| Key | Kind | File value | Flag | Help |
|---|---|---|---|---|
| `dsn` | text | `""` | `--error_tracking.dsn` | The Sentry or GlitchTip DSN. Empty: nothing is sent. |
| `environment` | text | `"development"` | `--error_tracking.environment` | The environment the events are filed under. Production reads the default, `"production"`. |
| `release` | text | `""` | `--error_tracking.release` | The release the events are filed under. Empty: `<name>@<version>`, `+GIT_SHA` at build. |
| `queue` | integer | `64` | `--error_tracking.queue` | Events waiting to be sent. A full queue drops an event and counts it. |
| `timeout_secs` | integer | `5` | `--error_tracking.timeout_secs` | Seconds one post may take. |
| `repeats_per_minute` | integer | `1` | `--error_tracking.repeats_per_minute` | Events of one failure sent per minute. The rest are counted. |
| `flush_secs` | integer | `2` | `--error_tracking.flush_secs` | Seconds a stop waits to send what is queued, inside the grace period. |

<!-- generated: upgrading -->
## Upgrading

Generated from the manifest's `Upgrade` declarations; do not edit. `brocanth upgrade` prints these steps for a project at an older revision, and records them in `brocanth.lock` until `brocanth upgrade --done errors-tracking@<revision>`. This module writes revision 3; revision 1 covers a project from before revisions.

- **Revision 3**: its test sends an `Authorization: Basic` header, which a bearer hook does not answer.
- **Revision 2**: no change to its own files: its parent `errors` moved to revision 3, and the record and the lock move with it.
<!-- end generated: upgrading -->

## Decisions

**Decision (2026-12-26): a small envelope client on reqwest, not the
`sentry` crate.** Reason: an envelope is three lines of JSON and one
POST. The `sentry` crate brings its own types, a transport, a session
and breadcrumb layer, and its own HTTP stack features. The client here
is about 600 lines, tests aside, on crates the workspace already links: reqwest 0.13
with rustls (as `brocanth-webhooks` and `brocanth-auth` take it), tokio,
serde_json and getrandom. The lock file gains no crate.

**Decision: the key is `errors-tracking` and the section is
`[error_tracking]`.** Reason: a module key with a hyphen names its parent
(`modules::tests`), and this module is a child of `errors`. The section
is the plugin's instance name, as with `middleware-csrf` and `[csrf]`, so
the flag is `--error_tracking.dsn`.

**Decision: the DSN is a plain setting, not a secret.** Reason: the key
in a DSN is public; a browser SDK ships it. A flag may carry it.

**Decision: the route pattern, never the path.** Reason: a path holds
ids (`/users/7`), which can be personal data, and which split one failure
into many issues. The pattern groups them and names the page.

**Decision: no header leaves, not even an allowed list.** Reason: a
header that looks harmless today is renamed or reused tomorrow. The
request id is the one value read from a header, and it is sent as a
tag.

**Decision: a post is not retried.** Reason: a retry keeps an event in
memory and the task busy while the tracker is down, which is when the
queue fills. The failure is in the log either way; the count says how
many events were lost.

**Decision: a full queue drops the new event.** Reason: the reporter must
not wait, and the first events of an incident say more than the last.

**Decision: the panic report carries the method and the request id.**
Reason: both come from the request line and its headers, which no hook
writes, like the `accept` header the panic page already reads. The
request state stays unread (PLAN.md ADR 8).

## Read more

- [`errors`](errors.md)
- [`observability`](observability.md): the request id
- Source: [`crates/brocanth-errors/src/tracking/mod.rs`](../../crates/brocanth-errors/src/tracking/mod.rs)
