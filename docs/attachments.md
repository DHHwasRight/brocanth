# Attachments: a file column on a model

Status: accepted (2026-12-27), built in phases 1 to 3 (§6). Row-level
security (A16 to A20) accepted and built 2026-12-28, phase 4. The
decisions number A1 on. It builds on `docs/object-storage.md` (D38 the index never
serves, D66 to D69 claims and the sweep) and `docs/image-variants.md`
(D109 presets, D123 windowed tokens).

Read first: `crates/brocanth-storage/src/index.rs` (`claim`, `sweep`,
`UNCLAIMED`), `crates/brocanth-policy/src/verified.rs`,
`crates/brocanth-admin/src/panel.rs` (`PageCx`),
`docs/modules/storage-index.md`.

## 1. What exists

- A store puts bytes at an address. The files index (`storage-index`)
  writes a row in `brocanth_files` for each put, with its owner.
- `FileIndex::claim` marks a row as taken by a record. With `[storage_index]
  sweep_after`, `storage-sweep --apply` deletes the objects that no record
  claimed within that time of their last put. It locks each row and checks
  it again before it deletes.
- The download route serves a file to a request with a token. The image
  presets give `<picture>` links for a stored image.
- Nothing ties a stored file to a record. A project that keeps an address
  in a column of its own does the claim, the release and the policy check
  by hand, and nothing purges a file that a record dropped.

## 2. Goals and non-goals

Goals: one file or an ordered list of files per field of a record; attach
from an upload or from a stored object; replace; detach; purge the object
when no record holds it, outside the request; variants by preset name;
the owning record's policy for every read and write; a file widget in the
admin.

Non-goals: a direct upload from the browser to the bucket; a rich text
editor; a policy on the attachments table that a request reads through
(A17).

## 3. Decisions, one line each

| # | Decision | Reason |
|---|---|---|
| A1 | One table, `brocanth_attachments`: one row per attached file, keyed by `(record_type, record_id, name, position)`. No column on the model's own table. | One table serves every model, and a new field needs no migration. A list of files needs rows anyway. |
| A2 | A row references `brocanth_files (store, address)` with a foreign key, `ON DELETE CASCADE`. The module needs `storage-index`. | An attachment never names a file the index does not know. A delete in the Files tab (moderation) removes the file from every record that holds it, and leaves no dangling row. |
| A3 | A field is a typed constant beside the model: `One<E>` or `Many<E>`, where `E` is the owning record's `brocanth_policy::Entity`, with the field name, the store and the preset names. | SeaORM has no field-type extension point. A constant reads like `has_one_attached`, and the compiler ties the field to its entity, so a write for one entity cannot take another's witness. |
| A4 | A write takes the owning record's `Verified<E>` and re-applies its condition inside the attachment's transaction: `SELECT 1 FROM <table> WHERE <key> = $1 AND (<condition>) FOR SHARE`. No row is `Denied::RaceLost`. A read takes the read rule's `Condition` and checks the record under it in the same transaction. | PLAN.md §9 obligation 2: the witness carries its condition into the write. `FOR SHARE` holds the record while the file is linked, so a concurrent change of owner cannot slip between the check and the insert. |
| A5 | The claim is in the attachment's transaction: lock the file's row `FOR UPDATE`, insert the attachment, set `claimed_at`. A detach locks the file's row first, deletes its attachment, then counts the other holders. With none, it releases the file: `claimed_at = NULL, put_at = now()`. | The sweep locks the same row (`FOR UPDATE SKIP LOCKED`) and checks `claimed_at IS NULL` again, so one lock orders attach, detach and sweep. The count runs after the lock, in a new snapshot, so it sees an attach that committed while the detach waited. |
| A6 | The request never deletes bytes. A released file is deleted by `storage-sweep --apply` after `sweep_after`. | A rollback after a delete would lose a file a record still holds. A file stored once and attached twice (with `dedupe`) stays while one holder is left. `sweep_after` is the undo window. |
| A7 | `One` attaches at position 0 and releases the file it replaces in the same transaction. `Many` appends at the next position and refuses past its `max` (default 20). `Many::replace` keeps the position. A list reads by position. | A replace is one statement for the reader: no moment with two avatars or none. |
| A8 | Two sources: `Source::upload(bytes, filename, declared type)`, put through the indexed store with the account as owner; `Source::stored(key)`, a file the index knows already (an upload of `POST /files`). An upload that the attach then refuses stays unclaimed, and the sweep takes it. | The upload route streams large files and the page handler takes small ones. Both end as a row of the index, so one attach path serves both. |
| A9 | Variants by name are image presets. A field lists the preset names it uses; `picture` refuses a name the field does not list, and answers `None` for a file that is not an image. | The presets are the allowed set of the file routes (D109). A field that names its presets documents what the routes render for it, and a typo fails in a test, not as a broken image. |
| A10 | A link is the existing download route with a token minted after the read check (A4). A store with `downloads = "redirect"` redirects. No new route. | The token is the read grant (D38). A second route would be a second place to get it wrong. |
| A11 | The admin widget is a page under the record (`record_page_async`), not fields in the edit form. Its rows post the inline names (`{field}-{n}-pk`, `{field}-{n}-delete`), and a new file posts as `{field}-new`. Every row is checked before the first write. | A browser cannot refill a file input. On the edit form, a 422 for another field would lose the upload, which breaks the admin's first rule (a rejected form keeps what was typed). A page of its own has nothing else to reject. |
| A12 | A `lift` hook of the attachments plugin (`Phase::Guard`, before the check) copies the CSRF field of a multipart body into the CSRF header, on the paths it is given only (the avatar page, the admin), when the field comes before the first file part, in the first 64 KiB. The CSRF check itself does not change. | A plain upload form to a page has no script to set the header. The check refuses to parse a multipart body on every request, and keeps that rule; the lift scans a body the server collected already, on a few named paths, and stops at the first file part, as the upload route's lift does (D83). |
| A13 | Superseded by A16 to A20 (2026-12-28). It was: no row-level security on `brocanth_attachments`, and the module conflicts with `rls`. | Under `rls`, only the `storage_index` role writes `brocanth_files`, and the record's check must run as the request's role: two roles in one transaction. |
| A14 | `record_id` is text: the key's text form (`42`, a UUID, an account id). | One table holds records of every key type, as `brocanth_files.owner` does (D40). |
| A15 | A record's delete calls `detach_all`. No trigger. | The table has no foreign key to the record's table (A1), and a trigger per model table is a migration per model. A missed call keeps the files claimed; it loses nothing. |
| A16 | Under `rls`, a call is one transaction with two roles, switched with `SET LOCAL ROLE` (`Tx::assume`). First the record check of A4, as the request: `Attachments::as_request(identity)`, or the login role without one. Then every statement on `brocanth_attachments` and `brocanth_files`, as the files index's writer (`FileIndex::writer`). | The record's rule must run as the request, so the record's own database policy filters it too. The file rows are the writer's alone (D45). The login is a member of both roles already: `transact_as` and the index's `as_writer` need it. So the switch grants nothing new. The `FOR SHARE` lock of the check stays to the commit, through the switch. |
| A17 | The attachments share the files index's writer role, `storage_index`. Under `rls` with `policy`, `brocanth_attachments` is forced: `storage_index` gets `SELECT`, `INSERT`, `UPDATE`, `DELETE` and the sequence, and the request role gets no grant and no policy (`Policy::writers_only`). | An attach claims a file, and the role that claims a file is the one role that writes `brocanth_files`. One role then writes both rows of one file's life, and the sweep, which locks the same rows, runs as it too. `e71961a9` adds a role that two tables share once. A request reads attachments only through the store, which checks the record's rule. |
| A18 | Without a writer and without a request identity, a call runs as the login role, as before. Without `rls`, nothing changes. | The store reads its roles from what it is given: the index's writer and the caller's identity. No setting of its own can drift from them. |
| A19 | Under `rls`, the write check (`FOR SHARE`) needs `UPDATE` on the record's table for the request role, and the record's update policy must admit the row. A read check needs its `SELECT` policy. Without them, the call fails closed. | `FOR SHARE` takes a row lock, and Postgres asks for `UPDATE` and the update policy for a row lock. The witness is the update rule (A4), so the database checks the same rule as its floor. |
| A20 | The generated avatar page checks the account as the login role: `brocanth_auth_accounts` has no row-level security in a generated project. A record whose table is in `schema()` calls `store(ctx)?.as_request(identity)` with the request's identity. | The request role has no grant on the accounts table, so a check as the request would always fail there. The identity goes where the record's table has policies. |

## 4. Options rejected

- **An address column on the model's table.** One file only, a migration
  per field, and a purge must scan every table that holds an address.
- **A JSON array of addresses.** No foreign key, no order without a
  rewrite of the whole value, and no index for "who holds this file".
- **Delete the object in the request.** See A6.
- **A purge job of its own.** The sweep already locks, checks again and
  deletes the object, its variants and the row. A second deleter is a
  second lock order.
- **The file input on the admin's edit form.** See A11.
- **A policy on `brocanth_attachments`.** A rule over the attachments
  would be a copy of the record's rule, and it drifts. The record's own
  rule is the one checked (A4).

Under `rls` (A16, A17):

- **A `SECURITY DEFINER` function for the claim and the release, owned
  by `storage_index`.** `brocanth-rls` creates a function as the
  migration role; a function owned by a `NOLOGIN` role needs `ALTER
  FUNCTION … OWNER`, which it does not write. The function covers
  `brocanth_files` only: `brocanth_attachments` still needs a writer. And
  the lock order of A5 then spreads over SQL in the database and Rust in
  the store.
- **A role of its own for the attachments.** The claim and the release
  lock and update any row of `brocanth_files`. A writer policy admits
  every row, with no column mask, so the role would hold almost what
  `storage_index` holds. It is a second role for the login to join, and
  the attachments module would change the files index's policies.
- **The record check as the writer.** `storage_index` would need
  `SELECT` and `UPDATE` on every record table, and the record's database
  policy would not filter the check.
- **Two transactions: the check as the request, the write as the
  writer.** The record is not held between the check and the link, so a
  change of owner slips in between (A4).
- **A policy on `brocanth_attachments` for the request role.** See
  above: a copy of the record's rule.

## 5. API

```rust
use brocanth_attachments::{Many, One, Source};

pub const AVATAR: One<Account> = One::new("avatar").variants(&["thumb"]);
pub const PHOTOS: Many<Post> = Many::new("photos").max(10);

// write: the record's update witness, consumed
let attached = attachments.attach(&AVATAR, verified, Source::upload(bytes, "me.png", "image/png")).await?;
attachments.detach(&PHOTOS, verified, attachment_id).await?;

// read: the record's read rule
let files = attachments.list(&PHOTOS, &post_id, &read_rule).await?;
```

## 6. Phases

1. `brocanth-attachments`: the table, `One`, `Many`, attach, replace,
   detach, release, list, and the Postgres tests.
2. The CSRF lift on named paths (A12); files on the admin's
   `Submission`; the admin widget page; with `attachments`, the generated
   admin reads a multipart form (admin revision 2).
3. The `attachments` module: the plugin, `url` and `picture` helpers, the
   avatar page at `/account/avatar`, its test through the page's form.
4. Row-level security (A16 to A20): the two roles in one transaction,
   `Attachments::as_request`, `FileIndex::writer`, `Policy::writers_only`;
   with `rls` and `policy`, the module's `db_policies`, and `everything`
   holds `storage-index` and `attachments`. With `i18n-routing`, the
   avatar page is an account screen with one URL
   (`pub const LOCALIZED: bool = false;`, `docs/i18n-urls.md` U25).

## 7. Tests

- Postgres, own schema: attach, replace, detach, order of many, the cap,
  a refused witness, a lost race, release then sweep deletes the object,
  a file held twice stays after one detach, variants by name.
- The admin page: upload, preview, remove, refused without update.
- Postgres, under `rls` (`tests/rls.rs`): forced tables, a login role
  that is neither owner nor superuser. Attach, replace, detach and the
  sweep work; a request the record's rule refuses cannot attach, read or
  detach, and the database refuses it too; the request role cannot write
  `brocanth_files` or `brocanth_attachments`, and reads neither.
- The generated shape: the avatar page's form uploads a file, the page
  links it, and the link downloads the same bytes. With `rls`, the test
  skips until the `storage_index` role exists (`rls make`, then `migrate
  up`).
