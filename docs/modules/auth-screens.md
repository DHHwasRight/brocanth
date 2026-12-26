# `auth-screens`

Sign-up, sign-in, sign-out, reset, verify and TOTP pages under `/account`.

The wizard calls it: *Sign-up, sign-in and reset pages*.

| | |
|---|---|
| Categories | **Routes**, Enhancer |
| Wizard question | Doors |
| Default | off |
| Presets | none |
| Part of | [`auth`](auth.md), off until you tick it |
| Conflicts | [`static`](static.md): this module needs a running server |
| Outside the runtime | no |
| Crates | `brocanth-auth` (through `auth`) |
| Without it | no account pages; the auth services are there and nothing calls them |

<!-- generated: capabilities -->
## Capabilities

Generated from the manifest; do not edit. `docs_check` compares it. After a manifest change, run `BROCANTH_BLESS=1 cargo test -p brocanth-cli --bin brocanth -- docs_check`.
An option is set at build time in `src/modules/auth_screens.rs`. A setting is read at run time from these layers, lowest first: the default, the module file, the config file (with a `ConfigSource`), the environment, the flags.

| | |
|---|---|
| Needs | [`rsx`](rsx.md): the screens are `.rsx` components inside the layout; [`input`](input.md): each form is read with `ctx.read`, which `input` writes; [`middleware-csrf`](middleware-csrf.md): every form posts, and a post without the CSRF check is a post any site can make; [`mail`](mail.md): the verification and reset links leave by mail; [`flash`](flash.md): a screen says what happened on the page it redirects to |
| After | [`rsx`](rsx.md), [`input`](input.md), [`middleware-csrf`](middleware-csrf.md), [`mail`](mail.md), [`flash`](flash.md), [`auth`](auth.md), [`flash`](flash.md), [`mail`](mail.md), [`auth-lockout`](auth-lockout.md) |
| Provides | none |
| Requires | none |
| Uses | `PgPool` (a Postgres pool): accounts are in Postgres, so the generated end-to-end test is left out |
| Adapts to | [`i18n-routing`](i18n-routing.md): each page says `pub const LOCALIZED: bool = false;`: one URL for every locale; [`auth-lockout`](auth-lockout.md): sign-in counts wrong passwords and mails the owner of a locked account; a reset lifts the lock; [`auth-otp`](auth-otp.md): sign-in links to the mailed-code page, and a mailed code stands in for the password; [`auth-mfa`](auth-mfa.md): `[auth_mfa] require` decides who owes a second factor, a sign-in that owes one it lacks sets it up first, a sign-in from a new network mails the owner, and the TOTP page draws a QR code |
| Contributes | `AgentsSection` `auth-screens`: which pages the account screens own, and how they are changed |
| Collects | none |
| Exports | `sign_in_posts` (`/account/signin`, `/account/code`, `/account/elevate`): the POST paths that check a password or a code: the sign-in form first, then the second factor and the password check before a sensitive change; `costly_posts` (`/account/signup`, `/account/forgot`): the other POST paths a caller without a session can send that hash a password or send a mail: the sign-up and the reset request |
| Hooks | none |
| Options (build time) | `after_sign_in` = `"/"`: Where a person lands after signing in.; `pending_secs` = `300`: How long a sign-in waits for its second factor, in seconds. |
| Settings (run time) | `[auth_screens]`: `base_url`, `issuer` |
<!-- end generated: capabilities -->

## What it writes

Files:

- `src/pages/account/signup.rs`, `signin.rs`, `signout.rs`, `forgot.rs`,
  `code.rs`, `totp.rs`, `reset/[token].rs`, `verify/[token].rs`
- `src/pages/account/screens.rsx`: the markup of every screen
- `src/plugins/auth_screens/mod.rs`: the plugin and the helpers every page
  shares. With the store in memory, it also holds tests that walk every
  screen through the application: CSRF on each form, reset and verify
  tokens used twice, a second factor, the same answer for a known and an
  unknown address, and, with `auth-lockout`, a lock that a reset lifts.

Slots:

- src/plugins/mod.rs (the module list): `pub mod auth_screens;`
- config/<env>.toml: `[auth_screens]`
- the route table: the eight routes below
- AGENTS.md: `## Account screens`

| Route | GET | POST |
|---|---|---|
| `/account/signup` | the form | makes the account, mails a link to confirm the address |
| `/account/signin` | the form | checks the password, then opens a session or asks for a code |
| `/account/code` | the form | checks a TOTP or recovery code, then opens the session |
| `/account/signout` | a button | ends the session |
| `/account/forgot` | the form | mails a reset link if the address has an account |
| `/account/reset/{token}` | the form | sets the new password, ends every session |
| `/account/verify/{token}` | a button | confirms the address |
| `/account/totp` | a new key and its `otpauth://` link | confirms the key, shows the recovery codes once |
| `/account/elevate` | the form; `?then=` names the page to go back to | checks the password, and the TOTP code when the account has one, then elevates the session |

With [`auth-lockout`](auth-lockout.md), sign-in goes through the lockout:
it counts wrong passwords and mails the owner when an account locks. A
reset lifts the lock.

With [`auth-otp`](auth-otp.md), the sign-in form links to
`/account/otp`, and `admit` takes a mailed code as the primary factor.

With [`auth-mfa`](auth-mfa.md), `admit` asks `[auth_mfa] require` who
owes a second factor, sends a sign-in that must enrol to
`/account/mfa/setup`, and mails the owner of a sign-in from a new network.
`/account/totp` draws a QR code.

`src/plugins/auth_screens/testing.rs` (with the store in memory) is the
browser the tests of every account module drive: one application, one
cookie jar, the CSRF token.

## Module file

`src/modules/auth_screens.rs`:

| Option | Default | What it does |
|---|---|---|
| `after_sign_in` | `"/"` | Where a person lands after signing in. |
| `pending_secs` | `300` | How long a sign-in waits for its second factor, in seconds. |

## Settings

Section `[auth_screens]`. Environment variable: `$<APP>_AUTH_SCREENS__<KEY>`. Flag: `--auth_screens.<key>`.

| Key | Kind | File value | Flag | Help |
|---|---|---|---|---|
| `base_url` | text | `"http://localhost:3000"` | `--auth_screens.base_url` | The address links in mail start with: scheme, host, port. |
| `issuer` | text | the project title | `--auth_screens.issuer` | The name an authenticator app shows beside the code. |

<!-- generated: upgrading -->
## Upgrading

Generated from the manifest's `Upgrade` declarations; do not edit. `brocanth upgrade` prints these steps for a project at an older revision, and records them in `brocanth.lock` until `brocanth upgrade --done auth-screens@<revision>`. This module writes revision 4; revision 1 covers a project from before revisions.

- **Revision 4**: each page says `pub const LOCALIZED: bool = false;` with `i18n-routing`: one URL for every locale, no redirect.
- **Revision 3**: the auth mails use the mail layout and declare samples for the mail preview.
- **Revision 2**: the generated tests submit the page's own form, and `brocanth-test` is a dev-dependency.
<!-- end generated: upgrading -->

## Decisions

- **Pages, not a mounted router.** Each screen is a file the project owns,
  in its layout, with its renderer. The admin mounts a router because its
  screens belong to the crate. These belong to the application.
- **Five requirements, no adaptation.** `rsx` draws the forms, `input`
  reads them, `middleware-csrf` checks each post, `mail` carries the
  links, `flash` says what happened after a redirect. Without one of them
  a screen is broken or unsafe.
- **A link in mail comes from `base_url`, never from the request.** A
  reset link built from the `Host` header goes where the attacker's
  request said, with the victim's token in it. The plugin refuses to
  start when `base_url` is not an absolute address.
- **A verification link asks for a click.** The GET draws a button and the
  POST spends the token. A mail scanner that follows each link must not
  confirm an address for a person who never saw the mail.
- **The same answer for a known and an unknown address.** Sign-up,
  sign-in and the reset request use the same words and status whatever
  the store holds. The crate makes the timing alike. Only the mail says
  which case it was, and only its owner reads it.
- **The half-finished sign-in is a sealed cookie for minutes.** The
  password passed and the code has not. `Sessions::seal_proof` signs the
  proof with the session key. `Path=/account` keeps the cookie off every
  other request. A page never holds the key.
- **An elevation goes back to `then`, a path on this site.** A `then`
  with a scheme, `//` or `/\` is ignored, so the form is no open
  redirect. An account with TOTP gives its code on the same form: the
  policy does not elevate it on a password alone.
- **No generated test with Postgres.** With `jobs` or `cache`, accounts are
  in Postgres, and a test of the pages would need a database.

## Read more

- Source: [`crates/brocanth-auth/src/scaffold/screens.rs`](../../crates/brocanth-auth/src/scaffold/screens.rs)
- Golden: [`crates/brocanth-auth/tests/golden/auth-screens.txt`](../../crates/brocanth-auth/tests/golden/auth-screens.txt)
