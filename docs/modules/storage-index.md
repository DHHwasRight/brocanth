# `storage-index`

a row per stored file in Postgres: a Files tab per store, and a reconcile command.

The wizard shows it under `storage`, in the Data question.

| | |
|---|---|
| Categories | **Enhancer** |
| Wizard question | Data |
| Default | off |
| Presets | none |
| Part of | [`storage`](storage.md), off until you tick it |
| Conflicts | [`static`](static.md): this module needs a running server |
| Outside the runtime | no |
| Crates | `brocanth-storage` (feature `index`, `admin` with [`admin`](admin.md)) |

<!-- generated: capabilities -->
## Capabilities

Generated from the manifest; do not edit. `docs_check` compares it. After a manifest change, run `BROCANTH_BLESS=1 cargo test -p brocanth-cli --bin brocanth -- docs_check`.
An option is set at build time in `src/modules/storage_index.rs`. A setting is read at run time from these layers, lowest first: the default, the module file, the config file (with a `ConfigSource`), the environment, the flags.

| | |
|---|---|
| Needs | none |
| After | [`storage`](storage.md), [`storage-routes`](storage-routes.md) |
| Provides | none |
| Requires | `PgPool` (a Postgres pool): the rows live in the `db` database, on its pool; providers: [`db`](db.md) |
| Uses | none |
| Adapts to | [`policy`](policy.md): a `FilePolicy` over `brocanth_files`: an account sees its own files, staff every file; the tab ANDs it into each page; [`rls`](rls.md): with `policy`, the policy is `#[db]`: the database checks it too, and only the `storage_index` role writes a row; [`commands`](commands.md): `cargo run -- storage-reconcile`: report, `--apply`, `--prune`; [`storage-routes`](storage-routes.md): a file's detail previews it through the download route; [`storage-thumbnails`](storage-thumbnails.md): an image previews as a thumbnail; [`auth`](auth.md): with `storage-routes`, the upload guards name the signed-in account as the uploader the index records |
| Contributes | `AdminPanel` `files`, on: a Files tab per store: list, filter, preview and delete one file; `ConfigCheck` `storage-index`: `deploy/migrate` for `[storage_index]`; `AgentsSection` `storage-index`: what the files index records, and who reads it |
| Collects | none |
| Exports | `db_policies` (`crate::plugins::storage_index::db_policies`): with `policy` and `rls`, the path of a `fn(&Role) -> RulePolicies`: the database policies of `brocanth_files` and its writer role, for `schema()` |
| Hooks | none |
| Options (build time) | none |
| Settings (run time) | `[storage_index]`: `migrate`, `sweep_after` |
<!-- end generated: capabilities -->

## What it does

- **A table.** `brocanth_files` in the `[db]` database: one row per stored
  object, with its store, address, size, sniffed media type, filename,
  owner, time, and whether the reconcile wrote it. The plugin creates it at
  the first readiness check (`migrate`), or you run
  `brocanth_storage::index::SCHEMA` in a migration.
- **The wrap.** `src/plugins/storage/mod.rs` (and `stores.rs` with named
  stores) wraps each store with `FileIndex::wrap`: a put records a row, a
  delete removes the object, its variants and the row. The routes, the
  tokens and your handlers keep `Arc<dyn Storage>`.
- **The owner.** A write that carries `ObjectInfo::with_owner(account)`
  records it. With [`storage-routes`](storage-routes.md) and
  [`auth`](auth.md), each upload guard names the signed-in account
  (`storage_index::Uploader`).
- **A Files tab per store**, with the admin: `files` for the default store,
  `files_<name>` for a named one. A page of the store's files, newest
  first, with filters (owner, type, filename prefix, dates, backfilled)
  and the number of files that match, counted up to 10,000; the detail
  with a preview through the download route; a delete with a
  confirmation; a change of owner. The tab crosses the backoffice wire
  (`brocanth_storage::admin::FilesData`).
- **`storage-reconcile`**, with [`commands`](commands.md): reports the
  objects with no row and the rows with no object; `--apply` adds the
  missing rows (owner unknown), `--prune` deletes the dangling ones,
  `--store NAME` picks one store. For a bucket it also reports the staging
  uploads under `incoming/` older than a day, which a process that stopped
  mid-upload left, and `--apply` deletes them.
- **Claims and `storage-sweep`.** When a record takes a file, call
  `index.claim(store, &key)` in the same request; `false` means the file
  is gone, and the user uploads again. With `[storage_index] sweep_after`
  set (3600 seconds or more; 0, the default, is off), `cargo run --
  storage-sweep` reports the uploads no record claimed within that time of
  their last put, and `--apply` deletes them with their thumbnails and
  rows. A backfilled row and a row from before the sweep are never swept.
  Turn it on only once every record that takes a file claims it.

<!-- generated: upgrading -->
## Upgrading

Generated from the manifest's `Upgrade` declarations; do not edit. `brocanth upgrade` prints these steps for a project at an older revision, and records them in `brocanth.lock` until `brocanth upgrade --done storage-index@<revision>`. This module writes revision 1; revision 1 covers a project from before revisions.

- **Revision 1**: claims, the change of owner and the unclaimed-upload sweep.
  - **Run** `brocanth rls make <name>` (only with [`rls`](rls.md)). Why: the claim, the change of owner and the sweep write as the `storage_index` role, which now needs UPDATE on brocanth_files (D68, D69): run it before you set `[storage_index] sweep_after`; until then they fail with the database's permission error, and so does a second put of the same bytes once `sweep_after` is set.
  - **Run** `migrate up` (only with [`rls`](rls.md)). Why: `rls make` writes the new policies and applies nothing.
<!-- end generated: upgrading -->

## Decisions

The design is `docs/object-storage.md` §10 (D36 to D53).

- **Opt-in, not always on with `db`.** A project with a database for other
  reasons does not get a write per upload it did not ask for.
- **A failed row write fails the upload.** The object stays; the
  reconcile adds its row. An upload the tab cannot see is a gap for
  moderation.
- **The index never serves.** The download route and `meta` do not read
  it: a stale row never breaks a download, and a download costs no query.
- **With [`policy`](policy.md), a `FilePolicy` over `brocanth_files`.**
  Staff see and delete every file, an account its own; a NULL owner is
  staff only. The tab ANDs the rule into each page before `LIMIT`. Staff
  are the policy's `admin`, as in `rls::staff`.
- **With [`rls`](rls.md) too, the database checks it.** The policy is
  `#[db]`, and `db_policies` (exported to `schema()`) gives the request
  role `SELECT` through the rule and no row to change or delete, and the
  `storage_index` role `SELECT`, `INSERT`, `UPDATE` and `DELETE` on any row
  (`RulePolicies::writer`). The index writes as that role; the tab reads as
  the member of staff. Add the login role as a member of
  `storage_index`, as for `app_user`.
- **The delete rule is the application's under `rls`.** It is
  `#[app_only]`: the tab checks it before it deletes, and the database
  gives the request role no row to delete (`.manual(Command::Delete,
  SqlExpr::never())`), so only the index's own role deletes.
- **The sweep is opt-in and needs claims** (D66 to D68). Without
  `sweep_after`, a put writes as before and nothing is swept. With it, a
  second put of the same bytes moves the row's last put to now, so an
  upload in flight keeps its file. The sweep locks each row and checks it
  again before it deletes, so a claim or a put that comes first wins.
- **A change of owner is staff only** (D69): the policy's `update` rule,
  `#[app_only]` under `rls`, and the `storage_index` role writes it. With
  `rls`, the role gains `UPDATE`: run `brocanth rls make <name>` after you
  upgrade, before you set `sweep_after`.
- **`remove` drops no data.** `brocanth remove storage-index` takes the
  wrap, the command and the tabs out and prints `DROP TABLE
  brocanth_files`. A later `add` prints the reconcile line, because the
  rows went stale while the module was out.
- **A preview uses the first default thumbnail size** (`150x150t`). Keep
  it in `[storage_routes] thumb_sizes`, or an image previews as a broken
  thumbnail.
