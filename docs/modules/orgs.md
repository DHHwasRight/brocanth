# `orgs`

organizations: members with a role, invitations by mail, an org page under /account/orgs.

The wizard calls it: *Organizations: members, roles and invitations by mail*.

| | |
|---|---|
| Categories | **Routes**, Enhancer |
| Wizard question | Doors |
| Default | off |
| Presets | none |
| Part of | nothing |
| Conflicts | [`static`](static.md): this module needs a running server |
| Outside the runtime | no |
| Crates | `brocanth-orgs` (feature `config` with [`config`](config.md)), `brocanth-test` (tests only) |

<!-- generated: capabilities -->
## Capabilities

Generated from the manifest; do not edit. `docs_check` compares it. After a manifest change, run `BROCANTH_BLESS=1 cargo test -p brocanth-cli --bin brocanth -- docs_check`.
An option is set at build time in `src/modules/orgs.rs`. A setting is read at run time from these layers, lowest first: the default, the module file, the config file (with a `ConfigSource`), the environment, the flags.

| | |
|---|---|
| Needs | [`auth-screens`](auth-screens.md): a member is a signed-in account, and the org pages share the account screens' helpers and sign-in; [`mail`](mail.md): an invitation leaves by mail, inside the mail layout |
| After | [`auth-screens`](auth-screens.md), [`mail`](mail.md), [`policy`](policy.md), [`audit`](audit.md) |
| Provides | none |
| Requires | `PgPool` (a Postgres pool): the orgs are rows in the database the `db` module opens; providers: [`db`](db.md) |
| Uses | none |
| Adapts to | [`policy`](policy.md): a member's `Visitor` carries its account and its org, the members page ANDs `MembershipPolicy` into its `WHERE`, and the orgs tables get `#[db]` policies; [`rls`](rls.md): with `policy`, the database policies of the orgs tables, the `orgs` role the store runs as, and `identity(&member)` for an org page's own queries; [`i18n-routing`](i18n-routing.md): each page says `pub const LOCALIZED: bool = false;`: one URL for every locale, as the account screens; [`audit`](audit.md): each change to an org is an entry of the change history, under the org's row; [`superuser`](superuser.md): with `admin`, the orgs tab reads the session's member of staff: their account id for the history, their grants for a delete; [`backoffice`](backoffice.md): with `admin`, the orgs tab reads the claim a call over the wire carries, so the data side names the member of staff and checks `orgs.owner` |
| Contributes | `AdminPanel` `orgs`, on: a tab at /admin/orgs: every org with its members and invitations; `edit` changes a role or revokes, `owner` deletes; `ConfigCheck` `orgs`: `deploy/migrate` for `[orgs]`; `AgentsSection` `orgs`: how a page enters an org, and how an org-owned table scopes by it |
| Collects | none |
| Exports | `db_policies` (`crate::plugins::orgs::organization_policies`, `crate::plugins::orgs::membership_policies`, `crate::plugins::orgs::invitation_policies`): with `policy` and `rls`, the paths of three `fn(&Role) -> RulePolicies`: the database policies of the orgs tables, for `schema()` |
| Hooks | none |
| Options (build time) | none |
| Settings (run time) | `[orgs]`: `migrate`, `invitation_days` |
<!-- end generated: capabilities -->

## What it writes

Files:

- `src/plugins/orgs/mod.rs`: the plugin (the library's `OrgsPlugin`, with
  `ROLES` checked at start and the invitation mail in the mail preview),
  `ROLES`, `store`, `on_delete` (your rows of a deleted org), `current`
  (the extractor), `path`, `sign_in_first`, `refused`, `back`,
  `invitation_letter`, and the lines the pages draw. With `audit`,
  `store` tells the change history each change. With `admin`, `staff`:
  who acts in the orgs tab.
  With `policy`: `visitor(&member)` and a `policy!` block with the
  entities `Organization`, `Membership` and `Invitation` and their
  `#[db]` policies. With `rls` too: `organization_policies`,
  `membership_policies`, `invitation_policies`, the `orgs` role, and
  `identity(&member)`.
- `src/plugins/orgs/tests.rs`: the screens, walked against `[db] url`
  (§ Tests).
- `src/pages/account/orgs/index.rs`: `/account/orgs`, the account's orgs
  and a form for a new one.
- `src/pages/account/orgs/[slug]/index.rs`: `/account/orgs/{slug}`, the
  members, and for an owner or an admin the role, remove, revoke, invite
  and rename forms; for an owner, the transfer and delete forms. Every
  member has a leave form.
- `src/pages/account/orgs/[slug]/{invite,role,remove,revoke,rename,transfer,delete}.rs`:
  the posts of the org page.
- `src/pages/account/invitations/[token].rs`: the link in the mail. GET
  shows the invitation, POST accepts it.
- `src/pages/account/orgs/screens.rsx`: the markup.

Slots:

- src/plugins/mod.rs: `pub mod orgs;` and the `Orgs` plugin
- config/<env>.toml: `[orgs]`
- the route table: the ten routes above
- with `admin`: the orgs tab in `admin_panels`
- `check --deploy`: `deploy/migrate` for `[orgs]`
- AGENTS.md: `## Organizations`
- with `policy`: `Visitor` gains `account` and `org`
- with `policy` and `rls`: three `.policies(…)` lines in `schema()`

The tables are `brocanth_orgs`, `brocanth_org_members` and
`brocanth_org_invitations` (`brocanth_orgs::SCHEMA`), made at the first
readiness check with `migrate`.

## An org page of your own

```rust
let auth = crate::plugins::auth_screens::services(ctx)?;
let slug = ctx.require("slug")?.to_string();
let Some(session) = crate::plugins::auth_screens::signed_in(ctx, &auth).await else {
    return Ok(crate::plugins::orgs::sign_in_first(ctx, &format!("/orgs/{slug}")));
};
// 404 alike for an unknown org and one the account is not in.
let member = crate::plugins::orgs::current(ctx, session.account.as_str(), &slug).await?;
```

With `policy`, a table of yours that belongs to an org checks the org and
the membership (docs/orgs.md, O3):

```rust
list: org_id == who.org else deny
    && exists Membership(org_id == org_id, account == who.account else deny),
```

## Roles

`ROLES` lists the roles, each a name with a level (`Owner`, `Admin`,
`Member`). The module decides by the level; a page of yours by the name.
An admin invites and manages the members at its level or lower; only an
owner makes, demotes or removes an owner. An org always keeps an owner.

## Delete, rename, transfer

- An owner deletes the org after typing its slug. `on_delete` in
  `src/plugins/orgs/mod.rs` runs in the same transaction: delete or move
  your rows of the org there; an `Err` keeps everything. Under `rls` it
  runs as the `orgs` role, so give that role your table:
  `.writer(crate::plugins::orgs::orgs(), [Command::Select, Command::Delete])`.
- An owner or an admin renames the org. The slug stays, so every link
  keeps working.
- An owner gives the org to another member: that member becomes owner,
  and the owner an admin, in one step.

## The backoffice tab

With `admin`, `/admin/orgs` lists every org, newest first; one org shows
its members and pending invitations. `orgs.read` reads, `orgs.edit`
changes a role or revokes an invitation, `orgs.owner` deletes an org
with its slug typed. The org keeps an owner, and each change is recorded
under the staff member's account id.

## Tests

`src/plugins/orgs/tests.rs` makes an org, invites by mail and accepts
after a sign-up, refuses an invitation for another address, refuses an
org page and a forged post into another org (404), keeps the last
owner, and refuses a post without the CSRF token. It renames an org and
opens the old link, gives an org to a member, deletes one after a wrong
and a right slug, refuses a rename, a transfer and a delete aimed at
another org (404), and a delete without the CSRF token. Each form is the
page's own (`brocanth_test::Form`). The tests need a database at
`[db] url`; with nothing there, each prints `!! SKIPPED`. They share
the tables with whatever else uses that database, so each isolates its
rows by name, and truncates nothing.

<!-- generated: upgrading -->
## Upgrading

Generated from the manifest's `Upgrade` declarations; do not edit. `brocanth upgrade` prints these steps for a project at an older revision, and records them in `brocanth.lock` until `brocanth upgrade --done orgs@<revision>`. This module writes revision 2; revision 1 covers a project from before revisions.

- **Revision 2**: an owner deletes an org (with `on_delete` for your rows) or gives it to a member, an admin renames it; the orgs tab of the backoffice; each change in the change history.
<!-- end generated: upgrading -->

## Decisions

The design and its reasons are [`docs/orgs.md`](../orgs.md), O1 to O24.

## Read more

- Runtime: [`crates/brocanth-orgs/src/store.rs`](../../crates/brocanth-orgs/src/store.rs)
- Source: [`crates/brocanth-orgs/src/scaffold.rs`](../../crates/brocanth-orgs/src/scaffold.rs)
- Golden: [`crates/brocanth-orgs/tests/golden/orgs.txt`](../../crates/brocanth-orgs/tests/golden/orgs.txt)
