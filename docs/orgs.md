# Organizations: `orgs`

Design of the `orgs` module: organizations, members, roles and
invitations, with the org on the policy subject. Written 2026-12-27.
Phase 1 is built (§12); the later phases are plans.

The row in `docs/module-candidates.md`: *Organizations, members, roles,
invitations; policy subject carries the org*, size L, value 4, "fits
`brocanth-policy` `Exists`". Prior art: Clerk Organizations and the
better-auth organization plugin.

## 1. Goals

1. A person creates an organization and becomes its owner.
2. An owner or an admin invites a person by address. The invitation
   leaves by mail, in the mail layout, with a link that works once.
3. The invited person accepts when signed in, or signs up or signs in
   first and then accepts.
4. An owner or an admin lists the members, changes a role and removes a
   member. A member leaves. An organization always keeps one owner.
5. A request in an organization carries that organization on the policy
   subject. A list query scopes by it with `condition()`, and the
   database scopes by it with row-level security. A member of org A
   cannot read or write a row of org B, through the policy or the
   database.
6. Postgres only. The rules are Rust (`policy!` `#[db]`), and the
   database policies come from them (`docs/policy-rls-bridge.md`).
7. Nothing ships unless asked for: the module is off by default, behind
   the crate's `scaffold` feature.

## 2. Non-goals

- Teams inside an organization, nested organizations, and a person with
  two roles in one organization.
- Per-permission roles (a role as a set of grants that a screen edits).
  A role is a name with a level (§7).
- Billing per organization, seats and plan limits (`billing`).
- Single sign-on and domain capture (every person with an address at
  `acme.example` joins `acme`).
- An organization of organizations: the backoffice's staff are not an
  organization (§11).

## 3. Data model

Three tables in the application's Postgres. The crate creates them at the
first readiness check, idempotently, under an advisory lock, as the
`notifications` tables are created (`[orgs] migrate`; off for a project
that keeps `brocanth_orgs::SCHEMA` in a migration).

```sql
brocanth_orgs            (id bigserial PK, slug text UNIQUE, name text, created_at)
brocanth_org_members     (id bigserial PK, org_id → brocanth_orgs ON DELETE CASCADE,
                          account text, role text, created_at, UNIQUE (org_id, account))
brocanth_org_invitations (id bigserial PK, org_id → brocanth_orgs ON DELETE CASCADE,
                          email text, role text, digest bytea UNIQUE, invited_by text,
                          created_at, expires_at, accepted_at, accepted_by, revoked_at)
```

- **The account is text.** Whatever id `brocanth-auth` gives an account
  is stored as its text, as `brocanth_notifications` does. The orgs
  tables have no foreign key into a table another module owns.
- **The slug is the org's name in a URL.** Lowercase letters, digits and
  `-`, 2 to 40 characters, made from the name at creation (`Acme Inc.` →
  `acme-inc`, then `acme-inc-2` when it is taken). It does not change in
  phase 1, so a link stays good.
- **An invitation keeps a digest, not the token.** The token is 32 bytes
  from the operating system's random source, in hex. The table keeps its
  SHA-256 (the reasons of `auth-api-tokens`: 256 random bits need no slow
  hash). The row keeps the address, the role, who invited, the end of its
  life, and how it ended (accepted by whom, or revoked).
- **No row is deleted by a screen but a membership.** A spent, revoked or
  expired invitation keeps its row, and the org page shows only the
  pending ones.

## 4. How a request chooses its organization

**Decision O1: the path names the organization.** An org page is
`/account/orgs/{slug}`; a page of the application's own is, by
convention, `/orgs/{slug}/…`. The page calls the extractor,
`crate::plugins::orgs::current(ctx, slug)`. It reads the session, finds
the org by its slug and the account's membership in it, and answers a
`Member`: the org, the account, the role and its level. No session is a
redirect to the sign-in page. An unknown slug and an org the account is
not a member of answer the same 404: a stranger learns nothing about
which orgs exist.

Reasons:

- **Two tabs, two orgs.** The path is part of each request. With the org
  in the session, a switch in one tab moves the other tab's next form
  post into the other org: a write lands in the wrong tenant, the worst
  bug this module can have.
- **A link names its org.** A shared or bookmarked link opens the same
  org for every member. A link in a mail (an invitation, a
  notification) needs no "switch org first" step.
- **It needs nothing outside the application.** A subdomain needs a
  wildcard DNS record, a wildcard certificate, a session cookie on the
  parent domain (which every subdomain then reads), and a host per org
  in development.
- **It composes with `i18n-routing`.** A localized page is
  `/fr/orgs/acme/…`; the locale segment comes first, and the org
  segment is a plain route parameter (§10).

Options rejected:

- *Session choice (Clerk's "active organization").* The two-tab bug
  above, and a URL that shows another org's page to each member. Phase
  3 may add a remembered *last* org, only to redirect `/` to
  `/orgs/{slug}`: a hint for a landing, never the scope of a request.
- *Subdomain.* The costs above, for a gain (a vanity host) that a
  project can add later with a host-to-slug map in front of the same
  extractor.
- *A header (`X-Org`).* A browser does not send it on a link or a form.

## 5. The policy subject carries the org

**Decision O2: `Visitor` gains `account` (text) and `org` (`i64`).**
With `policy`, the generated `Visitor` of `src/plugins/policy/mod.rs`
has two `#[attr]` fields more: the account as text and the org's id.
`crate::plugins::orgs::visitor(&member)` builds it from the extractor's answer. With `rls`,
each `#[attr]` field is a setting (`brocanth.account`, `brocanth.org`),
so the same subject sets the database identity (`identity(&member)`).

**Decision O3: an org-owned row checks the org and the membership.** The
rule for a table of the application with an `org_id` column is:

```rust
list: org_id == who.org else deny
    && exists Membership(org_id == org_id, account == who.account else deny),
```

`org_id == who.org` scopes the request to the org in its path. The
`exists` clause asks the membership table again. So the org on the
subject is not trusted alone: a page that builds a `Visitor` with an org
the account does not belong to (a bug, or a slug read without the
extractor) still reads nothing. The database runs the same rule (O8).
`else deny` makes a visitor with no org or no account read nothing.

**Decision O4: a list scopes with `condition()`, a write with
`Verified`.** As everywhere in brocanth: the page ANDs
`Policy.list(&visitor).condition()` into its `WHERE`, so a paginated
list never filters after it reads, and a write spends the `Verified` of
its `admission`. The org's own screens do the same: the members page
passes `MemberPolicy.list(&visitor).condition()` to
`OrgStore::members`, which ANDs it beside the org id.

Options rejected:

- *The org alone, with no `exists`.* One fewer subquery per row. But
  then the subject is the only guard, and a subject built by hand with
  the wrong org reads that org.
- *Membership alone (`exists` with no `org_id == who.org`).* A member of
  two orgs would see both orgs' rows on one org's page.
- *A tenant id per table as a Postgres `GENERATED` column from a
  setting.* It moves the rule out of `policy!`, which the bridge reads.

## 6. Row-level security

**Decision O5: the orgs tables have `#[db]` policies, and the store runs
as its own role.** With `policy` and `rls`, `src/plugins/orgs/mod.rs`
holds three `#[db]` policies and exports `db_policies`, which
`schema()` takes (as `notifications` and `storage-index` do):

| Table | A request (`app_user`) reads | A request writes |
|---|---|---|
| `brocanth_orgs` | the orgs it is a member of (`exists Membership`) | nothing |
| `brocanth_org_members` | its own memberships, and the members of its current org | nothing |
| `brocanth_org_invitations` | the invitations of its current org, as a member | nothing |

Only the `orgs` role writes these tables (`.writer(orgs(), …)`), and the
generated plugin runs the store as it (`OrgStore::as_identity`). A
request that runs SQL of its own as `app_user` reads only what the table
above says, and writes nothing. Reason: the store's statements cross
orgs by design (the list of one account's orgs; an invitation read by
its token before the reader is a member), so no per-request rule fits
them. The writer role is the floor `storage-index` uses for the same
shape.

**Decision O6: no self-reference in the members policy.** The members
rule is `account == who.account else deny || org_id == who.org else
deny`, with no `exists Membership`: a policy on a table that queries the
same table recurses in Postgres. The other two tables and every
application table use `exists Membership`, and Postgres applies the members
policy inside that subquery, for the request's role. The rows the
subquery needs are the reader's own, which the first arm admits
(bridge decision 15).

**Decision O7: without `rls`, the store runs as the login role.** The
tables are then like the auth tables: the application is the only
reader, and every statement names the org, the account or the digest.

**Decision O8: an org-owned table of the application follows O3 in
`#[db]`.** `rls make` writes the same `exists` as a database policy, and
`from_rules` grants `app_user` `SELECT` on `brocanth_org_members`
(bridge decision 15). `crates/brocanth-orgs/tests/rls.rs` proves it on a
forced table with a login role that is neither owner nor superuser.

## 7. Roles

**Decision O9: a role is a name with a level.** The levels are fixed:
`Owner`, `Admin`, `Member`. The module decides by the level; the
application decides by the name. The default roles are `owner`,
`admin` and `member`. A project adds its own in `ROLES`, in
`src/plugins/orgs/mod.rs`:

```rust
pub const ROLES: &[(&str, Level)] = &[
    ("owner", Level::Owner),
    ("admin", Level::Admin),
    ("billing", Level::Member),  // a project's own: reads like a member
    ("member", Level::Member),
];
```

A page of the application that only `billing` may open checks
`member.role() == "billing"` (or a `#[db]` rule on the role column). The
module never grants more than the level.

What each level may do in the module:

| | Member | Admin | Owner |
|---|---|---|---|
| See the org page and its members | yes | yes | yes |
| Invite, with a role of this level or lower | no | yes | yes |
| Revoke a pending invitation | no | yes | yes |
| Change a role of a member at this level or lower, to this level or lower | no | yes | yes |
| Remove a member at this level or lower | no | yes | yes |
| Leave | yes | yes | yes, unless the last owner |

So an admin cannot make an owner, demote an owner or remove an owner.

Reasons: a fixed set of levels keeps the module's own checks a
comparison, which a test covers in full. A role as a set of grants needs
a screen that edits grants, and a policy that reads them per row; that
is phase 4, if a project asks. The role is text, so a new role needs no
migration.

Options rejected: *an enum in the crate* (a project could not add a
role); *a permission table* (phase 4, above).

## 8. Removal and the last owner

**Decision O10: an org always has an owner.** A role change or a removal
that would leave the org with no owner is refused, with
`OrgError::LastOwner` and a `help:` line ("make another member owner
first"). The check and the change run in one transaction that first
locks the org's row (`SELECT … FOR UPDATE`). Two owners who demote each
other at once take turns, and the second one sees one owner left.

Reasons: an org with no owner has nobody who can name an owner again,
short of SQL. A lock on the org row orders every change to its members
with one statement, where a count without a lock lets two transactions
each see two owners.

**Decision O11: deleting an org is phase 2.** It cascades over members
and invitations, and over the application's own rows, which the module
cannot see. Phase 2 adds it with a confirmation (type the slug) and a
hook for the application's tables.

## 9. Invitations

**Decision O12: the flow.**

1. An owner or an admin types an address and picks a role on the org
   page. The store makes the token, keeps its digest, and the page mails
   the link `/account/invitations/{token}`, with `Screens::link` (never
   from the request's host). The letter is a `brocanth_mail::Letter` in
   the mail layout, and the plugin declares it as a mail preview sample
   (`org-invitation`).
2. The link's page shows the org, the role and the address, without a
   session too. Signed in with the invited address, the person presses
   *Accept*, and lands on the org page.
3. Not signed in, the page links to the sign-in and the sign-up pages
   with `next=/account/invitations/{token}`. The sign-in page keeps
   `next` and lands there after the sign-in (`auth-screens`).

**Decision O13: accepting needs the token and the invited address.** The
signed-in account's address must equal the invitation's, compared in
lowercase. A forwarded link does not let a second person join as the
first. The token alone is the proof that the mail arrived; the address
is the proof that the right account uses it. An account that signs up
with the invited address after the invitation, and holds the token,
owns that mailbox's link: the module does not ask for a verified address
in phase 1.

**Decision O14: one answer for a bad link.** An unknown, spent, revoked
or expired token is one page: "This invitation is not valid any more".
The reason is on the org page, for the people who sent it.

**Decision O15: an invitation ends.** It lives `[orgs] invitation_days`
(7 by default, 1 to 90). It is spent by an accept, or revoked by an
owner or an admin. A second invitation to the same address in the same
org is refused while one is pending. The store does not know a member's
address (the account is text, and the addresses are the auth module's),
so an invitation to a member is sent; its accept answers "a member
already" and spends nothing.

Options rejected:

- *The token in the database.* Read access to a backup would then join
  every org with a pending invitation.
- *Accept with any signed-in account.* A forwarded link joins the wrong
  person.
- *Create the account from the invitation.* It would duplicate the
  sign-up page and its rules (password length, enumeration defence).

## 10. Impersonation, API tokens and i18n

**Decision O16: an impersonated session reads, and does not write.**
Support acting as a customer sees the customer's orgs and members, and
cannot create an org, invite, accept, change a role or remove. The pages
check `AccountHolder::of(&session)`, which an impersonated session
cannot build, as the token page of `auth-api-tokens` does. A change of
membership by support goes through the backoffice (§11), under the
staff member's name.

**Decision O17: an API token acts as its account in the org of the
path.** A `Bearer` is an account and scopes. A route of the application
at `/api/orgs/{slug}/…` builds its `Member` from the bearer's account
with `OrgStore::membership`, and the rules of O3 apply. Phase 3 adds
tokens that belong to an org (a machine member), not to a person.

**Decision O18: the org screens keep one URL.** With `i18n-routing`,
each page under `/account/orgs` and `/account/invitations` says
`pub const LOCALIZED: bool = false;` (U25 of `docs/i18n-urls.md`): the
account cookies are scoped to `Path=/account`, and the screens have no
translation. A page of the application under `/orgs/{slug}` is
localized as any other page: `/fr/orgs/acme/…`.

## 11. The backoffice

Phase 2. An `orgs` tab in the backoffice (`docs/backoffice.md`, RBAC per
tab): *read* lists orgs and their members and pending invitations;
*edit* changes a role and revokes an invitation; *owner* deletes an
org. Each change is under the staff member's name in the audit trail. It
reads the tables as the `orgs` role, not as a request, because staff are
not members.

## 12. Phases

**Phase 1 (built).**

- The crate `brocanth-orgs`: the tables, `OrgStore` (create, the
  extractor's lookup, my orgs, members with a condition, invite, the
  invitation by token, accept, revoke, change role, remove, leave), the
  levels and the role list, the last-owner guard, the invitation token
  and its digest, the plugin.
- The module `orgs` behind `scaffold`: the plugin file, `current` (the
  extractor), the screens under `/account/orgs` and
  `/account/invitations`, the invitation mail and its preview sample,
  `[orgs]` settings, AGENTS.md, and with `policy` the subject and the
  three `#[db]` policies, with `rls` their database policies and the
  `orgs` writer role.
- Tests: the store on Postgres in a schema of its own; the policy and
  row-level security on a forced table with an org-owned example table,
  for list, single read, update and insert across orgs; the agreement
  test of each `#[db]` policy; the generated project's own tests
  (create, invite, accept, cross-org refusal) against `[db] url`.

**Phase 2.** Delete an org, rename it (the slug stays), transfer
ownership in one step, the backoffice tab, an audit entry per change.

**Phase 3.** Org-owned API tokens; a remembered last org for the
landing; invitations by link (no address) with a use count.

**Phase 4.** Roles as sets of grants, if a project needs them.

## 13. Decisions, in one list

| # | Decision | Reason in |
|---|---|---|
| O1 | The path names the org; the extractor answers 404 alike for unknown and foreign | §4 |
| O2 | `Visitor` gains `account` and `org` | §5 |
| O3 | An org-owned row checks the org and the membership (`exists`) | §5 |
| O4 | Lists scope by `condition()`, writes spend `Verified` | §5 |
| O5 | The orgs tables have `#[db]` policies; only the `orgs` role writes them | §6 |
| O6 | The members policy does not query its own table | §6 |
| O7 | Without `rls`, the store runs as the login role | §6 |
| O8 | An application's org-owned table uses O3 in `#[db]` | §6 |
| O9 | A role is a name with a level; a project adds names | §7 |
| O10 | An org keeps an owner, checked under a lock on the org row | §8 |
| O11 | Deleting an org is phase 2 | §8 |
| O12 | The invitation flow, with the mail layout and a preview sample | §9 |
| O13 | Accepting needs the token and the invited address | §9 |
| O14 | One answer for a bad invitation link | §9 |
| O15 | An invitation lives `invitation_days`; one pending per address | §9 |
| O16 | An impersonated session reads and does not write | §10 |
| O17 | An API token acts as its account in the org of the path | §10 |
| O18 | The org screens keep one URL with `i18n-routing` | §10 |
