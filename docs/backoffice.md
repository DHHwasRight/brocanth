# The backoffice

What Django's admin and PocketBase's dashboard contain in a default
install, which module here owns each part, and what is missing.

The seam is `brocanth_admin::panel::Panel`: a tab that renders its own body
and is handed the admin's chrome. It lives in the crate that owns the data,
behind an `admin` feature that is off, because `brocanth-admin` keeps its
dependencies few and intends to keep them so. `brocanth-jobs` is the worked
example.

An application adds a page of its own the same way, without a crate:
`AdminConfig::page(key, label, closure)` is a `Panel` from a closure.
That is Django's `AdminSite.get_urls()`: the page gets the layout, a tab
(or none, with `Page::hidden`), the policy as `ViewPanel` and
`ActOnPanel`, and every path under its key. See "Extra pages" in
`docs/admin-customization.md`.

The four model screens go through the entity's row policy. §2a says how.

To change how the admin looks — titles, a theme, one screen for one
model, the whole layout — see `docs/admin-customization.md`. To start
from the shipped screen instead of an empty file,
`brocanth admin eject <screen> [--model <key>]` copies it into the
project and installs it (level 8 there). After an upgrade,
`brocanth admin diff` compares each copy with the shipped screen of the
installed version. The brand and the user links are blocks of their own
(`Views::with_brand`, `Views::with_userlinks`), so a logo or a "Log out"
link needs no copy of the layout.

The backoffice as a service of its own, with the tab data contract and
the second binary, is §7.

Measured by reading each crate's public surface at `54ff827`. Where this
says a tab cannot be built, somebody read the trait.

---

## 1. What a default Django install gives you

`django-admin startproject` plus `django.contrib.admin`, `.auth` and
`.sessions` in `INSTALLED_APPS` — which is what `startproject` writes.

| | Screen |
|---|---|
| J1 | The index: apps grouped, models under them, Add and Change beside each |
| J2 | A model's list: `list_display` columns, `list_filter` sidebar, a search box, sortable headers, pagination |
| J3 | The actions dropdown over selected rows; "delete selected" ships |
| J4 | A change form from the model: a widget per field type, `fieldsets`, `readonly_fields` |
| J5 | Inlines — a related model edited inside its parent's form |
| J6 | Delete, behind a confirmation that lists what cascades |
| J7 | **History**: every change the admin made to an object — who, when, which fields. A `LogEntry` row per save, and a History button on every object |
| J8 | Users: list, add, change, with a password field that is a hash and a separate change-password form |
| J9 | Groups, and a permissions picker |
| J10 | Per-model `add` / `change` / `delete` / `view` permissions, enforced by the admin itself |
| J11 | Login, logout, and "change my password" |
| J12 | `date_hierarchy`: a date drill-down above a list |

## 2. What a default PocketBase install gives you

One binary, `./pocketbase serve`, superuser dashboard at `/_/`.

| | Screen |
|---|---|
| P1 | Collections: create and edit a collection, which is a schema editor — field name, type, required, unique |
| P2 | Records: browse, filter, sort, create, edit, delete, per collection |
| P3 | A filter expression box over the record list |
| P4 | API rules per collection: five expressions, one per operation, saved with the collection |
| P5 | Users and superusers, as collections with auth turned on |
| P6 | Logs: requests, with method, status, duration, and a filter |
| P7 | Settings: application name and URL, SMTP, S3, token durations |
| P8 | Backups: make one, download it, restore it |
| P9 | Files, served from storage, with thumbnails |
| P10 | Realtime: how many clients are connected |
| P11 | Import and export collections as JSON |
| P12 | An API preview generated from the collections |

---

## 2a. Row-level rules on the model screens

PLAN.md §12 item 9. Two policies answer two questions, and both must say
yes:

* `brocanth_admin::Policy` (`with_policy`) answers *may this person open
  this screen*. It is `DenyAll` until the application installs one.
* `brocanth_policy::Policy`, registered per model with
  `AdminConfig::resource(..)`, answers *which rows*. A model with no resource
  is `403` on every screen and is not in the navigation.

```rust
struct Posts;

impl AdminResource for Posts {
    type Entity = Post;            // a brocanth_policy::Entity
    type Subject = Staff;          // what the principal hook attached
    type Policy = PostRules;       // no default: omit it and this does not compile
    const MODEL: &'static str = "post";
    const DIALECT: Dialect = Dialect::Postgres;
    fn policy(&self) -> &PostRules { &PostRules }
}

AdminConfig::new().with_policy(staff_only).resource(Posts)
```

| Screen | Rule | Where it is applied | Refused |
|---|---|---|---|
| list, and its total | `list` | `AND <condition>` in the page query **and** the count query | `403` when the rule is `Never`; otherwise the rows simply are not there |
| detail | `view` | `WHERE pk = ? AND <condition>` | `404`, the same answer as a missing row |
| edit form, delete confirmation | `update`, `delete` | the same guarded select | `404` |
| update, delete | `update`, `delete` | an admission, then a `Verified` whose condition guards the write | `404` before the write; `409` when the write changes zero rows |
| form fields | `writable_on_create` on a create, `writable` on an update | a field the mask refuses is drawn read-only; a POST that sends one is refused before any row is read | `403` |
| foreign-key labels and pickers | the target model's `view` and `list` | the same scopes | the stored value is shown; the picker leaves the record out |
| create | `create` | only `Always` and `Never` are decided | `403` for anything else |

The data source receives a `Scope` on `count`, `list`, `fetch`, `update` and
`delete`, and must `AND` its condition into the statement. `update` and
`delete` report rows changed, and zero is a failure, never success.
`brocanth-admin-model` does this over SeaORM: reads splice the condition
with `Expr::cust_with_values`, and writes read the row with the condition
and `FOR UPDATE` in a transaction, then write it through the `ActiveModel`
so the hooks still run.

The in-memory `Fixture` cannot run SQL, so it refuses a condition rather
than ignore it. A test or a development build over it calls
`AdminConfig::unscoped_rows_unsafe_for_development()`, which lets a model
with no resource show every row.

### Under Postgres row-level security

On a table under forced row-level security (`brocanth-rls`), a statement
that does not run as a database identity sees no row. So the data source
runs each request as the staff member's identity
(docs/policy-rls-bridge.md, decision 13):

```rust
let data = Models::new(orm.connection().clone()).as_identity(crate::plugins::rls::staff);
```

- `as_identity(who)` takes a function from the request's `Principal` to a
  `DbIdentity`. `AdminData::for_request` then gives each request a copy of
  the source bound to `who(principal)`.
- Each read and each write runs in a transaction that assumed the
  identity first (`SET LOCAL ROLE`, `set_config`). A save with inline rows
  runs in one such transaction.
- The per-tab RBAC and the row policy do not change. The admin still
  `AND`s the `Scope` into every statement. The database adds its own
  policy to the same statement: two checks, one statement.
- `AdminData::check` runs in `Admin::try_new`. It builds the identity of
  an anonymous principal and checks it as `Tx::assume` would: a bad role
  name or key fails when the admin is built. A generated project builds
  the admin over the same source in `AdminSettings::configure`, so it fails
  at start, not on the first request.

A generated project with `admin-model`, `rls` and `policy` writes this
line. `crate::plugins::rls::staff` is the policy's `Visitor` with `admin`
set, as `brocanth_rls::identity(&app_user(), &visitor)`. A table the admin
shows needs a grant to `app_user` and a policy that admits staff, or the
admin sees no row of it. `crates/brocanth-admin-model/tests/rls.rs` tests
it on a forced table, with the identity and without it.

**Open.** A conditional create rule needs the proposed row as a one-row CTE
(`brocanth_resource::sql::create_admission`) and typed values the admin's
string form does not have yet. The edit and delete links on a list row are
decided per subject, not per row, so a row the update rule refuses still
shows the link and its form answers `404`.

## 3. Who owns what here

| Feature | Module | Tab | State |
|---|---|---|---|
| J1, J2, J4, J6 | `admin` + `model` | the four screens | **done** |
| J3 actions over selected rows | `admin` | the list screen | **missing** |
| J5 inlines | `admin` | the form screen | **missing** |
| J7 history / audit | `events` | **Changes** | **blocked** — see below |
| J8 users | `auth` | **Accounts** | **blocked** — see below |
| J9, J10, P4 rules | `policy` | **Rules** | buildable, read-only. The rules already *apply* on every model screen: §2a |
| J11 login | `auth` | not a tab; a route | **missing** |
| J12 date hierarchy | `admin` | the list screen | missing, small |
| P1 schema editor | — | — | **out of scope.** A collection here is a Rust type checked at compile time. §4.8: if scaffolding produces code you would not write by hand, the framework below it is wrong — and a schema editor writing Rust at run time is that, twice over |
| P2, P3 records and filters | `admin` + `model` | the list screen | **done**, except the filter expression |
| P5 superusers | `auth` + `policy` | **Accounts** | with J8 |
| P6 request logs | `logging` | **Requests** | **blocked** — see below |
| P7 settings | `config` | **Settings** | buildable; it needed redaction, not a merged document |
| P8 backups | — | — | missing, and nothing owns it |
| P9 files | `storage-index` | **Files**, one per store | **done** (2026-11-30): `docs/object-storage.md` §10 |
| P10 realtime clients | `realtime` | **Realtime** | **buildable today** |
| P11 import/export | — | — | out of scope with P1 |
| P12 API preview | `openapi` | **API** | **buildable today** |
| — | `jobs` | **Background jobs** | **done** |
| — | `cache` | **Cache** | partly buildable |

## 4. The tabs that cannot be built, and why

Four, not five: `config` turned out not to be one of them.

Each of these is a missing *read*, not a missing screen. The panel is an
afternoon; the read is the work.

**Accounts (`auth`).** `AuthStore` can fetch an account by id and by email
and cannot list them. There is no `accounts(limit, offset)` and no count.
The single most used screen in Django's admin needs one method this trait
does not have. It also needs a second: `MemoryStore` is the only
implementation in the workspace, so a tab over it shows accounts that
vanish on restart.

**Files (`storage`).** The `Storage` trait has `put`, `get`, `meta`,
`exists`, `delete` and the variant pair. It cannot enumerate. An address is
a content hash, so there is nothing to list *from* — a file browser needs
an index the crate deliberately does not keep. **Built (2026-11-30):** the
opt-in `storage-index` module keeps that index, `brocanth_files`, and the
Files tab reads it (`docs/object-storage.md` §10, §7.6 below).

**Requests (`logging`).** The logger writes a line per request to stderr.
Nothing retains anything, so there is no table to show. PocketBase's logs
tab is backed by a table; this would need one.

**Settings (`config`).** ~~The loader keeps no merged document.~~ Wrong,
and wrong the same way the test counts in `framework-gaps.md` were: I
grepped `lib.rs`, saw no `pub fn`, and called the surface empty. `lib.rs`
re-exports; the API is in `config.rs` and `value.rs`. `Loader::load`
returns a `Config` whose `root: Value` **is** the deep-merged tree, every
node carrying a `Provenance` — file, line and column, or `$VAR`, or a
plugin default — plus `Value::shadowed()`, the chain of layers it beat.
`Dump` already renders it.

What was actually missing is **redaction**, which is a sharper gap than
the one it replaces: without it the tab prints the password out of a
database URL, and so does `Config::dump()` into a terminal, a ticket or a
log.

**Changes (`events`).** `ChangeSink` is implemented by `brocanth-realtime`
and the seam works. But `brocanth-model` holds no sink, so no row written
through the ORM publishes anything, and a history tab would show an empty
table for ever. This is §G4 and it blocks the one Django screen with no
equivalent anywhere else.

## 5. The three that can be built now

**Realtime.** `Broker::stats()` returns clients, subscriptions, topics, and
the indexed/scanned split that says whether the subscription index is
working. That is a dashboard.

**API (`openapi`).** The document is rendered at startup and
`document_of(services)` hands it over. A tab that lists operations, with
each path, verb and summary, needs no new read.

**Cache.** `Cache` has no stats, but it has `clear(namespace)` and
`purge_expired(limit)`. A tab with two buttons and no numbers is honest and
useful; the numbers need a `stats()` the trait does not have.

## 6. Order

1. The three that need nothing: **Realtime**, **API**, **Cache**.
2. The two reads that are one method each: `AuthStore::accounts` and a
   merged document on the config loader. Then **Accounts** and **Settings**.
3. `brocanth-model` holding a sink, which is §G4. Then **Changes**, and
   Django's history screen exists here.
4. `storage` keeping an index, or deciding it should not. Then **Files**,
   or a written reason there is none.
5. `logging` keeping rows, which is a table and a retention policy before
   it is a tab.

Actions over selected rows (J3) and inlines (J5) are `brocanth-admin`'s own
work and belong with the four screens rather than with a panel.

## 7. The backoffice as a service of its own

Designed 2026-11-21. The owner fixed the frame
(`docs/module-capabilities.md` §5): the backoffice is a second service,
embedded first and split later; RBAC per tab (`read`, `edit`, `owner`)
from the start; settings CLI first; Postgres only, with the staff
member's database identity on every read and write
(`docs/policy-rls-bridge.md`, decision 13). This section says how a tab
reaches its data so that it can move, and how a project builds the
second binary. v1 keeps the data in-process: the second binary links the
application's crates.

### 7.1 The tab data contract

Crate `brocanth-backoffice`. The admin's four model screens reach their
rows through it.

**D1. A contract per kind of tab, the model screens first.**
`TabData` has `registry`, `check`, `call` and `begin`. Reason: the model
screens are the only tabs whose data is generic. A panel's data belongs
to its crate (jobs, cache, roles), so each panel gets its own trait in
that crate, later.

**D2. One envelope of owned serde types.** `Call { caller, op }`, where
`op` is a read (`Count`, `List`, `Fetch`, `FetchMany`) or a write
(`Insert`, `Update`, `Delete`). The answer is `Count`, `Rows`, `Row`,
`Key` or `Changed`. Nothing borrows. Reason: a wire adds a transport and
a codec, not a type. A JSON loopback in the crate encodes every call and
every answer, and the screen tests run the admin through it.

**D3. A call names its model by key.** The data side finds the model in
its own registry. Reason: the caller never names a table or a column set
for the data side to run.

**D4. The row scope travels compiled.** `Scope::Where` carries the
`brocanth_policy::Condition`: SQL text, typed binds, dialect. The admin
compiles it from the row policy, as it does today. Reason: the
`AdminResource` is part of the admin's configuration, and a copy on the
data side would drift. Consequence: the data side runs the condition as
its own code. The binds are parameters, never text, but a wire server
must accept a call only from an authenticated backoffice service.

**D5. The identity travels as a `Claim`, on each call.** `Caller` holds
the tab (the RBAC resource), the level the call needs (`read` for a
read, `edit` for a write) and the `Claim`: subject, superuser, grants.
The admin side builds the claim from the request's `Principal` with a
function. A project with `superuser` reads `brocanth_auth::Staff`. The
data side gives `Principal::new(&claim)` to `AdminData::for_request`, so
a source with `as_identity` runs the call as the staff member's database
identity. Reason: a `Principal` is an opaque `&dyn Any` and cannot cross
a process. The claim is the part that RBAC and RLS read. Consequence: an
identity function on the data side reads `is_anonymous()` or
`downcast::<Claim>()`, not the session type. The generated
`rls::staff` reads `is_anonymous()` only.

**D6. The data side checks the grant when it is told to.**
`InProcess::enforcing_grants()` refuses a call whose claim does not hold
`<tab>.<level>` (a higher level holds the lower ones; a superuser holds
every level). The admin's `Policy` still gates every screen first. In
one process the second check repeats the first, so it is off by
default. A wire server must turn it on. Reason: a server must not trust
the caller's RBAC decision.

**D7. Errors are data, with a `help:` line.** `TabError` has a kind
(`UnknownModel`, `Invalid` with the field errors, `Refused`, `Backend`,
`Protocol`), a message and a help line. It converts to `DataError` and
back, so a form still shows each message beside its field.

**D8. A transaction is owned.** `TabData::begin` returns a
`Box<dyn TabTransaction>` that borrows nothing. The in-process side
keeps the source and the transaction that borrows it inside one pinned
async block. Reason: a wire server keeps a transaction open between two
requests, so it cannot borrow from the stack of one call. The pinned
block gives that to every `AdminData`, with no change to the trait.

**D9. One configuration line puts the admin on the contract.**
`AdminConfig::data_through(f)` maps the data source before
`Admin::try_new` uses it, for the start-time check and for every
request. The `backoffice` module writes the line into
`plugins::admin_panels`, a generated file:
`config.data_through(crate::plugins::backoffice::contract)`. Reason: an
existing admin file needs no edit, and the embedded and the separate
modes serve through the same contract. `brocanth-admin` gains no serde
dependency: an off-by-default `serde` feature derives the types.

### 7.2 The second binary

**B1. `src/bin/backoffice.rs`, written by the `backoffice` module.** It
includes the application's own modules with `#[path]` (`app`, `pages`,
`plugins`, `modules`, and `commands` when there is one) and serves.
Reason: it links the models, the policies and every plugin (the pool,
auth, sessions) with no library split. The cost is a second compile of
the application crate. Not a subcommand: a project without `commands`
has none, and a binary of its own is its own container. Its tests do
not run a second time (`test = false`).

**B2. One code path, two roles.** Both binaries build the application
through `app::build_with` and serve it through `app::serve_with`: one
plugin chain, one route table, one admin. (`app::build` and
`app::serve` are the same calls with nothing given.) A server wrap,
`plugins::backoffice::Door`, asks a `brocanth_backoffice::Gate` and
answers 404 outside `mount_at` when the application serves as the
backoffice, and 404 inside `mount_at` when the application runs with
`embedded = false`. Reason: a second router would drift, and the mount
role `Backoffice` (§5.4) is already the boundary.

The role is a value that flows from `main`, not process-wide state.
`src/bin/backoffice.rs` calls `plugins::backoffice::serve`, which
passes `plugins::backoffice::given()` (services that hold
`Role::Backoffice`) to `app::serve_with`. `app::build_with` starts the
builder with `AppBuilder::with_services`, so the value is in the
services before any plugin registers. The `Backoffice` plugin reads it
in `register` and builds the `Gate`; no value means `Role::App`.
Reason: an earlier version kept the role in a `static OnceLock`, set by
`main`, on the argument that it carried no data. But the first role set
in a process decided for every later application in it, so a test
could not build both binaries' applications side by side, and the rule
that a module keeps no global (`docs/module-capabilities.md` §5.1) had
an exception to remember. The admin and the OAuth plugins lost their
globals for the same reason. A flag was not chosen: the role is what
the binary is, not a setting an operator picks, and the flags are read
from the process's arguments. The seam is generic: any second binary
can give its plugins a value this way. `src/app.rs` belongs to the
project and `brocanth add` does not rewrite it, so a project made
before `build_with` and `serve_with` existed adds them by hand: copy
them from a new project.

**B3. It shares by linking.** Models, policies, the `db` pool, auth and
sessions come from the same `register!` chain. The two processes read
one database, so staff and grants are one set (§5.3, points 3 and 5).
`backoffice` does not require `db`: it adds no database of its own.

**B4. Two run-time settings in `[backoffice]`.** `addr`: where the
second binary listens (`127.0.0.1:3001`). `embedded`: whether the
application binary serves `mount_at` (`true`). Each has a flag
(`--backoffice.addr`, `--backoffice.embedded`), a variable and a file
key. Both binaries take every flag of the project, so one configuration
serves both. `mount_at` stays a build-time choice in
`src/modules/admin.rs`.

**B5. A bad configuration fails at start.** The plugin refuses an
`addr` that is not a socket address in `register`, in both binaries.
The contract's `check` runs in `Admin::try_new`, which
`AdminSettings::configure` calls: it runs the source's own check (the
identity of decision 13) through the contract.

**B6. To split:** run the application with
`--backoffice.embedded=false`, run `backoffice` beside it, and route
`mount_at` to it at the proxy. One host keeps one session cookie for
both.

### 7.3 Built (v1, 2026-11-21)

- `crates/brocanth-backoffice`: `contract` (the types and `TabData`),
  `client` (`Contracted`), `server` (`InProcess`, with the owned
  transaction of D8), `json` (the loopback), `gate` (`Gate`, `Role`,
  `check_addr`), `scaffold` (the `backoffice` module).
- `brocanth-admin` and `brocanth-policy` gained an off-by-default `serde`
  feature, and `AdminConfig::data_through`.
- `brocanth-scaffold` gained `Scaffold::app_binary` and `APP_MODS`. The
  generator writes `src/main.rs`'s `mod` lines into the binary, lists it
  in `Cargo.toml` with `test = false`, and keeps it as an owned file.
  `testing::build` builds such a binary with `cargo build --bins`,
  because `cargo test` does not.
- Tests: `tests/contract.rs` (each type survives JSON; the contract
  answers as the source; transactions; the claim reaches the source;
  grants; the source's check at build), `tests/screens.rs` (`TestClient`:
  RBAC per tab through the contract and the codec; the data side refuses
  a write a lax policy let through), `tests/identity.rs` (Postgres, a
  forced table: each call, each transaction and each list runs as the
  identity of the claim), `tests/scaffold.rs` (three shapes, built with
  `BROCANTH_BUILD=1`).

`brocanth-pages`'s `html!` normalises the calling file's path: through
`#[path]` a page arrives as `src/bin/../pages/about.rs`, which named a
module under `crate::bin`. The `everything` shape found it.

Found while building: the transaction borrow (D8). `AdminData::begin`
borrows its source, and the source bound to a claim is a new `Arc`. So
no `TabData` could return a transaction without a change to the trait,
or the pinned block that D8 describes.

### 7.5 The wire (designed 2026-11-24)

The contract of §7.1 over HTTP. The application serves it; the
backoffice binary calls it. Module `brocanth_backoffice::wire`, behind
the `wire` feature (on by default).

**W1. One POST path, one envelope, the loopback's codec.** The
application answers `POST /_backoffice/wire`. The body is an `Ask` in
JSON: `Hello`, `Call(Call)`, `Begin(Claim)`, `InTx { tx, caller, write }`,
`Commit { tx }`, `Rollback { tx }`, or `Panel { tab, claim, call }`
(§7.6). The answer is `Result<Reply, TabError>` in JSON, status 200. A
transport problem has its own status: 401 for a request that is not
signed right, 400 for a body that does not decode, 405 for another verb.
Reason: the types are the contract's (D2), and an error is data (D7). One
handler and one codec cannot drift, and `Json` already proves each type
survives it.

**W2. A server wrap, mounted only when `[backoffice] wire = true`.** The
generated `Door` answers the wire's path before the request hooks run.
With `wire = false` (the default) the path is not served, and the page
table answers it. Reason: a machine call needs no session, no CSRF token
and no locale. A route in the page table would run every request hook
first. Nothing listens unless asked (PLAN.md §8). The backoffice binary
never serves the wire: it answers only the admin's mount (B2).

**W3. One service secret, on both sides, checked at start.**
`[backoffice] service_secret` is a secret setting: no value flag, only
`--backoffice.service_secret_file=PATH` and
`--backoffice.service_secret_env=VAR`, and `<redacted>` in `Debug`. It is
required when `wire` is true or `data_url` is set, and it has at least 32
bytes after the trailing whitespace of a file is cut. The `Backoffice`
plugin refuses a missing or short one in `register`, in both binaries.
Reason: the owner's rule that a bad configuration fails at start, and
secrets that never reach `ps`.

**W4. Each request is signed with HMAC-SHA256; replays are refused.**
The client signs `brocanth-backoffice/1`, the time in Unix seconds, a
random 128-bit nonce, the path and the body, and sends the time, the nonce
and the signature as headers. The server recomputes the signature and
compares it in constant time (`Mac::verify_slice`). It refuses a time more
than 60 seconds away from its own clock, and a nonce it saw inside that
window. It keeps at most 65 536 nonces; when the set is full it answers
503 and does not forget one early. The reply is signed too, over the
request's nonce, so the backoffice knows its application answered.
Reason: a bearer token puts the secret itself on every request, and a
proxy log keeps it. An HMAC keeps the secret off the wire, binds the body
and the path to it, and costs one hash. The nonce set makes a replay
inside the window cost nothing to refuse. The signature gives integrity
and authenticity, not secrecy: rows travel in clear over `http://`. Use
`https://` or a private network.

**W5. D4 and D6 hold on the wire.** The server decodes a `Call`, with its
`Scope::Where` and its `Claim`, only after the signature verifies. Its
data side is always `InProcess::enforcing_grants()`; there is no setting
to turn the check off. Reason: the condition runs as the server's own
SQL (D4), and the server must not trust the caller's RBAC decision (D6).
The secret is what makes the caller "an authenticated backoffice".

**W6. The server holds a transaction between requests, with a timeout
and a cap.** `Begin` opens a transaction for the claim and answers a
random 128-bit id. Each `InTx` takes the transaction out of the table,
runs one write, and puts it back. A second request for the same id while
one runs gets a `Protocol` error. A transaction idle for
`[backoffice] tx_timeout_secs` (30) rolls back: every request sweeps the
table, and a task the first request starts sweeps it every half timeout.
At `[backoffice] tx_max` (32) open transactions, `Begin` is refused with a
`help:` line. A write must carry the subject of the claim that opened the
transaction. A request cut off in the middle drops its transaction, which
keeps nothing. The client's transaction, dropped without `commit`, sends
a rollback. Reason: D8 made the transaction owned so that a server can
keep it. A held transaction holds a database connection, so it needs an
end that does not depend on the client.

**W7. The registry and the check are read once, at connect.** The
client's first act is `Hello`. The answer holds the protocol version, the
registry and the result of the data side's `check`. The client keeps
them: `TabData::registry` and `TabData::check` stay synchronous and read
the copy. A connect that fails is the client's `check` error, so the
admin's start-time check fails and the backoffice does not start. Start
the application first. Reason: an entity registry does not change while a
process runs (D1), and a sync `registry` keeps the admin's build as it is.

**W8. The backoffice binary takes its rows over the wire when
`[backoffice] data_url` is set.** `plugins::backoffice::contract` picks
the wire client when the binary is `backoffice` and `data_url` is set;
otherwise it keeps `InProcess`. The application binary ignores
`data_url`, and the backoffice binary never serves the wire, so one
configuration file serves both. The binary's name comes from
`CARGO_BIN_NAME`, which cargo compiles in. Reason: `contract` runs when
the admin is built, in the admin plugin's `configure` stage, and it is
called with the data source alone: it has no services to read the role
(B2) from. The name of
the binary is what the binary is; it is fixed when it is compiled, and it
is not state that one application in a process can set for another. The
client connects on a thread of its own with a small runtime, because the
admin builds synchronously, both at start and on its first request.

**W9. The application serves the wire over the admin's own models.** The
data side of the wire is `InProcess::enforcing_grants()` over the
admin's source: the models of `src/plugins/admin/models.rs`, over the
ORM, as `plugins::rls::staff` with `rls` and `policy`. The generated
backoffice file compiles `models.rs` a second time with `#[path]`, as the
second binary compiles the application (B1). Reason: the admin's plugin
file builds its source inside a private `Later`, and its legacy rewrite
tables compare that file text for text. A seam there is a separate change
(§7.4).

### 7.6 Panel data contracts

**P1. A panel's data is a trait in the panel's crate, with owned serde
types.** The flags panel reads `brocanth_flags::admin::FlagsData`: `read`
(the stored rules and the last error), `set` and `remove`. `Flags`
implements it. `FlagsPanel::over(data, declared)` takes any
`Arc<dyn FlagsData>`; `FlagsPanel::new` and `FlagsPanel::late` keep their
signatures, so a generated admin needs no edit. Reason: the rule of
`docs/module-capabilities.md` §5.1, and D1, which said each panel gets its
own trait in its own crate.

**P2. One JSON seam in `brocanth-admin`, no serde in it.**
`brocanth_admin::panel::remote` has two traits that carry JSON text:
`PanelWire` (the backoffice's end: send one call of a tab, for a
principal) and `PanelServe` (the data side: decode a call, say the level
it needs, run it). A panel crate implements `PanelServe` for its data and
a remote `FlagsData` over any `PanelWire`. `brocanth-backoffice`
implements `PanelWire` over the wire client and dispatches
`Ask::Panel` to the `PanelServe` registered for the tab. Reason: a panel
crate must not depend on `brocanth-backoffice`, and the backoffice must
not depend on every panel crate. Text keeps `brocanth-admin` without
serde.

**P3. RBAC on the server, per panel call.** The panel's `PanelServe`
names the level each call needs (`read` for a read, `edit` for a write),
and the wire server refuses a claim that does not hold `<tab>.<level>`,
as D6 does for a model screen.

**P4. A tab serves itself, and turns remote with one call.** `Panel`
gained two default methods. `serve` gives the wire server the tab's data
side over what it reads in this process; `remote` gives the same tab over
a `PanelWire`. `AdminConfig::panel_serves` lists every tab's data side,
and `AdminConfig::panels_through(wire)` makes every tab remote when the
admin is built; a tab with no contract keeps reading in its process.
Reason: no line per tab in a generated file. A module's admin line
(`FlagsPanel::late(..)`) stays as it is, so a tab that gains a contract
crosses the wire in every project with no edit.

**P5. The application serves the tabs `plugins::admin_panels` builds.**
The generated `Door` builds the admin's tabs a second time from
`plugins::admin_panels`, fills their cells from the plugins the
application started, and registers `panel_serves` on the `WireServer`.
The backoffice binary's line in `admin_panels` calls
`config.panels_through(plugins::backoffice::panel_wire())` when
`data_url` is set (W8). Reason: one list, read twice, as W9 reads the
models twice. A new slot for the wire would be a second list per module.

**P6. A tab may state its own RBAC rule.** `PanelServe::allows` says
whether the claim's grants (`remote::Grants`) may run a call; by default
they hold `<tab>.<level>`. `remote::authorize` runs it, in the wire server
and in `remote::Loopback`, a `PanelWire` in one process for a panel
crate's tests. Reason: the roles tab is not one level on itself. Reading
it needs `roles.read` or to own any resource; a grant needs the superuser
flag, or `<resource>.owner` for `read` and `edit`; every other button the
superuser flag. The data side checks that rule from the claim, as the tab
does from `Staff` in its process.

**P7. Each contract carries what the screen shows, and no secret.** The
webhooks view leaves out each endpoint's secret and each delivery's body;
a connection holds no token. Each data side also holds a call to what the
tab allows: the cache to its declared namespaces and purge limit, the
analytics to `MAX_RANGE` days, a page to its most rows. Reason: a call can
be made by hand past the tab, so the data side must not trust the screen.

What crosses, by tab (the level each call needs):

| Tab | Contract | Read | Edit |
| --- | --- | --- | --- |
| `flags` | `FlagsData` | the rules | set, remove |
| `jobs` | `JobsData` | history flag, overview, a page of jobs or dead, finished counts | run now, discard, requeue, forget |
| `cache` | `CacheData` | the value cap | clear a declared namespace, purge |
| `analytics` | `AnalyticsData` | overview, one report | none |
| `history` | `HistoryData` | one query of the trail | none |
| `webhooks` | `DeliveriesData` | endpoints and a page of deliveries | send again |
| `connections` | `ConnectionsData` | a page of connections | revoke |
| `impersonate` | `SubjectsData` | a page of accounts | none (the start is the application's route) |
| `roles` | `RolesData` | the roles (P6) | each button (P6) |
| `files`, `files_<name>` | `FilesData` | a page of a store's files (filters, keyset, at most 100), one file with its preview URL | delete one file |
| `backups` | `BackupsData` | the overview (window, gaps, archiver, fence), a page of base backups (keyset, at most 50) | back up now (`docs/embedded-postgres-operations.md` §3.13) |
| `orgs` | `OrgsData` | a page of orgs (at most 200), one org with its members and pending invitations (no token) | change a role, revoke an invitation; `owner`: delete an org with its slug typed (`docs/orgs.md` O19, O22) |

**The Files tab** (`brocanth_storage::admin`, feature `admin`; built
2026-11-30, `docs/object-storage.md` §10.4). One tab per store, so a role
grants each store on its own. `FilesSource` is the data side: the store
as `Indexed` wraps it, the index, the store's tokens, its routes path and
the project's policy. It holds the rule, per P7: it compiles the policy's
`list`, `view` or `delete` for the call's principal, ANDs it into the
statement before `LIMIT`, and runs as the member of staff's database
identity (decision 13). It takes no scope from the caller. A preview is a
URL to the download route with a short token for that address in that
store: a thumbnail for a sniffed image, a link for anything else, never
inline. A delete needs a ticked confirmation, says when the store dedupes,
and removes the object, its variants and the row. Without `policy`, the
grant is the whole rule, as for the jobs and cache tabs.

What stays in its process, and why:

- **`api` (openapi).** The document is built from the route table at
  start. The backoffice binary compiles the same application (B1), so its
  copy is the application's by construction. Sending it would need serde
  on every type of the document for no change on the screen.
- **`settings` (config) and `realtime`.** No generated project builds
  them, and they read no late cell. The settings tab shows the process's
  own configuration, and both binaries take the same flags (B4). The
  realtime broker's state belongs to the connections of one process; a
  contract for it waits for a generated tab.
- **`accounts`.** No generated project builds it.
- **The history journal.** It is a hook on each admin write, not a read:
  it records in the process that makes the write. In the backoffice
  binary that process still opens the database (§7.7).
- **The values the history hides.** They cross the wire, and the
  backoffice hides the ones the person may not read: the record rules are
  the admin's configuration, as a model screen's row scope is (D4).

### 7.7 A binary without the application: waits

A backoffice binary that links only the admin and a contract client (no
application plugins) is not built. Three things the admin takes from the
application have no contract yet:

1. **The principal.** The admin reads the staff member from the session,
   through `auth` and `superuser`, over the database. Without those
   plugins the binary needs a session call on the wire, or a client of
   the session and staff tables.
2. **The admin's configuration.** The row policies (`AdminResource`), the
   model screens and the panels are code in `src/plugins/admin/`. The row
   scope is compiled from them on the admin's side (D4). A binary without
   that code has no scope to send, unless the scope moves to the data
   side, which reverses D4.
3. **Some panels.** The tabs of §7.6 that stay in their process.

With the wire, the second binary already reads and writes every model row
and every tab with a contract through the application. It still opens the
database for the sessions and the staff of point 1, and for the history
journal.

### 7.8 Built (v2, 2026-11-25)

- `brocanth_backoffice::wire` (feature `wire`, default): `Ask`, `Reply`,
  `ServiceSecret`, `sign`, `check_settings`, `WireServer` (held
  transactions, nonces, the reaper, `Ask::Panel` dispatch), `WireClient`
  (`connect`, `lazy`, `failed`, `panels`).
- `brocanth_admin::panel::remote`: `PanelWire`, `PanelServe`.
- `brocanth_flags::admin`: `FlagsData`, `FlagsView`, `FlagsCall`,
  `FlagsAnswer`, `FlagsServe`, `RemoteFlags`, `FlagsPanel::over`. `Rule`
  derives serde under `admin`.
- The `backoffice` module: five settings (`wire`, `data_url`,
  `service_secret`, `tx_timeout_secs`, `tx_max`), checked in `register`;
  `Door` serves the wire; `contract` picks the client (W8);
  `wire_source` (W9).
- Tests: `tests/wire.rs` (a server on a real socket in its own runtime:
  list, fetch, insert, update, delete; transactions committed, rolled
  back, dropped, timed out, capped; grants refused on the data side; a
  transaction bound to its subject; a wrong, missing or short secret at
  connect; an unsigned, stale, replayed or altered request; the admin's
  screens and the flags tab through `TestClient` over the wire; a panel
  call with its grant checked), `tests/identity.rs` (Postgres, forced
  RLS: each call and a held transaction run as the claim's identity
  through HTTP), the generated project's tests (no secret stops the
  start; the wire is not served while off). The three shapes build with
  `BROCANTH_BUILD=1`, the second binary included.

To split over the wire, with one secret for both:

```text
openssl rand -hex 32 > /run/secrets/backoffice
cargo run -- --backoffice.wire=true --backoffice.embedded=false \
  --backoffice.service_secret_file=/run/secrets/backoffice
cargo run --bin backoffice -- --backoffice.data_url=http://127.0.0.1:3000 \
  --backoffice.service_secret_file=/run/secrets/backoffice
```

Start the application first: the backoffice reads the registry at start
and stops with a `help:` line when it cannot.

### 7.9 Built (v3, 2026-11-26)

- `brocanth_admin`: `Panel::serve`, `Panel::remote`,
  `AdminConfig::panel_serves`, `AdminConfig::panels_through`;
  `panel::remote::{Grants, authorize, Loopback}`, `PanelServe::allows`.
  The wire server checks a panel call with `allows` (P6).
- A data contract for `jobs`, `cache`, `analytics`, `history`, `webhooks`,
  `connections`, `impersonate` and `roles` (§7.6 table). Each crate's
  `admin` feature gains `serde` and `serde_json`; `brocanth-queue`'s
  inspect rows derive serde.
- The `backoffice` module: `panel_wire`, the `panels_through` line in
  `admin_panels`, and `serve_panels` in `Door` (P5).
- Tests: per tab, each call and answer survives JSON, the screens are the
  same in this process and over `Loopback`, and the data side refuses a
  call the grant does not cover (on Postgres where the tab reads it:
  jobs, analytics, roles, webhooks). `tests/wire.rs`: the tabs serve
  themselves over a real socket. The generated project's test runs both
  halves in one process, with the wire on: a model screen and every tab
  with a contract cross a real socket (shape `backoffice-panels`, and the
  CLI's `everything`).

### 7.4 Deferred

§8 proposes a design for every item below but the last. §8.8 says which
are built (2026-11-30): the four data contracts, the generated wire test
over `wire_source` (without its database half), the seam, and the image
and the deployment. The binary that links only the admin and a client is
not (§8.9).

- A data contract for `api`, `settings`, `realtime` and `accounts`
  (§7.6: why they stay).
- The generated wire test reads the blog fixture's rows, not the
  project's `wire_source`: a test application has no database, and the
  admin's models need one. `Door` serves `wire_source`.
- A backoffice binary that links only the admin and a contract client
  (§7.7).
- A seam in the admin's plugin file for its data source, so the wire's
  `wire_source` stops repeating it (W9).
- Sign-in pages in the second binary. It serves only `mount_at`; staff
  sign in on the application, on the same host.
- An image and a deployment for the second binary (`docker`,
  `kubernetes`).
- A conditional create rule (§2a, "Open") is unchanged by the contract.

## 8. A standalone backoffice binary

Status: accepted (2026-11-29). Built (2026-11-30): phases 1, 2, 3, 5
and 6 (§8.8), and phase 4, the standalone binary, as revised in §8.9
(§8.9.11).
The owner took every recommended answer in §8.7. ADR 16 in `PLAN.md`.

This section designs the items of §7.4,
centred on §7.7. File:line references are to `60a76298`.

The frame does not change: embedded first, split later; RBAC per tab
(`read`, `edit`, `owner`); the staff member's database identity on every
read and write (decision 13 of `docs/policy-rls-bridge.md`). The decisions
are numbered S1 to S18 (S for "standalone"), after P7 of §7.6.

### 8.1 What the binary does today, and what it must stop

- `src/bin/backoffice.rs` compiles the application's own modules with
  `#[path]` and serves through `plugins::backoffice::serve`
  (`crates/brocanth-backoffice/src/scaffold.rs:189-231`). It runs the
  whole `register!` chain, so it opens the pool.
- The admin reads the staff member through
  `crate::plugins::superuser::staff(ctx)`
  (`crates/brocanth-admin/src/scaffold.rs:1241-1242`). That function reads
  the session cookie through the `auth` plugin
  (`crates/brocanth-auth/src/scaffold/staff.rs:194-201`), then makes four
  store reads (`crates/brocanth-auth/src/staff.rs:76-94`).
- The admin compiles the row scope itself (D4), through the erased
  `RowRules` (`crates/brocanth-admin/src/rows.rs:283-303`). The wire
  server runs the condition it is sent
  (`crates/brocanth-backoffice/src/wire/server.rs:252`). Its only check
  is the grant (`crates/brocanth-backoffice/src/server.rs:80`).
- Each wire call carries a `Claim` that the backoffice builds
  (`crates/brocanth-backoffice/src/contract.rs:34-43`,
  `crates/brocanth-backoffice/src/wire/mod.rs:63-101`). The server trusts
  it. So a holder of `service_secret` can send a superuser claim and
  `Scope::Unscoped` (`crates/brocanth-backoffice/src/contract.rs:136-141`)
  and read every row.
- The audit journal records in the process that writes
  (`crates/brocanth-admin/src/journal.rs:84-87`). In the backoffice binary
  that process still opens the database (§7.7).

The standalone binary removes the pool, the session store and the journal
store from the second binary. The fourth point is a hole today, and a
binary with no session store cannot build a claim anyway. So the design
moves the claim to the application.

### 8.2 Decisions

| | Decision |
|---|---|
| S1 | A new module, `backoffice-standalone`, part of `backoffice` and off. It needs `superuser`. It writes the standalone form of `src/bin/backoffice.rs`. |
| S2 | "No application plugins" means: no plugin of the `register!` chain, no database URL, no pool. The binary links the admin, the wire client, the project's admin files, the panel crates' `admin` features without a backend, the server, the config loader, the probes and the CSRF hook. |
| S3 | The admin's files compile unchanged, against a generated facade module. The facade gives the names they use, each over the wire. |
| S4 | The principal contract: `Ask::Staff { session }` answers `Option<StaffCard>`. The binary forwards the session cookie's value. The application resolves it as `Staff::from_cookie_header` does. |
| S5 | Wire version 2: every call carries the session, not a `Claim`. The application builds the claim with its own `claim` function. |
| S6 | The binary caches a `StaffCard` for at most `[backoffice] staff_ttl_secs` (5), in memory only, under the SHA-256 of the session value. The application caches its resolution for the same time. |
| S7 | The configuration contract is a fingerprint in `Hello`. The configuration stays code, compiled into both binaries. A mismatch stops the start. |
| S8 | The application checks the scope it is sent. It compiles the rule for the principal it resolved, and refuses any other condition. D4 holds: the admin still compiles the scope. |
| S9 | The third contract is the tabs of §7.6 that stay in their process: `accounts`, `settings`, `realtime`, `api`. Each gets a data contract in its crate (P1). |
| S10 | The journal crosses the wire: `Ask::Journal { session, entry }`. The application records it, and names the author from the session it resolves. |
| S11 | Sign-in stays on the application. The binary serves no sign-in page. Its 403 page links to the application's sign-in with `next`. One host serves both, as B6 says. |
| S12 | The binary does not link the runtime of `auth`. |
| S13 | The admin's plugin file gets one seam: `pub(crate) fn source(orm: Option<&Orm>) -> SharedData`. `Later`, `check_source` and `wire_source` call it. |
| S14 | Without an ORM, `source(None)` answers the project's models, unconnected, not an empty fixture. The generated wire test reads `wire_source`. |
| S15 | One image holds both binaries. Each container listens on 3000. |
| S16 | `deploy/kubernetes.yaml` gains a second Deployment and Service, the secret as a mounted file, and an Ingress that routes `mount_at` to the backoffice. |
| S17 | The application can serve the wire on a listener of its own, `[backoffice] wire_addr`. The manifest uses it, with client-IP affinity. |
| S18 | The standalone binary answers `/up` while it runs, and `/readyz` only while its last `Hello` to the application passed. |

### 8.3 Reasons

**S1. A module, not a setting.** The two forms write different files. The
linked binary includes the application (B1). The standalone binary
includes a facade. A setting cannot change which files compile. The
module needs `superuser`: without it the admin's principal is always
anonymous (`crates/brocanth-admin/src/scaffold.rs:1254-1256`), so every
screen is 403 and the binary has nothing to serve. The linked binary
stays the default of `backoffice`: it needs no `superuser` and no wire.

**S2. What "links only the admin and a contract client" admits.** The
owner's property is operational: the second service holds no database
credential and runs no application plugin. Code that holds no state can
link. The project's admin files hold code that no data can replace:
`ModelAdmin::display`, actions, extra pages and views are closures and
templates (`crates/brocanth-admin/src/config.rs:274`, `:412`, `:482`,
`:1209`). The row policies and their `Subject` types are code too
(`crates/brocanth-admin/src/rows.rs:125-152`). A panel's screen is a
template in its crate, so the binary links the panel crate's `admin`
feature. Each such feature must compile without the crate's backend
(`postgres`, a queue). `brocanth-flags` already does: `admin` needs
`runtime`, not `postgres` (`crates/brocanth-flags/Cargo.toml:64-67`). A
generator test lists every panel crate and builds its `admin` feature
alone.

**S3. A facade, so the admin's files need no edit.** The admin's file
names `crate::plugins::superuser::staff`, `crate::plugins::admin_panels`
(`crates/brocanth-admin/src/scaffold.rs:589`),
`crate::plugins::backoffice::contract`
(`crates/brocanth-backoffice/src/scaffold.rs:151`) and
`crate::pages::{Ctx, Handler, Response}`
(`crates/brocanth-admin/src/scaffold.rs:1099`). The generator writes
`src/bin/backoffice/facade.rs` with these names:

- `superuser::staff` reads the principal contract (S4);
- `backoffice::contract` and `backoffice::panel_wire` always take the
  wire;
- `admin_panels` is the list the generator writes into
  `src/plugins/mod.rs` (`crates/brocanth-cli/src/commands/create.rs:4842`),
  written a second time into the facade.

Reason: a second admin file would drift, and an owned admin file must
keep working. A line in the admin's file that names a plugin the facade
does not have fails the build, in the shape test of §8.6. That is the
right failure: the line reads application state, so it cannot move.

**S4. The principal.** What crosses:

```text
Ask::Staff { session: String }              # the session cookie's value
Reply::Staff(Option<StaffCard>)
StaffCard { account: String, email: Option<String>, email_verified: bool,
            superuser: bool, roles: Vec<String>, permissions: Vec<String> }
```

- The binary reads the cookie's name from `Hello` (a new field), so it
  needs no `[auth]` section.
- The application answers with the rules of `Staff::from_cookie_header`
  (`crates/brocanth-auth/src/staff.rs:103-121`): `None` for no session, a
  dead one, a pre-login one, an impersonated one, or an account that is
  not staff. One code path decides it in both modes.
- No password hash and no session record cross (P7).
- `brocanth-auth` gains `Staff::from_card`, behind a feature that
  compiles `Staff`, `Account` and `StaffPolicy` with no store and no hash.
  So `StaffPolicy` (`crates/brocanth-auth/src/admin/staff.rs:88-95`) and a
  row policy whose `Subject` is `Staff` run unchanged in the binary.
- The existing wire signs it (W4): the request and the reply, with
  `service_secret`. There is no new key. A forged card needs the secret,
  and S5 makes a card worth nothing on the wire without a live session.

The session value is a credential. It crosses the same network as the
rows, so the rule of W4 holds: `https://` or a private network. The
binary never logs it.

**S5. The claim belongs to the application.** In wire version 2, `Call`,
`Begin`, `InTx` and `Panel` carry `session` where they carry a `Claim`
today (`crates/brocanth-backoffice/src/wire/mod.rs:70-101`). The server
resolves it (S4) and builds the claim with the generated `claim` function
(`crates/brocanth-backoffice/src/scaffold.rs:247-256`). D6 then checks a
claim that the server made. `VERSION` goes to 2
(`crates/brocanth-backoffice/src/wire/mod.rs:40`). The existing check
refuses a v1 peer with a `help:` line
(`crates/brocanth-backoffice/src/wire/client.rs:202-204`). The linked
binary speaks v2 too: it has the same cookie. Reason: D6 says the server
must not trust the caller's RBAC decision, but today it trusts what the
caller says about who asks. With v2 a stolen secret alone reads nothing:
the thief also needs a live staff session. Calls in one process (no wire)
keep the `Claim`, as today (D5).

**S6. What the binary may cache.**

| Data | Cached | How long | Why |
|---|---|---|---|
| The registry, the check, the fingerprint, the cookie's name | yes | the process | fixed per build (W7, S7) |
| A `StaffCard` | yes | `staff_ttl_secs` (5); 0 turns it off | one page makes several calls; a revoked role acts within the TTL |
| The `api` tab's operations | yes | the process | built from the route table at start (§7.6) |
| Rows, panel reads, settings, realtime counts | no | | they change; a cache shows a stale write |

The card cache holds at most 4 096 entries and drops the oldest. The key
is the SHA-256 of the session value, so a heap dump holds no credential.
"Log out" in the binary drops the entry before it redirects. The server's
cache follows the same rules. Reason: `Staff::load` makes four store reads
per call (`crates/brocanth-auth/src/staff.rs:79-87`), and five seconds is
shorter than any revocation a person makes.

**S7. The configuration is code; the contract is a fingerprint.** Three
ways were weighed:

1. *Send the configuration as data.* Refused: closures and templates
   cannot cross (S2).
2. *Move the scope to the data side, and send no configuration.* This
   reverses D4. The binary still needs the masks, the shut gates and the
   closures to draw a screen, so it still compiles the configuration.
   Nothing is saved.
3. *Compile the configuration into both binaries, and check that it is
   the same.* Chosen.

`Hello` gains `fingerprint`: the package version, and the model, resource
and tab keys of the admin's configuration. `AdminConfig::configured_keys`
gives the model keys (`crates/brocanth-admin/src/config.rs:1281`); two
accessors give the others. The binary compares the fingerprint with its
own at connect. A mismatch is the client's `check` error, so the start
fails (W7), with
`help: deploy the application and the backoffice from one build`. S15
makes one build the default. S8 catches the drift that the fingerprint
misses: a rule changed inside one policy.

**S8. The server checks the scope.** The wire server builds the admin's
configuration a second time, as P5 builds the tabs a second time
(`crates/brocanth-backoffice/src/scaffold.rs:507-514`), and keeps its
`RowRules`. For each call it compiles the rule for the principal it
resolved (S5): `list` for `Count` and `List`; `view` for `Fetch` and
`FetchMany`; the admission for the call's key for a guarded `Fetch`,
`Update` and `Delete` (`crates/brocanth-admin/src/rows.rs:364-394`). It
compares the SQL text, the binds and the dialect with the call's
`Scope::Where`. It refuses any other condition with `Refused` and
`help: the backoffice and the application compile different row policies; deploy both from one build`.
It refuses `Scope::Unscoped` unless its own configuration is
`unscoped_rows_unsafe_for_development`. Reason: the contract types and
the admin do not change, and the server stops running a condition that it
would not write. A compile costs microseconds; a call costs a round trip.
Consequence: the server needs a `Principal` of the `Subject` type. S4
gives it one (`Staff`).

Wire version 5 adds the read mask (docs/tanstack.md T129). For the same
principal the server asks `RowCheck::hidden` which columns of the call's
model `Policy::readable` refuses. It refuses a `Count`, a `List` or a
`FetchMany` that searches, filters, sorts or fetches by one with
`Refused`, and takes them out of each row it answers, the row of a
locked write included. Reason: the backoffice binary never holds a value
the person may not read, and a count by a column says what it holds.
A panel call (`Ask::Panel`) runs `PanelServe::serve_masked` with the
server's own mask for the resolved principal (`remote::Masks`); the
history's answer loses each hidden column there (docs/tanstack.md T131).

Wire version 6 adds `Value::Date`, the bound of a filter on a SQL `date`
column (docs/tanstack.md T139). An application on 5 cannot read it, and
the two refuse each other at `Hello`.

The jobs panel's `JobsOverview` gains `outbox`, the outbox's pending count
and oldest age (brocanth-queue `DECISIONS.md` Part 8). It needed no
version bump: the field is additive and `#[serde(default)]`. A backoffice
that reads an answer from an older application gets `None` and shows no
outbox line, and an older backoffice ignores the field. A bump makes each
end refuse the other at `Hello` (W7), which forces the two to deploy in
lockstep. Bump only for a change that one end cannot read.
(`crates/brocanth-jobs/tests/panel_wire.rs` decodes an answer without the
field.)

**S9. The third contract: the tabs that stay.** See §8.4.

**S10. The journal.** `Journal::record` is synchronous and
fire-and-forget (`crates/brocanth-admin/src/journal.rs:84-87`), so a
remote journal fits it. The binary's `RemoteJournal` queues an owned
entry (the `AdminWrite` fields,
`crates/brocanth-admin/src/journal.rs:53-76`), and a task sends
`Ask::Journal { session, entry }`. The queue holds 1 024 entries. When it
is full, the binary drops the entry and logs one line with the model and
the key.

The application ignores the entry's `who`. It names the author from the
session, with its own `user_label`
(`crates/brocanth-admin/src/config.rs:1087`). It records only a write that
it can match: it keeps the model and the key of each write it served for
that subject in the last 60 seconds, and refuses an entry with no match.
Reason: a journal must not take the author or the event from the caller.
The match makes the journal record what the server did. A crash loses
what a queued journal loses today.

**S11 and S12. Sign-in.** Two options were weighed against S2.

*Link `auth` in the binary.* Refused. The runtime of `auth` needs the
account and session store, argon2, the lockout counters, MFA and the
providers (`crates/brocanth-auth/Cargo.toml:207-217`). The binary then
opens the database, which is what §8 removes. Two sign-in surfaces would
also have to share one lockout count and one MFA state.

*Delegate to the application.* Chosen. The binary serves only `mount_at`
(B2), on the same host as the application (B6). So the session cookie
that the application sets already reaches the binary, and no hand-back
token is needed:

1. A request with no staff card gets the admin's 403 page. The binary
   adds a "Sign in" link to `<login_path>?next=<the path asked for>`.
   `login_path` and `logout_path` come from `Hello`.
2. The application signs the member in and redirects to `next`. The
   application must accept `next` only as a path on its own host. Phase 3
   checks that `auth` does this, and adds it if not.
3. "Log out" in the binary drops the card from the cache and posts to the
   application's `logout_path`.

A backoffice on another host needs a hand-back: a one-time code that the
binary redeems over the wire, and a cookie of its own. That is open
question 2. If it is built, the code is signed with a key derived from
`service_secret` under its own label, so a code cannot pass as a wire
request.

CSRF: the binary links the CSRF hook of `brocanth-middleware`. It is a
double-submit cookie with no server state
(`crates/brocanth-middleware/src/csrf.rs:9-21`), so the admin's `stamped`
(`crates/brocanth-admin/src/scaffold.rs:1296-1301`) works unchanged.

**S13. The seam for the data source (W9).** Today three places write the
source: `Later` (`crates/brocanth-admin/src/scaffold.rs:844-871`),
`check_source` (`:812-842`), and the backoffice's `wire_source`, which
compiles `models.rs` a second time
(`crates/brocanth-backoffice/src/scaffold.rs:270-289`). The admin's file
gains one function:

```rust
/// The admin's data source: over the ORM when the application opened one,
/// unconnected otherwise (the start-time check, a test).
pub(crate) fn source(orm: Option<&brocanth_model::Orm>) -> SharedData
```

`Later` calls `source(ctx.provided())`, `check_source` calls
`source(None)`, and `wire_source` becomes
`crate::plugins::admin::source(ctx.provided())`. The `#[path]` copy of
`models.rs` goes. The legacy table in `before_chosen`
(`crates/brocanth-admin/src/scaffold.rs:625-690`) gains one pair, so
`brocanth add` still rewrites an admin file that nobody edited. For an
edited file with no `fn source(`, `brocanth add backoffice` keeps the W9
copy of today and prints a `help:` line that says how to add the
function. Reason: one list, one function; and an owned file is never
rewritten without a match.

**S14. The generated wire test reads the project's source.** Today the
test builds the wire over `Fixture::blog()`
(`crates/brocanth-backoffice/src/scaffold.rs:707`), because a test
application has no database. With S13, `source(None)` answers
`Models::unconnected` (`crates/brocanth-admin/src/scaffold.rs:817-820`):
the project's models and columns, and no row. The test then:

- serves `wire_source(&wire_ctx(&app))`;
- asserts that the registry the client got in `Hello` is the source's
  registry (zero or more of the project's models);
- for each model, asserts that a `List` crosses and comes back as a
  `Backend` error with its `help:` line: the call path is real, and no
  database is needed;
- with the project's test database variable set, inserts one row in a
  schema of its own, and lists and fetches it through the wire.

Reason: the test proves the project's wiring, not the fixture's. It keeps
the rule of CLAUDE.md: a new test creates a schema and truncates nothing.
Phase 1 checks that the admin's own generated tests still pass when the
fallback is `Models::unconnected` and not `Fixture::new()`.

**S15. One image.** The builder stage builds both binaries:
`cargo build --release --bin @NAME@ --bin backoffice`, where today it
builds one (`crates/brocanth-cli/src/modules/docker.rs:251`). The runtime
stage copies both. The backoffice container runs `/app/backoffice` and
sets `<APP>_BACKOFFICE__ADDR=0.0.0.0:3000`, so `EXPOSE 3000` and the
`HEALTHCHECK` on port 3000 (`crates/brocanth-cli/src/modules/docker.rs:271-278`)
hold for both. Reason: one build gives one fingerprint (S7) by
construction, and one tag to roll. The cost is a few megabytes in each
container. The `docker` module writes this only when the project has
`backoffice`. It downloads nothing new, so the download rule adds no
hash.

**S16. The deployment.** With `backoffice`, `deploy/kubernetes.yaml`
(`crates/brocanth-cli/src/modules/docker.rs:293-367`) gains:

- a Deployment `@K8S_NAME@-backoffice`: the same image,
  `command: ["/app/backoffice"]`, the same probes and drain timings, one
  replica (its only state is the card cache, so more replicas are safe);
- a Service `@K8S_NAME@-backoffice`;
- a Secret reference, mounted as a file at `/run/secrets/backoffice`, and
  `--backoffice.service_secret_file=` on both Deployments (W3: no value
  flag);
- on the application: `--backoffice.wire=true` and
  `--backoffice.embedded=false`; on the backoffice:
  `--backoffice.data_url=http://@K8S_NAME@-wire:3002`;
- an Ingress with one host and two paths: `mount_at` to the backoffice,
  `/` to the application (B6). It sets no class; the comment says to set
  one.

**S17. The wire on its own listener.** Today the wire answers on the
public listener (`crates/brocanth-backoffice/src/scaffold.rs:556-567`), so
the public Ingress reaches it. It is signed, but nothing outside the
cluster needs it. A new setting, `[backoffice] wire_addr`, empty by
default, makes the application serve the wire on a second listener only.
The manifest sets it to `0.0.0.0:3002` and adds a ClusterIP Service
`@K8S_NAME@-wire` with `sessionAffinity: ClientIP`. Reason for the
affinity: a held transaction lives in one replica (W6). Without affinity,
`Begin` can reach one pod and `InTx` another, which answers a `Protocol`
error. With it, one backoffice pod talks to one application pod while
both live. A pod that stops loses its transactions, and W6 already rolls
them back.

**S18. Probes.** The standalone binary has no observability plugin of
the application, so it answers `/up` itself. `/readyz` answers 503 while
the last `Hello` failed, and the binary sends `Hello` again every 5
seconds until it passes. Reason: today a failed connect stops the start
(W7). In a cluster the application can start second. A rollout expects a
backoffice that stays up and not ready.

### 8.4 Data contracts for the four tabs that stay (S9)

§7.6 kept these four in their process for two reasons. First, the linked
binary compiles the same application and takes the same flags (B4).
Second, no generated project builds three of them. The standalone binary
removes the first reason: it holds no route table, no broker and no
account store, and it reads only its own sections of the configuration.
So each tab gets a contract in its own crate, as P1 to P7 say.

| Tab | Contract | Read | Edit | What changes |
|---|---|---|---|---|
| `accounts` | `AccountsData` | a page of accounts and the total; one account with its live sessions | end every session of an account | The panel reads `AccountDirectory` (`crates/brocanth-auth/src/storage.rs:397-416`) and posts `account/end-sessions` (`crates/brocanth-auth/src/admin.rs:228`). A row carries the id, the address, whether it is verified and when it was made. A session carries when it started, when it ends and whether it is impersonated. No hash and no token cross (P7). |
| `settings` | `SettingsData` | the merged tree, redacted, with the provenance of each node | none | The panel shows the configuration of its own process (`crates/brocanth-config/src/admin.rs:141`). The standalone binary does not hold the application's, so the application sends it. It redacts before it sends: no secret crosses (P7). |
| `realtime` | `RealtimeData` | the broker's stats and audit, and the replica's name | none | The panel reads `Broker::stats` and `Broker::audit` (`crates/brocanth-realtime/src/broker.rs:716`, `:745`). The binary's own broker has no client. The answer is one replica's, so the screen names the replica (open question 7). |
| `api` | `ApiData` | the operations (id, verb, path, summary, tags); one operation with its parameters and its schemas as JSON text | none | The panel reads the document built at start (`crates/brocanth-openapi/src/admin.rs:97`). A view of what the screen shows needs serde on that view only, not on every type of the document. The binary caches it for the process (S6). |

Each data side checks `<tab>.read` and `<tab>.edit` (P3), holds a page to
its most rows (P7), and has the per-tab tests of §7.9. Open question 3
asks what the standalone binary does with a tab that has no contract.

### 8.5 Phases

Each phase ends with the workspace gate green and the touched shapes
built with `BROCANTH_BUILD=1`.

| Phase | Work | Decisions | Hours |
|---|---|---|---|
| 1 | The data source seam, its legacy pair, `wire_source` over it; the generated wire test over `wire_source` | S13, S14 | 6 |
| 2 | Wire v2: the session on every call, `Ask::Staff`, the server's resolution and cache, `Staff::from_card` and a store-free feature in `brocanth-auth` | S4, S5, S6 | 12 |
| 3 | The fingerprint in `Hello`; the server's scope check; `Ask::Journal` and the write match; `next` checked in `auth` | S7, S8, S10, S11 | 12 |
| 4 | The `backoffice-standalone` module: the binary, the facade, the card cache, the CSRF hook, the sign-in link, the probes; each panel crate's `admin` feature built without its backend | S1, S2, S3, S12, S18 | 20 |
| 5 | `AccountsData`, `SettingsData`, `RealtimeData`, `ApiData` | S9 | 12 |
| 6 | `wire_addr`; the Dockerfile with both binaries; the manifest | S15, S16, S17 | 6 |
| 7 | Docs (this section becomes "Built"), `AGENTS.md` sections, goldens | | 4 |
| | **Total** | | **72** |

Phases 1, 5 and 6 do not depend on the others and can run first. Phase 2
comes before phases 3 and 4.

### 8.6 Test plan

- **Contract (`tests/contract.rs`).** `StaffCard`, `Ask::Staff`,
  `Ask::Journal` and each v2 envelope survive JSON.
- **Wire (`tests/wire.rs`, a real socket).**
  - A session resolves to its card. A dead, pre-login, impersonated or
    non-staff session resolves to `None`.
  - `Hello` refuses a v1 client, with the `help:` line.
  - A signed call with no live session is refused: the stolen-secret
    case.
  - A call whose `Scope::Where` differs from the server's compile is
    `Refused`. `Scope::Unscoped` is refused unless the server is
    unscoped. A guarded update of key A with the admission of key B is
    refused.
  - A fingerprint mismatch fails the client's `check`.
  - The card cache: a role revoked on the server acts after the TTL and
    not before; a TTL of 0 calls each time; "Log out" drops the entry.
  - The journal: an entry with no matching write is refused; the author
    is the server's label, not the entry's; a full queue drops and logs.
  - `wire_addr`: the wire answers on its listener, and the public one
    answers 404.
- **Identity (`tests/identity.rs`, Postgres, forced RLS).** Through v2,
  each call and a held transaction run as the identity of the session's
  member of staff.
- **Panels.** For each new contract, as §7.9: a JSON round trip, the same
  screen in this process and over `Loopback`, a refused grant.
  `settings`: no secret in the answer. `accounts`: no hash and no token
  (on Postgres).
- **Generated project.**
  - The wire test of S14, in every shape with `backoffice`.
  - A new shape, `backoffice-standalone` (with `superuser`,
    `admin-model`, `rls`, `policy`, `docker-kubernetes`), built with
    `BROCANTH_BUILD=1`. Its test runs the application and the standalone
    binary in one process, over a socket. It signs a member of staff in
    on the application, follows the sign-in link of the 403 page, and
    reads a model screen and every tab through the binary. It asserts
    that the binary reads no `[db]` setting and opens no pool.
  - The legacy pair of S13: an unedited old admin file is rewritten; an
    edited one keeps the W9 copy and gets the `help:` line.
- **Docker and Kubernetes (goldens).** The Dockerfile builds both
  binaries only with `backoffice`. The manifest has two Deployments,
  three Services, the Secret mount, the Ingress, and the same probe
  timings on both Deployments. A test parses each YAML document.

### 8.7 Questions answered by the owner

The owner accepted each recommended answer below (2026-11-29).

1. **Must the application check the scope it is sent (S8)?**
   Recommended: yes. Trade-off: the application builds the admin's
   configuration a second time and compiles each rule again. In return,
   a holder of the secret and a session cannot read rows that the policy
   refuses. Without S8, a binary built from another commit runs its own
   rules on the application's data.
2. **One host for the application and the backoffice, for now (S11)?**
   Recommended: yes. Trade-off: the proxy must route `mount_at` to the
   backoffice, and the backoffice cannot have a host of its own. A
   hand-back across hosts costs a redirect flow, a one-time code store, a
   cookie of the binary's own and a derived key: about 10 more hours.
3. **What does the standalone binary do with a tab that has no contract
   (an `AdminConfig::page` closure, a panel of the project's own)?**
   Recommended: leave it out of the navigation, and log one line per tab
   at start with a `help:` line that names `Panel::serve`. Trade-off: a
   tab can disappear without a failed start. The two other answers: stop
   the start (strict, but one project page blocks the split), or render
   the tab on the application and send its HTML (works for every tab,
   but adds a second kind of remote tab, against P1).
4. **One image with both binaries (S15)?** Recommended: yes. Trade-off:
   each container holds a binary that it does not run. Two images cost a
   second build and can come from two builds, which S7 then refuses at
   start.
5. **The wire on its own listener in the manifest (S17)?** Recommended:
   yes. Trade-off: one more port, one more setting and one more Service.
   Without it, the public Ingress reaches the wire; the HMAC still holds.
6. **`staff_ttl_secs` at 5 (S6)?** Recommended: 5. Trade-off: a revoked
   role or a sign-out on the application acts in the binary after up to
   5 seconds. At 0, each call of a page costs a session resolution.
7. **The `realtime` tab with more than one replica (S9).** Recommended:
   show the numbers of one replica and name it. Trade-off: the screen
   does not show the total. A sum needs the address of each replica,
   which the application does not know.
8. **Keep the linked binary (B1) beside the standalone one?**
   Recommended: yes, as the default of `backoffice`. Trade-off: two forms
   of `src/bin/backoffice.rs` to test. The linked form needs no
   `superuser` and no wire. The standalone form needs both.

### 8.8 Built (2026-11-30)

| Phase | State | Where |
|---|---|---|
| 1 | built | the admin's `source` (S13), the generated wire test (S14, without the database half) |
| 2 | built | wire version 2, `Ask::Staff`, `Principals`, the caches (S4, S5, S6) |
| 3 | built | the fingerprint, `RowCheck`, `Ask::Journal`, `next` (S7, S8, S10, S11) |
| 4 | built | the `backoffice-standalone` module, as revised in §8.9 (§8.9.11) |
| 5 | built | `AccountsData`, `SettingsData`, `RealtimeData`, `ApiData` (S9) |
| 6 | built | `wire_addr`, one image, the manifest (S15, S16, S17) |
| 7 | built | this section, ADR 16, the module pages |

What exists:

- `brocanth_backoffice::wire`: `Ask` and `Reply` of version 2,
  `Welcome`, `SignIn`, `StaffCard`, `Principals` (with `resolve_with`,
  `Nobody`), `Resolved`, `with_cookies`, `JournalEntry`, `RemoteJournal`,
  `fingerprint`, `WireServer::{principals, rows, fingerprint, sign_in,
  staff_ttl, listen}`, `WireClient::{expecting, staff_ttl, with_session,
  staff, forget, journal, welcome, session, connected}`.
- `brocanth_admin`: `rows::RowCheck`, `AdminConfig::{into_row_check,
  journal_through, resource_keys, tab_keys}`.
- The `backoffice` module: `[backoffice] staff_ttl_secs` (5) and
  `wire_addr`; `principals`, `sign_in`, `fingerprint`, `remote_journal`;
  `Door` builds the server from `plugins::admin::configured` and runs each
  request of the backoffice binary inside `with_cookies`.
- `auth-screens`: the sign-in page takes `?next=<a path on this host>`.
- Tests: `tests/wire.rs` (the stolen secret, another member's scope, an
  unscoped call on a scoped admin, a v1 client, the fingerprint, the card
  cache and its TTL of 0 and "Log out", the journal match and author,
  `wire_addr`), `tests/identity.rs` (Postgres, forced RLS: the same attack
  reads no row; each call and a held transaction run as the session's
  identity), a `panel_wire` test per new contract, the docker module's
  tests (both binaries; six YAML documents parsed).

Choices the code made:

1. **How the session reaches the client.** The admin hands its data
   source a principal, not a request. So the backoffice binary's server
   wrap runs each request inside `wire::with_cookies(cookie_header, ..)`,
   a value of that request's task, and the client sends the value of the
   cookie `Welcome::sign_in` names. `WireClient::with_session` pins one
   for a tool or a test. No process-wide state.
2. **The envelope carries no `Caller`.** The tab is the operation's
   model and the level the operation's, so the server derives both and
   the caller cannot name them.
3. **Which scopes the server accepts (S8).** The admin reads under more
   rules than S8 lists. Per operation, the server compiles: `list` for a
   count and a list; `list` or `view` for a fetch of many; for a fetch,
   the `list`, `view`, `update` or `delete` gate, or the `view`, `update`
   or `delete` admission of the call's key; for an update or a delete,
   the admission of the call's key. An insert passes only when the create
   rule admits every row. Any other scope is `Refused` with the `help:`
   line of S8.
4. **The admission holds no key.** `brocanth-policy` keeps the key out of
   the admission's condition and adds it in the guarded select. So "the
   admission of key B on key A" is the same condition, run with the
   call's own key A: harmless. What the server refuses is another rule's
   or another member's condition, and the test checks that.
5. **`Begin` needs a member of staff.** A session that names nobody opens
   no transaction, so it holds no connection.
6. **The server's configuration.** The admin's `configured` became
   `pub(crate)`; the wire builds it a second time and fills its cells
   from the application's context, so the server holds the admin's rules,
   user label and journal. `before_wire` maps the new admin file to the
   old one: `brocanth add` rewrites an unedited file, and prints the
   lines for an edited one.
7. **`next` (S11).** `auth-screens` accepted no `next`. The sign-in form
   posts to a fixed path, so the page keeps `next` in a short cookie
   (`auth_next`, 15 minutes, `Path=/account`), and a successful sign-in
   lands there once. Only a path on this host passes (`local_path`, and
   no character a cookie cannot hold).
8. **The journal (S10).** `AdminConfig::journal_through` replaces the
   journal at build, whatever the other modules installed. The server
   remembers each write it served for 60 seconds (at most 4 096) and
   matches subject, model, key and kind. One write, one entry.
9. **The caches (S6).** Both ends key by SHA-256 and keep at most 4 096
   entries. The server also keeps a "nobody", for the same time.
10. **The seam (S13).** It exists with `admin-model` only: without it the
    source is an empty fixture, as before. The admin's `Later` falls back
    to `source(None)`, the unconnected models, and its generated tests
    pass. For an edited admin file with no `source`, `brocanth add
    backoffice` keeps the W9 copy and prints a `help:` line.
11. **Panel views (S9).** `settings` sends the screen's own context,
    already redacted. `api` sends the views the two screens show, with
    each schema named, not printed; the backoffice keeps the list after
    its first read. `realtime` names the replica with `$HOSTNAME`.
    `accounts` holds a page to 100 rows; a session shows the first 12
    characters of its id.
12. **`wire_addr` (S17).** `Door` opens the listener in
    `side_listeners`, after the plugins start, and closes it in
    `before_stop`, after the observer's drain delay. The listener holds
    the wire, not the application. Reason: a listener that held the
    application kept `App::shutdown` from running, and a SIGTERM ended
    with exit 1. A bad address or a taken port stops the start with a
    `help:` line.
    **The drain (2026-12-05).** `before_stop` closes the wire's listener
    and then waits (`WireListener::drain`) until each wire call in flight
    has answered, before the public listener closes and before the
    plugins stop. Reason: a wire call reads through the plugins' handles
    (the pool, the sessions). Before, the stop only closed the listener,
    and a call still in flight could meet a pool that had closed under
    it. The wait is bounded by `[server] shutdown_grace_secs`
    (`plugins::shutdown_grace`), the budget the rest of the stop already
    counts against: a call past it is cut off, the stop logs a warning
    with a `help:` line, and it goes on. Reason for this bound and not a
    new setting: `serve` measures the whole stop against the grace period
    from the signal, so a second budget could only be shorter, and an
    orchestrator kills the process at the end of the grace anyway. The
    cost: the public listener closes after the wire drain, so it accepts
    a little longer. Tests: `a_slow_wire_call_answers_before_the_drain_returns`
    and `a_wire_call_past_the_budget_is_cut_off_with_help` in
    `crates/brocanth-backoffice/tests/wire.rs`.
13. **The manifest (S16).** The application's container runs `serve` with
    the four flags; the secret is mounted with `subPath`, so a rotation
    needs a restart. The Ingress host is `<name>.example.com` and the
    admin's path is `/admin`, the default `mount_at`; the comment says to
    keep them the same.

### 8.9 Phase 4, revised

Status: built (2026-11-30): steps 1 to 7 of §8.9.8. §8.9.11 records the
choices the code made. The owner took every recommended answer in
§8.9.10 (2026-11-30); answers 4 and 5 run on the laptop, not in remote
CI.

The text below is the design as the owner accepted it. File:line
references are to `f65d431e`. "The generated project" is a
`backoffice` project with `superuser`, `admin-model`, `rls`, `flags` and
`openapi`, generated with the CLI of that commit.

The builder of phases 1 to 6 stopped at phase 4: the facade of S3 does not
fit the code. Four points block it. This section gives options for each,
recommends one, and checks that the four fit together.

#### 8.9.1 Two ways to build the binary

The admin's file names more than §8.3 S3 lists. In the generated project
it names `crate::pages::{Ctx, Handler, Response}`
(`crates/brocanth-admin/src/scaffold.rs:1189`), `crate::plugins::admin_panels`
(`:593`), `crate::plugins::superuser::staff` (`:1331`),
`crate::plugins::rls::staff` (`:942`), `crate::modules::admin::MODULE`, and
`brocanth_model::Orm` through `ctx.provided` (`:895`). Its `models.rs`
names the project's entities, and a developer's `resource(..)` line names
the project's policy types. That set grows with each edit a developer
makes.

- **A. A facade.** The binary compiles the admin's files against a
  generated `pages` and `plugins` of its own (S3 as written). Each name
  above needs a facade item.
- **B. Compile everything, run nothing.** The binary compiles the
  application's modules, as the linked binary does today
  (`crates/brocanth-backoffice/src/scaffold.rs:205`, `APP_MODS`). It does
  not call `register!`, does not build the page table, and fills each
  request's context by hand. No plugin runs, so no plugin opens a pool.

B is the base of the recommendations below. Reason: the admin's file and
everything it names compile unchanged, from one copy, and no list of names
must follow the developer's edits. The cost is in 8.9.6, question 1.

#### 8.9.2 Point 1: `pages::Ctx` holds `Context<plugins::Installed>`

`Ctx::provided` compiles only when `plugins::Installed: Has<T, I>`
(`crates/brocanth-cli/src/commands/create.rs:3721`), and reads the value
with `try_get` (`:3729`), which answers `None` for an item nobody
inserted (`crates/brocanth/src/plugin_context.rs:221`).
`ContextBuilder::build::<E>()` is public
(`crates/brocanth/src/plugin_context.rs:185`).

| Option | Goldens | `add`/`remove` | Compile time | One copy |
|---|---|---|---|---|
| 1a. A facade `pages` in the binary: a copy of the `Ctx` template, with a `provided` that compiles for any `T` (a local marker with a blanket `Has<T, Here>`) | one new file, new shape only | rewrite the facade with the module list | the second binary compiles less of the crate | no: the facade copies `Ctx`; a developer's admin line that calls a `Ctx` method the facade lacks (`ctx.db()`) fails the build |
| 1b. The admin's file is generic over a context trait of `brocanth-admin` | every admin golden (4 CLI, 4 backoffice); a legacy pair in `before_*` | rewrite every unedited admin file; an edited one gets a `help:` line | none | yes, but every developer's admin file changes |
| 1c. **The binary compiles the real `pages` module and builds each request's `Context<plugins::Installed>` with `ContextBuilder::build`** | none outside the new shape | none | as the linked binary today | yes |

**Recommended: 1c.** Reason: `provided` already answers `None` for an
item that no plugin wrote, so a context that the binary fills by hand is
a valid context. The real `Ctx`, `Handler` and `Response` compile, and so
does every method a developer calls. The binary's dispatch is the
template's `dispatch` (`create.rs:2624`) without the middleware stack and
with the context built by hand.

Trade-off: an admin line that reads application state compiles in the
binary and fails when it runs. `ctx.db()` panics with its `help:` line
(`crates/brocanth-db/src/scaffold.rs:218-224`), and the handler's panic net
turns it into a 500. Under 1a it fails the build. S3 already says that
such a line cannot move; 1c moves the failure from the build to the shape
test of 8.9.5.

#### 8.9.3 Point 2: `Chosen(Arc<Settings>)` has a private field

`Chosen` is the admin's context item (`scaffold.rs:1106`).
`AdminSettings` puts it on the context in `provide` (`:1133`). `Settings`
has public fields and derives `Deserialize`.

| Option | Goldens | `add`/`remove` | Compile time | One copy |
|---|---|---|---|---|
| 2a. Make the field `pub(crate)` or add `Chosen::new` | every admin golden; one more legacy pair in `before_wire` | rewrite an unedited admin file; `help:` for an edited one | none | yes |
| 2b. **The binary calls the admin's own plugin: `AdminSettings::new(settings).provide(&mut builder)`** | none | none | none | yes |
| 2c. The binary registers `AdminSettings` in a small chain of its own | none | none | none | yes, but `configure` runs the admin's check at start (`scaffold.rs:1126-1131`), and in the binary that check opens the wire: a down application stops the start, against S18 |

**Recommended: 2b.** Reason: `Plugin::new` and `Plugin::provide` are
public trait methods (`crates/brocanth/src/plugin_api.rs:399`, `:489`), so
the admin's plugin writes its own item and the admin's file does not
change. The binary reads `[admin]` with the real `admin_settings` (point
3) once at start and keeps the plugin value.

#### 8.9.4 Point 3: the settings loader lives in `src/plugins/mod.rs`

`layers()` names only `SETTINGS`, the module files and `app::APP`
(`create.rs:6009`, `:6044`). `defaults()` and the typed `<section>_settings`
name every plugin's `Settings` type (`create.rs:5331`, `:5408`). `given()`
and `flag_names()` are public (`create.rs:5925`, `:5866`).

| Option | Goldens | `add`/`remove` | Compile time | One copy |
|---|---|---|---|---|
| 3a. **The binary calls the real loader (it compiles `plugins/mod.rs` under B) and reads only `admin_settings`, `backoffice_settings`, `csrf_settings`, `shutdown_grace` and `max_body`. Its own `--help` lists only the flags of those sections. It refuses a flag or a variable of any other section, and a secret of any other section from any layer** | none outside the new shape | none | none | yes |
| 3b. Generate a second, filtered loader into the binary (`flags_rs` over the binary's sections) | one new file | rewrite it with the module list | small | no: two loaders from one generator; a layering fix must land in both outputs |
| 3c. Split the loader out of `plugins/mod.rs` into a file that names no plugin type | all 32 CLI goldens with a `plugins/mod.rs` | rewrite both files | none | yes |
| 3d. Move the loader into `brocanth-config` as data (`SETTINGS` in, `Layers` out) | all 32 | rewrite | none | yes, and the generated code shrinks; a refactor of its own, outside phase 4 |

**Recommended: 3a.** Reason: under B the loader compiles as it is, with
the same layering. The refusal keeps S2's "no database URL" true even when
an operator passes the application's flags to both containers.

3b is the right answer if the owner keeps the facade (A). 3d is a good
change for later; it does not block phase 4.

#### 8.9.5 Point 4: the panel list names plugin types

`admin_panels` is generated (`create.rs:4842`). A tab's line reads a plugin
item through a late cell, such as `crate::plugins::openapi::Rendered`. A
tab that crosses the wire takes its remote form when the admin is built
(`Panel::remote`, `crates/brocanth-admin/src/panel.rs:108-114`;
`AdminConfig::panels_through`, `crates/brocanth-admin/src/config.rs:931`).
The remote form does not read the cell. It keeps the arguments, such as the
flags' declared list (`crates/brocanth-flags/src/admin.rs:336-341`).

| Option | Goldens | `add`/`remove` | Compile time | One copy |
|---|---|---|---|---|
| 4a. **No copy. Under B the real `admin_panels` compiles. No plugin runs, so each cell stays empty, and `panels_through` swaps each tab for its remote form. With `backoffice-standalone`, the backoffice line of `admin_panels` also asks for remote tabs only (new S20)** | the new shape only | the line follows the module list | none | yes |
| 4b. A second, remote-only block per module, in a new slot, written into the facade | none outside the new shape; 11 module blocks in 10 crates gain a second constant | rewrite the facade | small | no: two blocks per module; the flags block cannot reach `plugins::flags::ALL`, so the flags contract must carry the declared list |
| 4c. The panel list as data: `Hello` carries `(key, kind, label)` per tab; the binary builds each from a table of constructors | none | rewrite the table | small | yes, but `admin_panels` runs at route-table time, before `Hello` (S18), so the admin needs a late tab list; and the fingerprint's tab keys stop being a check |

**Recommended: 4a.** Reason: no line needs a second form, and the flags'
declared list compiles from the developer's own file.

New S20 answers question 3 of §8.7 in code: `AdminConfig::remote_tabs_only()`
drops each tab whose `remote` is `None`, and logs one line per tab with
`help: give the tab a data contract (Panel::serve and Panel::remote)`. The
generated backoffice line calls it only when the project has
`backoffice-standalone`. The application binary has no panel wire, so the
line does nothing there.

#### 8.9.6 Do the four fit together?

Yes. 1c, 2b, 3a and 4a all follow from B, and none edits the admin's file.
Each request in the binary:

1. The binary's door answers `/up` and `/readyz` (S18), and 503 on the
   mount until the last `Hello` passed.
2. It reads the session cookie that `Welcome::sign_in` names, and asks for
   the card (`WireClient::staff`, cached as S6 says). No card: the binary
   answers its own 403 page with the sign-in link (S11).
3. It runs the CSRF hook through a plugin app of one plugin,
   `brocanth_middleware::Csrf`.
4. It builds the context: `AdminSettings::provide` (2b) and
   `brocanth_auth::ResolvedStaff(Staff::from_parts(..))` (new S19), then
   `Ctx::new(..).with_plugins(builder.build())`.
5. It dispatches the route table that `plugins::admin::mount` filled,
   inside `wire::with_cookies`.

Two items are not in the four points:

- **The principal.** The admin's file asks `superuser::staff(ctx)`, which
  reads the auth store through `plugins::auth::Services`
  (`crates/brocanth-auth/src/scaffold/staff.rs:194-201`). In the binary
  that item is absent, so every request is anonymous. New S19: with
  `backoffice-standalone`, the superuser file declares
  `ProvidesContext<brocanth_auth::ResolvedStaff>`, writes nothing in the
  application, and `staff` returns that item first when it is there. Only
  the binary writes it, after the application resolved the session over
  the signed wire. A test asserts that the application's context never
  holds it.
- **`Staff::from_card` and a store-free feature (S4, S12).** `Staff` has
  private fields (`crates/brocanth-auth/src/staff.rs:61-66`), so
  `brocanth-auth` gains `Staff::from_parts(account, superuser, roles,
  permissions)` under `runtime`. It cannot take a `StaffCard`:
  `brocanth-auth` does not depend on `brocanth-backoffice`. The binary maps
  the card (`created_at` is the epoch: the card carries no date). The
  store-free feature goes. Cargo unifies features per package, and the
  binary shares the package, so `postgres` (`brocanth-auth/Cargo.toml:247`)
  is on for it anyway. The same holds for the panel crates of S2: a test
  that builds each `admin` feature alone proves nothing for this binary.

One more change in `brocanth-backoffice`: `WireClient::hello` keeps its
first answer for the process, a failure too (`wire/client.rs:278-312`).
S18 needs a retry, so the client keeps only a passing `Hello`.

#### 8.9.7 Changed decisions

| | Was | Now | Reason |
|---|---|---|---|
| S2 | The binary links the admin, the wire client, the admin's files and each panel crate's `admin` feature without its backend. | The binary compiles the application's modules as the linked one does, registers no plugin, opens no pool, and refuses a setting of another section (3a). | Features unify per package, so a backend compiles anyway; the owner's property is operational (§8.3 S2). |
| S3 | The admin's files compile against a generated facade. | No facade: the real `pages`, the real `admin_panels`, and a context filled by hand (1c, 2b, 4a). | The names the admin's file reaches include the developer's code; one copy cannot drift. |
| S4 | `Staff::from_card`. | `Staff::from_parts` in `brocanth-auth`; the binary maps the card. | `brocanth-auth` does not depend on `brocanth-backoffice`. |
| S11 | The binary adds a sign-in link to the admin's 403 page; "Log out" drops the card and posts to `logout_path`. | The binary answers a request with no card with a 403 page of its own, with the link, before the admin. "Log out" waits (question 6). | The admin's 403 page has no slot for a link, and the admin has no log-out link. |
| S12 | The binary does not link the runtime of `auth`; a store-free feature. | The binary holds no auth secret and calls no auth store. No store-free feature. | One package, unified features (8.9.6). |
| S18 | `/readyz` follows the last `Hello`. | Also: the client retries a failed `Hello`, and the mount answers 503 until one passed. | The client keeps a failed `Hello` forever, and the admin keeps its first build. |
| S19 | (new) | With `backoffice-standalone`, `superuser::staff` returns `ResolvedStaff` first; only the binary writes it. | The admin's file reads its principal there, and must not change. |
| S20 | (new) | With `backoffice-standalone`, `admin_panels` calls `remote_tabs_only()`. | Question 3 of §8.7, as the owner answered it. |

#### 8.9.8 Steps

Each step ends with the workspace gate green. A step that touches a shape
builds it with `BROCANTH_BUILD=1`. All seven are built (2026-11-30);
steps 3 and 4 went in one commit, because the generated test is in the
file step 3 writes.

| Step | Work | Ends with | Hours |
|---|---|---|---|
| 1 | `Staff::from_parts`, `ResolvedStaff` (auth); `Hello` retried (backoffice); `AdminConfig::remote_tabs_only` (admin) | unit tests per item | 4 |
| 2 | `brocanth_backoffice::standalone`: the door (probes, the `Hello` loop every 5 s, 503 before ready, the cookie and the card, the 403 page, `with_cookies`), the settings refusal of 3a | `tests/standalone.rs` on a real socket against a `WireServer` | 6 |
| 3 | The `backoffice-standalone` module: the standalone `src/bin/backoffice.rs` (`APP_MODS`, the CSRF app, the table from `plugins::admin::mount`, the context of 8.9.6, serve and drain on SIGTERM); S19 in the superuser file; S20 in the backoffice line; `AGENTS.md` | golden `backoffice-standalone.txt`; the shape builds; the 4 backoffice goldens and the 32 CLI goldens do not change | 7 |
| 4 | The generated test of the shape (8.9.9) | it passes in the built shape, without and with a database | 4 |
| 5 | `brocanth add backoffice-standalone` on a `backoffice` project and `remove`: the binary changes form; an unedited superuser file is rewritten, an edited one gets the lines in a `help:` | CLI tests | 2 |
| 6 | The live run and the image test (8.9.9), as a mise task | both run green on a laptop | 5 |
| 7 | Docs: §8.8 row 4, ADR 16 status, the module page | | 2 |
| | **Total** | | **30** |

The first estimate was 20 hours. The difference: the door's readiness and
403 page in a crate of their own (step 2), the superuser change (S19), the
`add`/`remove` path (step 5), and the live and image tests (step 6),
which §8.6 did not cost.

Step 3 starts with a spike: the binary skeleton in the `backoffice-staff`
shape, built. It proves 1c and 2b before the rest is written. If it fails,
stop and come back to the owner with A.

#### 8.9.9 Test plan

- **`brocanth-backoffice` (`tests/standalone.rs`, a real socket).**
  `/up` answers 200 at once. `/readyz` and the mount answer 503 while the
  application is down, and 200 within 5 s after it starts. A request with
  no session cookie gets 403 and a link to `<login_path>?next=<path>`. A
  card is asked once per TTL. A flag of `[db]` stops the start with a
  `help:` line.
- **The shape `backoffice-standalone`** (`config`, `commands`, `db`,
  `model`, `auth`, `auth-screens` and what it needs, `superuser`, `roles`,
  `admin`, `admin-model`, `policy`, `rls`, `flags`, `openapi`,
  `observability-health`, `docker-kubernetes`, `backoffice`,
  `backoffice-standalone`): golden, rustfmt, built with
  `BROCANTH_BUILD=1`.
- **Its generated test, in one process.** The application from
  `app::build()` serves the wire on a socket; the binary's handler runs
  beside it. Without a database, the principals are a closure, as in the
  S14 test: the 403 page and its link for no cookie; the admin index (200)
  and each tab through the wire for a session, each one counted as a wire
  call; a POST with no CSRF token refused; the application's context never
  holds `ResolvedStaff`. With `BROCANTH_TEST_DATABASE_URL`, in a schema of
  its own: sign up and sign in on the application, make the account a
  superuser, follow the link of the 403 page, read the index and the roles
  tab through the binary.
- **The live run** (`mise run standalone`, an opt-in local task, like
  `embedded`; not part of the everyday gates). Generate the shape into `target/generated`, build both
  binaries, migrate against the Postgres service, make a superuser. Start
  the application with `--backoffice.wire=true`,
  `--backoffice.embedded=false`, `--backoffice.wire_addr=127.0.0.1:3002`
  and the secret file; start the binary with
  `--backoffice.data_url=http://127.0.0.1:3002`, with no database variable
  in its environment. Check: `/readyz` 200; `/admin` with no cookie 403
  with the link; sign in on the application (the CSRF cookie, then the
  form); `/admin` with that cookie 200; stop the application: the binary's
  `/readyz` 503 within 10 s and `/up` 200; start it again: ready again.
  `backoffice --settings` prints no `[db]` key.
- **The image.** The known limit: a project generated for a build has
  absolute `path` dependencies on this checkout
  (`crates/brocanth-cli/src/commands/create.rs:2016-2026`), outside the
  Docker build context. The test works around it without a CLI change:
  copy `git archive HEAD` into the generated project as
  `vendor/brocanth` (the generated `.dockerignore` does not exclude it),
  rewrite the checkout's path in `Cargo.toml` to `vendor/brocanth`, then
  `docker build`. Run two containers from the image (the second with
  `/app/backoffice`) and Postgres, and run the checks of the live run with
  `curl`. Nightly and on demand: the build downloads the pinned base images
  and the git dependencies. The goldens of phase 6 still check the
  Dockerfile and the manifest on each pull request.

#### 8.9.10 Questions answered by the owner

The owner accepted each recommended answer (2026-11-30). For 4 and 5
the owner's rule applies: verification runs on the laptop, so both
tests are the opt-in local task `mise run standalone`, run before a
merge that touches the binary, not nightly remote jobs.

1. **B (compile everything, run nothing) over A (a facade)?**
   Recommended: B. Trade-off: an admin line that reads application state
   (`ctx.db()`, a plugin's item) builds and then fails when it runs, with
   a 500 and its `help:` line, where A fails the build. The second binary
   compiles as much as the linked one does today. In return, nothing is
   copied and no admin file changes.
2. **S19 only with `backoffice-standalone`, or in every superuser file?**
   Recommended: only with it. Trade-off: two forms of the superuser file
   to test, and `add`/`remove` rewrite it. Always would change every
   golden with `superuser` and put an unused item in every application.
3. **A setting of another section in a shared config file: refuse or
   ignore?** Recommended: refuse a secret of another section from any
   layer, and a flag or variable of another section; ignore a plain value
   of another section in a config file. Trade-off: one image ships one
   `config/`, so a strict rule would make every config file split in two.
   A `[db]` URL in a file still stops the binary.
4. **Where does the image test run?** Answer: in `mise run standalone`,
   on the laptop, before a merge that touches the binary or the image.
   Trade-off: it is not in the everyday gates, because it costs a full
   image build.
5. **Where does the live run run?** Answer: in `mise run standalone`,
   with the image test. Trade-off as in 4; the in-process generated test
   covers the same paths without the processes.
6. **"Log out" in the binary (S11 step 3)?** Recommended: later. The
   admin has no log-out link today, so nothing calls it. Building one costs
   about 2 hours: a link in the admin's header, the card dropped, a post to
   `logout_path`.
7. **Still open from phase 1: the database half of the S14 test.** A shape
   lists no model. Recommended: leave it to a project test over
   `wire_source`; the standalone shape's database test reads the roles tab
   instead, which needs no model.

#### 8.9.11 Built (2026-11-30)

What exists:

- `brocanth-auth`: `Staff::from_parts`, `ResolvedStaff` (S4, S19).
- `brocanth-admin`: `AdminConfig::remote_tabs_only` (S20).
- `brocanth-backoffice`: `WireClient::{hello_again, has_welcome}`, and a
  client that keeps only a passing `Hello` (S18); `standalone` (feature
  `standalone`): `Door`, `refuse_foreign`, `foreign_flag`, `reads`,
  `sign_in_link`, `building`, `building_client`, `OWN_SECTIONS`.
- `brocanth-config`: `Layers::only`, so `--settings` prints the binary's
  sections and no other.
- The module `backoffice-standalone`, part of `backoffice` and off. It
  writes `src/plugins/backoffice_standalone/mod.rs`; with it, `backoffice`
  writes the standalone `src/bin/backoffice.rs`, `superuser` writes S19,
  and `docker-kubernetes` gives the backoffice's container no
  observability variable. `brocanth add` and `remove` change the binary's
  form; an edited superuser file keeps its edit, and the lines are
  printed.
- Tests: `tests/standalone.rs` (the door on a real socket), the shape
  `backoffice-standalone` and its generated test, the add and remove
  round trip, `mise run standalone` (the live run and the image).

Choices the code made:

1. **Where the binary's code lives.** In
   `src/plugins/backoffice_standalone/mod.rs`, a plugin file the
   developer owns, and not in `src/bin/backoffice.rs`. The binary has
   `test = false`, so a test reaches the handler only from the
   application's crate. The binary is its `mod` lines and `main`.
2. **One client of the wire.** `plugins::backoffice::wire_client` picks a
   client by the binary's name at compile time, so a test in the
   application's crate could not put the admin on the wire. The binary
   builds the admin's route table inside `standalone::building(client,
   ..)`, and the standalone lines of `plugins::admin_panels` (an owned
   file) put the rows, the tabs and the journal on that client. The door
   and the admin share one `Hello` and one card cache. The backoffice's
   plugin file does not change.
3. **`remote_tabs_only` is applied at build.** The admin drops the tabs
   in `Admin::try_new`, as it applies `panels_through`; the configuration
   keeps them, so the fingerprint of S7 is the same in both binaries. The
   line is logged when the admin is first built, at the first request
   after the binary is ready.
4. **What it needs.** `superuser` (S1) and `middleware-csrf`: the binary
   runs the CSRF hook, which reads `[csrf]`.
5. **The settings refusal (3a).** It reads where the merged value came
   from (`Config::provenance`): a flag or a variable of another section
   stops the start, and so does a secret of another section from any
   layer. The binary's own `--help` lists its sections only; a flag of
   another section on its command line is refused before the loader runs.
   `--settings` prints no defaults: the generated `defaults()` is private
   to `src/plugins/mod.rs`.
6. **The door.** `Hello` goes every 5 s for as long as the binary runs,
   not only until it passes, so `/readyz` follows a stopped application.
   A wire failure on one request is a 503 with the error's `help:` line.
   The 403 page has `cache-control: no-store`; `next` carries the path and
   the query, percent-encoded.
7. **The serve loop.** The binary's own: it binds `[backoffice] addr`,
   stops accepting on SIGTERM or SIGINT, and waits `[server]
   shutdown_grace_secs` for open requests. There is no plugin to stop.
8. **The manifest.** With `backoffice-standalone`, the backoffice's
   container has no `<APP>_OBSERVABILITY__` variable: the binary answers
   its probes itself, and refuses a variable of a section it does not
   read.
9. **Goldens.** Every golden that holds an `AGENTS.md` changes by one
   word: the brief lists every absent module, and `backoffice-standalone`
   is one more. Nothing else in the 4 backoffice goldens and the 32 CLI
   goldens changes. `everything` leaves the module out, as it leaves out
   `storage-index`.
10. **The generated test.** Without a database, the application's half
    serves the wire with no plugin's handle on the context, so each tab
    answers at once and that answer crosses. With
    `BROCANTH_TEST_DATABASE_URL`, `app::build` would read `[db]` from the
    config file, so the test builds the auth services over a schema of its
    own, signs the superuser in through them, follows the 403 page's link
    on the application (200), and reads the index and the roles tab
    through the binary.
11. **The live run.** The backoffice runs from a directory with no config
    file and with only `PATH` and `HOME` in its environment; the
    application runs in the development environment. Past §8.9.9, it also
    reads the roles, flags and api tabs through the backoffice, and checks
    that a `[db]` flag stops the backoffice with a `help:` line.
12. **The image test.** One change from §8.9.9, in the test's copy of the
    project and none in the CLI: the workspace takes `zod` from a sibling
    checkout, so `zod` goes in too, at `vendor/zod`. The test builds the
    generated Dockerfile unchanged (added 2026-11-30; see 14). The application's
    container runs in the image's development environment, because in
    production its mail refuses the `log` transport and the test has no
    SMTP server; the backoffice's container keeps production.
13. **Development: an environment of the backoffice's own** (added
    2026-11-30). `config/development.toml` holds `[db] url`, and also
    `[mail] smtp_password`: answer 3 refuses both, so `mise run
    backoffice` failed in a new project. Now, with a config file:
    - `mise run backoffice` sets `<APP>_ENV=backoffice`. The binary reads
      `config/backoffice.toml`, which holds `[backoffice]` only: `addr`,
      `data_url` (the application of `mise run serve`) and a development
      `service_secret`.
    - The application's `config/development.toml` serves the wire:
      `wire = true` and the same secret. The plugin's defaults do not
      change, so a deploy still turns the wire on with a flag and a
      secret of its own.
    - Without `backoffice-standalone`, `wire` is written commented out
      (`# wire = false`, the default). A key that the two forms write with
      two values would stay as it was through `brocanth add` and `remove`,
      which never overwrite a key. `Setting::uncommented` writes an
      optional key, the secret, with its value.

    Reason: answer 3 stays as it is, and the binary never receives the
    database URL. The two other ways cost more. A development file without
    the URL moves the URL out of the file for every project with `db`,
    and `[mail] smtp_password = ""` is refused too. A binary that skips
    the shared file would lose the `[admin]` and `[csrf]` values that
    answer 3 lets one image's `config/` carry. `refuse_foreign`'s `help:`
    line already names "another <APP>_ENV". Tests: `tests/scaffold.rs` loads the two generated files as
    the binaries do; the generated test runs `Office::new` on
    `config/backoffice.toml`.

14. **The image of a project with path dependencies** (added
    2026-11-30, owner's decision 2026-12-02). The generated Dockerfile
    uses cargo-chef. Its recipe holds the project's workspace and no path
    dependency outside it, so `cargo chef cook` failed on a project whose
    brocanth crates are vendored in the context. Now the generator writes
    one of two forms:
    - With git or registry dependencies, the default: cargo-chef, as
      before. The header now says why a path dependency fails, and that
      `--brocanth-path` writes the other form.
    - With `brocanth create --brocanth-path` (`Project::path_dependencies`):
      no recipe. The builder copies the whole context and runs one `cargo
      build`, with cargo's registry and the target directory on BuildKit
      cache mounts, and copies the binaries out to `/out`. The header says
      to copy the checkout into the context and point the manifest there.
      `mise run standalone` builds this form unchanged.

    Reason (the owner's): a normal project keeps cargo-chef's cooked
    dependency layer, which the generated CI `image` job takes from its
    cache (`cache-from: type=gha`). A cache mount is not part of the image,
    so with mounts alone a CI runner that starts empty would compile every
    dependency on each run. Only a project built from a local checkout
    pays that cost, and it cannot use cargo-chef at all.

15. **The sign-in link in development** (added 2026-11-30). The 403 page
    linked to `/account/signin` on the backoffice's own port, so a browser
    had to sign in on port 3000 by hand. `[backoffice] app_url` is the
    origin where a browser reaches the application. Empty, the default,
    keeps the link a path on the same host (S11). `config/backoffice.toml`
    sets it to `http://127.0.0.1:3000`. The binary checks it at start:
    `http` or `https`, a host and a port, and no path, query, fragment or
    user. `next` stays a path, so the application's `local_path` check is
    unchanged. Since 2026-12-05 that path is the application's return
    path, which sends the browser back to the backoffice (17).

    Reason: the setting is the operator's, not the request's, so it opens
    no redirect. The wire's `data_url` cannot serve: in a deploy it is an
    internal address that no browser reaches. A link built from the
    request's `Host` would trust a header, and would still need the port.

16. **"Log out" in the binary** (answer 6, built 2026-11-30). As
    answer 6 describes it: a link in the admin's header, the card dropped,
    a post to `logout_path`.
    - `brocanth-admin`: `AdminConfig::log_out(action)` draws a "Log out"
      button in the user links block. It is a form that posts, because a
      sign-out is a POST. `stamped` puts the CSRF field in, as in every
      other form. No `log_out`, no button: the application binary draws
      none.
    - The binary's lines in `plugins::admin_panels` set it to
      `standalone::log_out_path(mount_at)`, `<mount_at>/_logout`. The `_`
      keeps it apart from a model's or a tab's key.
    - The door answers a POST there before the member of staff is looked
      up: `WireClient::forget` drops the card, and a 307 sends the browser
      to `logout_path`, at `app_url` when it is set (15). A 307 keeps the
      method and the body, so the browser posts the same form, with its
      CSRF field, and the application checks it against the shared CSRF
      cookie, revokes the session and clears its cookie.

    Reason: the binary holds no session store, so only the application can
    end a session. The door does not check the CSRF field itself: a forged
    post only drops a cached card, and the application refuses the
    sign-out. A page of the binary's own that holds a second form costs a
    click and a page. Not done: the application's half of the wire keeps
    a resolved session for `staff_ttl_secs` too. The cleared cookie means
    the browser no longer sends it, so only a copied cookie reaches the
    admin in that time, which S6 already accepts.

17. **Back to the backoffice after a sign-in** (2026-12-05). With
    `app_url` (15), the sign-in landed on the application, not on the
    backoffice's port. Now the 403 page's `next` is the application's
    return path, `<mount_at>/_return?to=<the page asked for>`
    (`Gate::return_path`, `standalone::sign_in_link_back`). `next` stays a
    path on the application's host, so `auth-screens` keeps its
    `next_path` check unchanged. After the sign-in the browser asks the
    application for the return path, and `Door` answers it before the
    gate: a `303` to `[backoffice] office_url` followed by `to`
    (`Gate::return_location`).
    - **The check.** `to` must be a path under the admin's mount: one `/`
      first, no `//` at the start, no `\`, no control character, no `..`
      step. Anything else, an absolute URL included, gets a `400` with a
      `help:` line and no `Location`. The origin is never read from the
      request: it is `office_url`, from the application's own
      configuration, checked as an origin at start (`check_origin`, with a
      `help:` line). Empty `office_url` sends the browser to `to` on the
      application's own host, as when one host serves both. **Reason:** an
      allowlist of one configured origin plus a path under the mount is
      the smallest surface that works; a `next` that took a whole URL would
      put the open-redirect check into `auth-screens`, which knows nothing
      of the backoffice.
    - **The setting is the application's, not the backoffice's.**
      `office_url` is read by the application binary;
      `backoffice-standalone` writes `http://127.0.0.1:3001`
      (`DEFAULT_ADDR`'s origin) into the application's development file,
      and the binary does not need it: it sends a path, and the
      application adds the origin. **Reason:** the party that redirects is
      the one that must own the allowlist.
    - **Tests:** `the_return_goes_to_a_page_of_the_backoffice_and_nowhere_else`
      (`gate.rs`), `the_link_back_names_the_return_and_the_page`
      (`standalone.rs`), `the_sign_in_link_reaches_the_application_at_its_url`
      (`tests/standalone.rs`), the generated
      `the_return_after_a_sign_in_reaches_the_backoffice_and_nowhere_else`,
      and `check_return` in `mise run standalone`, which follows the whole
      way: 403 page, sign-in page, sign-in, return, backoffice page.

Left open, for the owner:

- Nothing from phase 4.
