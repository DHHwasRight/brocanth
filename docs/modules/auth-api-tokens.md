# `auth-api-tokens`

Personal API tokens: made at `/account/tokens`, shown once, kept as a
digest, sent as `Authorization: Bearer`.

The wizard calls it: *Personal API tokens: programs send Authorization: Bearer*.

| | |
|---|---|
| Categories | **Routes**, Middleware, Enhancer |
| Wizard question | Doors |
| Default | off |
| Presets | none |
| Part of | [`auth`](auth.md), off until you tick it |
| Conflicts | [`static`](static.md): this module needs a running server |
| Outside the runtime | no |
| Crates | `brocanth-auth` (through `auth`), `http` |
| Without it | no API tokens; a program reaches the application only through the pages, with a session cookie |

<!-- generated: capabilities -->
## Capabilities

Generated from the manifest; do not edit. `docs_check` compares it. After a manifest change, run `BROCANTH_BLESS=1 cargo test -p brocanth-cli --bin brocanth -- docs_check`.
An option is set at build time in `src/modules/auth_api_tokens.rs`. A setting is read at run time from these layers, lowest first: the default, the module file, the config file (with a `ConfigSource`), the environment, the flags.

| | |
|---|---|
| Needs | [`auth-screens`](auth-screens.md): the token page shares its helpers, and a new token types the password again at /account/elevate |
| After | [`auth-screens`](auth-screens.md), [`auth-screens`](auth-screens.md) |
| Provides | none |
| Requires | none |
| Uses | `PgPool` (a Postgres pool): accounts are in Postgres, so the generated end-to-end test is left out |
| Adapts to | [`i18n-routing`](i18n-routing.md): the token pages and `/api/token` say `pub const LOCALIZED: bool = false;`: one URL for every locale |
| Contributes | `AgentsSection` `auth-api-tokens`: how a bearer token reaches a handler, and what it may do there |
| Collects | none |
| Exports | none |
| Hooks | `bearer` (Identify, required): read `Authorization: Bearer`: 401 for a bad token, 429 after too many, the account and its scopes on the request for a good one |
| Options (build time) | none |
| Settings (run time) | `[api_tokens]`: `max_failures`, `window_secs` |
<!-- end generated: capabilities -->

## What it writes

Files:

- `src/plugins/api_tokens/mod.rs`: `PREFIX` and `SCOPES`, the plugin
  that holds `[api_tokens]`, the `bearer` hook, and the helpers a handler
  calls: `tokens`, `bearer`, `require`, `unauthenticated`, `rows`. With
  the store in memory, it also holds tests that walk the page, the hook
  and the example route through the application.
- `src/pages/account/tokens/index.rs`: `/account/tokens`. GET lists the
  account's tokens and draws the form. POST makes a token and shows it,
  once, in the answer.
- `src/pages/account/tokens/revoke.rs`: `/account/tokens/revoke`. POST
  revokes one of the account's tokens.
- `src/pages/account/tokens/screens.rsx`: the markup of the page.
- `src/pages/api/token.rs`: `/api/token`, a route a token reaches. GET
  wants the `read` scope and answers the account and the scopes as JSON.
  DELETE revokes the token that sent it.

Slots:

- src/plugins/mod.rs (the module list): `pub mod api_tokens;`
- src/plugins/mod.rs (the registration): the `BearerTokens` hooking plugin
- config/<env>.toml: `[api_tokens]`
- the route table: `/account/tokens`, `/account/tokens/revoke`, `/api/token`
- AGENTS.md: `## Personal API tokens`

The table is `brocanth_auth_api_tokens`. `auth` lists it, because
`PgStore::migrate` creates it with the other auth tables.

## The token

`<prefix>_pat_<id>_<secret>`, for example
`my_blog_pat_3f9c0a7e51d2b846_<64 hex digits>`.

- `prefix` is `PREFIX`, the project name to start with: 2 to 24
  lowercase letters, digits or `_`. `pat` is the kind, a personal access
  token. A secret scanner matches
  `<prefix>_pat_[0-9a-f]{16}_[0-9a-f]{64}`.
- `id` is 8 random bytes in hex. It finds the row; it is not a secret.
- `secret` is 32 bytes from the operating system's CSPRNG, in hex.

The store keeps the SHA-256 of the whole token, the name, the scopes, the
time it was made, the last use, the end of its life (or none) and the
time it was revoked (or none).

## In a handler

```rust
use crate::plugins::api_tokens;

pub fn handle(ctx: &mut Ctx) -> Result<Response, Error> {
    // 401 without a token, 403 without the scope, each with
    // `WWW-Authenticate`.
    let bearer = api_tokens::require(ctx, "read")?;
    // Decide what bearer.account() may do, as for a session.
    ...
}
```

With `policy`, `Bearer::gate("read")` is the scope as a row predicate.
AND it to the account's own rule, so a token reaches only the rows its
account reaches:

```rust
Pred::eq(PostColumn::AuthorId, who.account().as_str()).and(who.gate("read"))
```

## Settings

Section `[api_tokens]`. Environment variable: `$<APP>_API_TOKENS__<KEY>`.
Flag: `--api_tokens.<key>`. No secret.

| Key | Kind | File value | Flag | Help |
|---|---|---|---|---|
| `max_failures` | integer | `20` | `--api_tokens.max_failures` | Bad tokens one address may send in a window, 1 to 10000. |
| `window_secs` | integer | `60` | `--api_tokens.window_secs` | The window those bad tokens count in, in seconds, 1 to 86400. |

A value outside its range stops the start with a `help:` line. So does a
`PREFIX` or a scope in `SCOPES` that a token cannot carry.

<!-- generated: upgrading -->
## Upgrading

Generated from the manifest's `Upgrade` declarations; do not edit. `brocanth upgrade` prints these steps for a project at an older revision, and records them in `brocanth.lock` until `brocanth upgrade --done auth-api-tokens@<revision>`. This module writes revision 3; revision 1 covers a project from before revisions.

- **Revision 3**: `too_many_bad_tokens_from_one_address_wait` tries again from a new address when its requests cross the end of a failure window, so a slow machine does not fail it.
- **Revision 2**: with `i18n-routing`, `/account/tokens`, `/account/tokens/revoke` and `/api/token` say `pub const LOCALIZED: bool = false;`: one URL for every locale, no redirect.
<!-- end generated: upgrading -->

## Decisions

- **SHA-256, not argon2id.** A slow hash protects a secret a person
  chose, which has few bits, from a guesser who holds the database. A
  token has 256 bits from the CSPRNG, and nobody enumerates that space,
  fast hash or slow. A slow hash would cost each API request tens of
  milliseconds of CPU, and give a stranger a lever to burn it.
- **Look up by id, compare in constant time.** The id finds the row by
  its primary key; the digest is compared with `subtle`. An unknown id is
  compared against zeros, so it takes the same steps as a wrong secret. A
  malformed token costs no query.
- **One answer for every refusal.** A malformed, unknown, wrong, expired
  or revoked token is 401 with
  `WWW-Authenticate: Bearer realm="<prefix>", error="invalid_token"`. The
  caller learns nothing from the reason; the owner sees it on the page.
- **The hook authenticates, the handler authorizes.** The `bearer` hook
  checks every request that sends a token, so no handler sees a refused
  one. Which scope a route wants is the handler's call, through
  `require`.
- **A token never holds more than its account.** A `Bearer` is the
  account and a set of scopes. The handler decides what the account may
  do, then the scope narrows it. A scope the application drops from
  `SCOPES` grants nothing on the tokens that hold it. A bearer request is
  never staff: staff come from a session, and a bearer request has none.
- **A bearer request carries no cookie and needs no CSRF token.** The
  hook removes the `Cookie` header from a request it authenticated, and
  puts `brocanth_middleware::CsrfExempt` on it. A page on another site
  cannot make a browser send `Authorization`, so there is nothing to
  forge. With the cookie gone, no handler acts on a session the request
  did not prove. The CSRF check ignores the marker on a request that
  still has a cookie. The token page is a session page and keeps its
  check.
- **A new token wants a fresh password.** `ApiTokens::issue` takes an
  `AccountHolder`, which an impersonated session cannot build, and
  refuses one that did not type its password in the last 15 minutes. The
  page sends the browser to `/account/elevate?then=/account/tokens`. A
  token outlives every session, so a stolen cookie must not mint one.
- **Shown once.** The answer to the form shows the token, with
  `Cache-Control: no-store`. No redirect, no flash, no mail: each would
  put it somewhere else.
- **Failed tokens are counted in the hook, per address.** After
  `max_failures` bad tokens in `window_secs`, every bearer request from
  that address answers 429 with `Retry-After` until the window ends,
  before any lookup. The count is the rate limiter's fixed window
  (`brocanth_middleware::rate_limit::MemoryStore`), so the module needs
  no `middleware-rate-limit` rule, and `check --deploy` has nothing to
  warn about: a project without that module is not left open. The address
  is the one a trusted proxy reported, else the socket's; an IPv6
  address counts by its `/64`. The count is per process, as the
  rate limiter's memory store is. Behind a proxy, configure the trusted
  proxy headers, or every client shares the proxy's address.
- **The last use is written at most once in five minutes.** A busy token
  would otherwise write its row on each request. The store never moves
  it back.
- **Revoked and expired tokens keep their row.** The page shows them,
  marked, so the owner sees what happened. Nothing deletes a token.
- **A token survives a password change and "sign out everywhere".** It
  is a credential of its own, for a program, as on GitHub. Its owner
  revokes it on its page.
- **The prefix and the scopes are code.** They are the same in every
  environment, and a token made under one prefix must keep working in
  each. The prefix starts as the project name.
- **The table follows the other auth tables.** `PgStore::migrate` creates
  it on boot, idempotently, under the same advisory lock. No row-level
  security, as on the other `brocanth_auth_*` tables: the application is
  the only reader, and each statement names the account or the id.
- **No generated test with Postgres.** With `db`, accounts are in
  Postgres, and a test of the pages would need a database. The store's
  part runs in the crate's conformance suite against Postgres, in a
  schema of its own.

## Read more

- Runtime: [`crates/brocanth-auth/src/api_tokens.rs`](../../crates/brocanth-auth/src/api_tokens.rs)
- Source: [`crates/brocanth-auth/src/scaffold/api_tokens.rs`](../../crates/brocanth-auth/src/scaffold/api_tokens.rs)
- Golden: [`crates/brocanth-auth/tests/golden/auth-api-tokens.txt`](../../crates/brocanth-auth/tests/golden/auth-api-tokens.txt)
