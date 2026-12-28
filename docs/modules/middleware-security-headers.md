# `middleware-security-headers`

HSTS, nosniff, a referrer policy, no framing, a CSP that runs dp-swap by hash.

The wizard calls it: *Send the headers a browser reads as policy*.

| | |
|---|---|
| Categories | **Middleware** |
| Wizard question | Doors |
| Default | on in a non-interactive `create` |
| Presets | none |
| Part of | [`middleware`](middleware.md), ticked with its parent |
| Conflicts | [`static`](static.md): this module needs a running server |
| Outside the runtime | no |
| Crates | none |
| Without it | no security headers; a browser sniffs types, frames the pages and runs any inline script |

<!-- generated: capabilities -->
## Capabilities

Generated from the manifest; do not edit. `docs_check` compares it. After a manifest change, run `BROCANTH_BLESS=1 cargo test -p brocanth-cli --bin brocanth -- docs_check`.
An option is set at build time in `src/modules/middleware_security_headers.rs`. A setting is read at run time from these layers, lowest first: the default, the module file, the config file (with a `ConfigSource`), the environment, the flags.

| | |
|---|---|
| Needs | none |
| After | none |
| Provides | none |
| Requires | none |
| Uses | none |
| Adapts to | [`admin`](admin.md): the CSP allows the admin's inline script by hash; [`gtag`](gtag.md): the CSP allows the consent script by hash and Google's origins |
| Contributes | `AgentsSection` `middleware-security-headers`: how to inline a script under the Content-Security-Policy |
| Collects | none |
| Exports | none |
| Hooks | `set` (Encode, required): send the policy headers on each response |
| Options (build time) | none |
| Settings (run time) | `[security_headers]`: `behind_tls`, `nosniff`, `referrer_policy`, `permissions_policy`, `hsts.enabled`, `hsts.max_age`, `hsts.include_subdomains`, `hsts.preload`, `csp.enabled`, `csp.report_only`, `csp.report_uri` |
<!-- end generated: capabilities -->

Hooks: `security_headers.set`, required, so
`src/modules/middleware_security_headers.rs` has no `hooks` field.

## What it writes

Slots:

- src/plugins/mod.rs (the builder chain)
- src/plugins/mod.rs (the provider list): `middleware-security-headers brocanth_middleware::SecurityHeaders`
- src/plugins/mod.rs (the hook record): `brocanth_middleware::SecurityHeaders`
- config/<env>.toml: `[security_headers]`
- AGENTS.md: `## Security headers`

The registration reads `[security_headers]` through `plugin_hooking_from_config` with `config`. With `admin`, it uses `plugin_hooking_from_config_with` and adds the admin's inline script hash on top of what the file says. Without `config`, it starts from `SecurityHeadersConfig::default()` and applies the environment and the flags. `frames` and `csp.directives` are file-only: they are not declared, and a flag cannot spell them.

## Settings

Section `[security_headers]`, the plugin's instance name, not the module key. Environment variable: `$<APP>_SECURITY_HEADERS__<KEY>` (a dot in the key is `__`). Flag: `--security_headers.<key>`. Rename or hide a flag in `src/modules/middleware_security_headers.rs`.

| Key | Kind | File value | Flag | Help |
|---|---|---|---|---|
| `behind_tls` | bool | `false` | `--security_headers.behind_tls` | Every request arrives through a TLS terminator, so HSTS always goes out. False in development: HSTS from localhost pins the name in the browser. |
| `nosniff` | bool | `true` | `--security_headers.nosniff` | Send `X-Content-Type-Options: nosniff`. |
| `referrer_policy` | text | `"strict-origin-when-cross-origin"` (commented out) | `--security_headers.referrer_policy` | The `Referrer-Policy`. Empty means none. |
| `permissions_policy` | text | `"camera=(), microphone=(), geolocation=(), payment=(), usb=()"` (commented out) | `--security_headers.permissions_policy` | The `Permissions-Policy`. Empty means none. |
| `hsts.enabled` | bool | `true` | `--security_headers.hsts.enabled` | Send `Strict-Transport-Security`. |
| `hsts.max_age` | integer | `31536000` | `--security_headers.hsts.max_age` | How long the browser remembers HTTPS-only, in seconds. |
| `hsts.include_subdomains` | bool | `false` | `--security_headers.hsts.include_subdomains` | The HSTS rule covers every subdomain too. Only when the person who owns the domain says so. |
| `hsts.preload` | bool | `false` | `--security_headers.hsts.preload` | Ask to be on the browsers' built-in HSTS list. Hard to undo: removal takes months to reach users. |
| `csp.enabled` | bool | `true` | `--security_headers.csp.enabled` | Send a `Content-Security-Policy`. |
| `csp.report_only` | bool | `false` | `--security_headers.csp.report_only` | Send the policy as `Content-Security-Policy-Report-Only`. |
| `csp.report_uri` | text | `"/csp-reports"` (commented out) | `--security_headers.csp.report_uri` | Where a browser reports what the policy blocked. Empty means none. |

<!-- generated: upgrading -->
## Upgrading

Generated from the manifest's `Upgrade` declarations; do not edit. `brocanth upgrade` prints these steps for a project at an older revision, and records them in `brocanth.lock` until `brocanth upgrade --done middleware-security-headers@<revision>`. This module writes revision 4; revision 1 covers a project from before revisions.

- **Revision 4**: the comment above the registration says the policy allows five inline scripts (dp-mutate, prefetch, dp-morph, dp-query and dp-window); the policy itself allows dp-window by hash with no change to the file.
- **Revision 3**: the comment above the registration says the policy allows four inline scripts (dp-mutate, prefetch, dp-morph and dp-query); the policy itself allows dp-query by hash with no change to the file.
- **Revision 2**: the comment above the registration says the policy allows three inline scripts (dp-mutate, prefetch and dp-morph), not two; nothing else changes.
<!-- end generated: upgrading -->

## Read more

- [Middleware](../middleware.md)
- Source: [`crates/brocanth-middleware/src/scaffold.rs`](../../crates/brocanth-middleware/src/scaffold.rs)
