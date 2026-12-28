# `attachments`

a file column on a model: attach, replace, detach, purge by the sweep, variants by name.

The wizard calls it: *Files on records: attach, replace, detach, purge*.

| | |
|---|---|
| Categories | **Enhancer**, Routes, Middleware |
| Wizard question | Data |
| Default | off |
| Presets | none |
| Part of | nothing |
| Conflicts | [`static`](static.md): this module needs a running server |
| Outside the runtime | no |
| Crates | `brocanth-attachments` (feature `config` with [`config`](config.md)), `brocanth-input`; `brocanth-admin-model` feature `attachments` for the admin widget |

<!-- generated: capabilities -->
## Capabilities

Generated from the manifest; do not edit. `docs_check` compares it. After a manifest change, run `BROCANTH_BLESS=1 cargo test -p brocanth-cli --bin brocanth -- docs_check`.
An option is set at build time in `src/modules/attachments.rs`. A setting is read at run time from these layers, lowest first: the default, the module file, the config file (with a `ConfigSource`), the environment, the flags.

| | |
|---|---|
| Needs | [`storage-index`](storage-index.md): an attachment references the file's row in the files index, claims it, and releases it for the sweep; [`storage-routes`](storage-routes.md): a file is linked and downloaded through the file routes, with a token; [`auth`](auth.md): the avatar page attaches a file to the signed-in account; [`middleware-csrf`](middleware-csrf.md): the avatar page takes a file with a form post: without the CSRF check any site posts files for a visitor |
| After | [`storage-index`](storage-index.md), [`storage-routes`](storage-routes.md), [`auth`](auth.md), [`middleware-csrf`](middleware-csrf.md), [`storage-index`](storage-index.md), [`storage-routes`](storage-routes.md), [`auth`](auth.md), [`image`](image.md) |
| Provides | none |
| Requires | `PgPool` (a Postgres pool): the attachments are rows in the database the `db` module opens; providers: [`db`](db.md) |
| Uses | none |
| Adapts to | [`rls`](rls.md): with `policy`, brocanth_attachments is forced and only the `storage_index` role reads or writes it; the store checks the record as the request, then writes as that role (docs/attachments.md A16, A17); [`policy`](policy.md): with `rls`, `db_policies` gives brocanth_attachments to the files index's writer alone; [`i18n-routing`](i18n-routing.md): the avatar page says `pub const LOCALIZED: bool = false;`: one URL for every locale, as the account screens; [`image`](image.md): the avatar field shows its file in the `avatar` preset, and `picture` writes its <picture>; [`admin`](admin.md): the CSRF lift covers the admin's pages too, so a file widget (`brocanth_admin_model::attachments::file_page`) takes a plain upload form |
| Contributes | `ConfigCheck` `attachments`: `deploy/migrate` for `[attachments]`; `AgentsSection` `attachments`: how a record takes a file, and who may read it |
| Collects | none |
| Exports | `db_policies` (`crate::plugins::attachments::db_policies`): with `policy` and `rls`, the path of a `fn(&Role) -> RulePolicies`: brocanth_attachments for the files index's writer alone, for `schema()` |
| Hooks | `lift` (Guard, on by default): copy a plain upload form's CSRF field into the header the CSRF check reads, on the avatar page and the admin |
| Options (build time) | none |
| Settings (run time) | `[attachments]`: `migrate` |
<!-- end generated: capabilities -->

## What it does

The design is [`docs/attachments.md`](../attachments.md) (A1 to A20).

- **A table.** `brocanth_attachments` in the `[db]` database: one row per
  attached file, keyed by the record's table, its key (as text), the field
  name and a position, with a foreign key to the file's row in
  `brocanth_files`. The model's own table does not change. The plugin
  creates it at the first readiness check (`migrate`), or you run
  `brocanth_attachments::SCHEMA` in a migration, after the files index's.
- **A field is a constant.** `One::new("avatar")` holds one file per
  record; an attach replaces it. `Many::new("photos").max(10)` holds an
  ordered list. Each names its record's policy entity, its store and the
  image presets it shows its files in.
- **The record's policy.** A write (`attach`, `replace`, `detach`,
  `detach_all`) takes the record's `Verified` and checks its condition
  again inside the write, `FOR SHARE`. A read (`list`, `one`) takes the
  record's read rule. A refusal is one answer, whether the record is gone
  or refused.
- **Purge by the sweep.** A detach releases the file when no other row
  holds it (`claimed_at = NULL`, `put_at = now()`), in the same
  transaction. `storage-sweep --apply` deletes it once `[storage_index]
  sweep_after` has passed. The request never deletes bytes.
- **Links.** `link(ctx, &file)` is the download route with a token
  minted after the read check. With [`image`](image.md), `picture(ctx,
  &file, "avatar")` writes a `<picture>` of a preset the field lists, and
  `None` for a file that is not an image.
- **An example page.** `GET /account/avatar` shows the signed-in
  account's picture and an upload form; `POST` attaches the file, or
  detaches the picture with `remove=<id>`. A visitor with no session gets
  `401`.
- **The `lift` hook.** A plain upload form has no script to set the CSRF
  header. The hook copies the form's CSRF field, before the first file
  part, into the header, on `/account/avatar` and, with
  [`admin`](admin.md), the admin's pages. The CSRF check does not change.
- **A file widget in the admin.** With [`admin`](admin.md),
  `brocanth_admin_model::attachments::file_page(FIELD, cell, links)` is a
  page under each record (`record_page_async`): a preview per file, a
  remove box, an upload. The generated admin reads a multipart form with
  its files.

<!-- generated: upgrading -->
## Upgrading

Generated from the manifest's `Upgrade` declarations; do not edit. `brocanth upgrade` prints these steps for a project at an older revision, and records them in `brocanth.lock` until `brocanth upgrade --done attachments@<revision>`. This module writes revision 2; revision 1 covers a project from before revisions.

- **Revision 2**: with `policy` and `rls`: brocanth_attachments is forced, and only the `storage_index` role reads or writes it; with `i18n-routing`: the avatar page keeps one URL.
  - **Run** `brocanth rls make <name>` (only with [`rls`](rls.md)). Why: the policies of brocanth_attachments are in no migration yet; until they are, an attach fails with the database's permission error.
  - **Run** `migrate up` (only with [`rls`](rls.md)). Why: `rls make` writes the new policies and applies nothing.
<!-- end generated: upgrading -->

## Decisions

- **A page under the record, not a field of the admin's edit form.** A
  browser cannot fill a file input again, so a 422 for another field
  would drop the upload (A11).
- **No new `check --deploy` rule.** A disk store in production already
  warns with `deploy/storage-local`, per store. `sweep_after = 0` only
  keeps detached files; it loses nothing.
- **Two roles in one transaction under `rls`** (A16, A17). The record
  is checked as the request, or as the login role for a table with no
  row-level security, such as the accounts. Then a `SET LOCAL ROLE`
  switch, and every statement on `brocanth_attachments` and
  `brocanth_files` runs as the files index's `storage_index` role. That
  role writes both tables; a request reads and writes neither in SQL of
  its own. Rejected: a `SECURITY DEFINER` claim, a role of its own, the
  check as the writer, and two transactions.
- **The whole body is read on the avatar page**, under `[server]
  max_body_bytes`. A large file goes through `POST /files`
  ([`storage-routes`](storage-routes.md)), and the record attaches it by
  its address with `Source::stored`.

## What it writes

Files:

- `src/plugins/attachments/mod.rs`: the plugin, `Account` (the auth
  accounts table as a policy entity), `AVATAR`, `account(ctx)`,
  `store(ctx)`, `may_change`, `may_read`, `link` and, with `image`,
  `picture`. Its tests: a visitor with no session gets 401; a picture
  uploaded through the page's own form (`brocanth_test::Form`) downloads
  as sent, against `[db] url` (`!! SKIPPED` without a database). With
  `policy` and `rls`: `db_policies`, which `schema()` takes
  (`Policy::writers_only`, the `storage_index` writer), and the avatar
  test also skips until that role exists (`brocanth rls make <name>`,
  then `migrate up`).
- `src/pages/account/avatar.rs`: the page and its post.

Slots:

- src/plugins/mod.rs: `pub mod attachments;`
- src/plugins/mod.rs (the builder chain, the provider list, the hook record): `.lift_on([...])`
- src/pages/mod.rs (the route table test): `/account/avatar`
- config/<env>.toml: `[attachments]`
- `check --deploy`: `deploy/migrate` for `[attachments]`
- AGENTS.md: `## Attachments`

With `admin`, the admin's `src/plugins/admin/mod.rs` reads a multipart
form with its files (`Submission::with_file`).

## Settings

| Setting | Default | Meaning |
|---|---|---|
| `migrate` | `true` | Create the table on the first readiness check. |

## Read more

- [`storage-index`](storage-index.md), [`storage-routes`](storage-routes.md), [`image`](image.md), [`admin`](admin.md)
- Source: [`crates/brocanth-attachments/src/store.rs`](../../crates/brocanth-attachments/src/store.rs), [`crates/brocanth-attachments/src/scaffold.rs`](../../crates/brocanth-attachments/src/scaffold.rs)
