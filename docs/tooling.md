# Tooling: fixtures, the database shell, deploy checks, prefetch

Four small tools from gap G9 (`docs/framework-gaps.md`). Each one says what it
does, and what it does not do.

The last two sections are about the build itself: how to keep `target/`
small, and the two test suites (the module gate before a merge, the
integration suite after it).

## 1. Fixtures (Django D27)

A fixture is a JSON file of records under `fixtures/`. A record names a model
by its table name and sets columns by their database names:

```json
[
  { "model": "user", "fields": { "id": 1, "name": "Ada", "email": "ada@example.com" } },
  { "model": "post", "fields": { "id": 1, "user_id": 1, "title": "Hello",
                                 "slug": "hello", "status": "draft", "views": 0 } }
]
```

`brocanth_model::Fixtures` loads it. You register the entities a fixture may
write:

```rust
use brocanth_model::Fixtures;

let fixtures = Fixtures::new()
    .dir("fixtures")
    .model::<user::Entity>()
    .model::<post::Entity>();
fixtures.load("blog", &db).await?;
```

What it does:

- **It checks the whole file before it writes a row.** An unknown model, an
  unknown column, or a value that does not fit the field's Rust type is a
  problem with a file, a line, a column and a `help:` line. It reports every
  problem in the file, not only the first:

  ```text
  fixtures/blog.json:3:58: record 2 (`user`) has no column `emial`
    = help: did you mean `email`? The columns of `user` are: id, name, email
  ```

- **It writes through the model layer.** Each record becomes the entity's
  `ActiveModel` and goes through `insert`, so `before_save` and every
  `#[brocanth_model::validates]` rule run. Django and Rails skip the hooks for
  a fixture. brocanth does not: a seed that fails a validation is a seed that
  no form can edit.
- **One transaction per file.** If record 7 fails, records 1 to 6 do not stay.
  Records go in file order, so put a row after the rows it refers to.
- **On Postgres, it moves the sequence** of each table where a record set an
  integer key, so the next `INSERT` without a key does not collide.

`Fixtures::check(file, text)` runs the first half with no database. A CI step
can check every fixture file with it.

### In a test

`Harness::begin` gives a transaction that cannot commit. Load into it. The
fixture's transaction becomes a `SAVEPOINT`, and the rows go away at the end
of the test:

```rust
let harness = Harness::migrated::<Migrator>().await?;
let txn = harness.begin().await?;
fixtures.load("blog", &*txn).await?;
```

### From the command line

`brocanth fixtures load blog` gives `fixtures load blog` to the project's own
binary, as `brocanth` does for every command it does not define. The global
`brocanth` cannot know the entities of a project, so the command is in the
project. Put this in `src/commands/fixtures.rs` and add `pub mod fixtures;`
to `src/commands/mod.rs`:

```rust
use brocanth_command::{anyhow, clap, cmd, Command, Context};

/// Load a fixture from fixtures/<NAME>.json into the database
#[cmd]
#[derive(clap::Args)]
pub struct Fixtures {
    #[command(subcommand)]
    action: Action,
}

#[derive(clap::Subcommand)]
enum Action {
    /// Write every record in fixtures/<NAME>.json, in one transaction
    Load { name: String },
    /// Check fixtures/<NAME>.json against the models, with no database
    Check { name: String },
}

impl Command for Fixtures {
    fn run(self, ctx: &mut Context) -> anyhow::Result<()> {
        let set = brocanth_model::Fixtures::new()
            .dir(ctx.root().join("fixtures"))
            .model::<crate::models::user::Entity>();
        let config = brocanth_config::Loader::new(crate::app::APP).load()?;
        let url = config.section::<crate::plugins::model::Settings>("model")?.url;
        tokio::runtime::Runtime::new()?.block_on(async {
            match self.action {
                Action::Load { name } => {
                    let db = brocanth_model::sea_orm::Database::connect(url).await?;
                    let loaded = set.load(&name, &db).await?;
                    println!("{} rows from {name}", loaded.rows());
                }
                Action::Check { name } => {
                    let path = set.path_of(&name);
                    let text = std::fs::read_to_string(&path)?;
                    let records = set.check(&path.display().to_string(), &text)?;
                    println!("{records} records, all of them fit the models");
                }
            }
            Ok(())
        })
    }
}
```

The scaffold does not write this file yet. The model list is the project's,
and the scaffold has no entities to put in it.

Not done: `dumpdata`, and a JSON, array, `Decimal` or `Uuid` column. Those
types are behind SeaORM features that `brocanth-model` does not turn on, and
the error says so.

## 2. `dbshell` (Django D26)

A command of the generated project: the `db` module writes
`src/commands/dbshell.rs` when the project has `commands`. `brocanth
dbshell` hands it to the project's binary, like any project command. It
lives in the project because only the project knows how its configuration
is read; the `brocanth` CLI links no configuration loader.

```text
brocanth dbshell                      # the development database
brocanth dbshell --env production     # [db] url of config/production.toml
brocanth dbshell -- -c 'select 1'     # arguments after -- go to the client
brocanth dbshell --print              # print the command line, run nothing
```

It reads `[db] url` the way the server does (through the project's
`brocanth_config::Loader` with `config`, else `$<APP>_DB__URL`), so the files, `$<APP>_ENV` and `$<APP>_DB__URL` agree
with what the application sees. Then it replaces itself with the database's
own client:

| URL | Client | Notes |
|---|---|---|
| `postgres://` or `postgresql://` | `psql <url>` | The password goes in `PGPASSWORD`, not on the command line, where `ps` shows it |
| any other scheme | none | Refused with `dbshell/scheme`: brocanth supports Postgres only |

The alias is `dbconsole`, the Rails name.

### Why there is no `brocanth shell`

`rails console` and `manage.py shell` evaluate the application's own language
against its loaded classes. Rust has no interpreter, and the types of a
project exist only inside its compiled binary. A REPL such as `evcxr`
compiles each line as a new crate. It cannot see the private modules of a
project, it cannot hold the state of a running application, and it builds
the dependency tree again on the first line. A command named `shell` would
promise a thing it cannot do.

A console has two uses, and each one has an honest tool:

- **Look at the data**: `brocanth dbshell`.
- **Run application code one time**: a project command in
  `src/commands/<name>.rs`, run as `brocanth <name>`. The compiler checks it
  against the project, and it is a file, so you can review it and run it
  again.

## 3. `brocanth check --deploy` (Django D23)

Two halves. The `brocanth` CLI checks the modules: one the chosen ones
recommend and the project lacks. Then it runs the project's own `check`
command with the same arguments, which reads the configuration and
`src/`. That half needs `config` and `commands`.

```text
brocanth check                         # the checks for every environment
brocanth check --deploy                # plus the production checks, on `production`
brocanth check --deploy --env staging  # another environment
brocanth check --deploy --allow deploy/hsts --strict
```

The CLI half reads `brocanth.toml` as text. The project half loads the
configuration of one environment through the application's own loader and
reads `src/` as text. It builds the project, as every project command does,
and connects to nothing, so it runs in CI. Each finding has an id, a message, a
location when there is one, and a `help:` line:

```text
error[deploy/cookie-insecure]: `[auth] secure` is false, so the cookie also travels over plain HTTP
 --> config/production.toml:4
  = help: set `secure = true` under `[auth]` in config/production.toml, or $SHOP_AUTH__SECURE=true
```

| Id | Severity | When |
|---|---|---|
| `check/recommended` | warning | a module in the project recommends one it lacks (the CLI's half) |
| `check/module-version` | warning | the installed CLI writes a module, or the core, at another revision than `brocanth.toml` records, or no revision is recorded (the CLI's half); `help:` run `brocanth upgrade` to see what changed |
| `check/upgrade-pending` | warning | `brocanth.lock` holds a `[pending]` step an earlier `brocanth upgrade --apply` recorded and nobody marked done with `--done <module>@<rev>` (the CLI's half) |
| `deploy/development-only` | error | `--deploy` for production, and the project has a module for tests and development only, such as `cache-memory` or `jobs-memory` (the CLI's half) |
| `deploy/rate-limit` | warning | `--deploy`, and a module serves POSTs a caller without a session can send that hash a password, check a code or send a mail (`auth-screens`, `auth-otp`: their `sign_in_posts` and `costly_posts` exports), with no `middleware-rate-limit` (the CLI's half) |
| `check/db-url` | error | `[db] url` is not a `postgres://` or `postgresql://` URL (every environment) |
| `deploy/env` | warning | `--deploy` reads `development` or `test` |
| `deploy/no-config` | warning | no file and no variable configures the environment |
| `deploy/cookie-insecure` | error | `[sessions] secure` or `[auth] secure` is `false` |
| `deploy/cookie-prefix` | warning | `[auth] cookie_name` has no `__Host-` prefix |
| `deploy/signing-key` | error | the variable that `[auth] signing_key_env` names is unset, or shorter than 32 bytes |
| `deploy/default-secret` | error | `[storage] secret` is the scaffold's development string, or shorter than 32 characters |
| `deploy/secret-in-file` | warning | a key named like a secret has its value in a file (the value is never printed) |
| `deploy/debug-logging` | warning | `[logging] level` is `debug` or `trace` |
| `deploy/migrate` | warning | a module's `migrate` is true, or unset where it defaults to true |
| `deploy/metrics-public` | warning | `/metrics` is on the main listener with no token |
| `deploy/drain-delay` | warning | `/readyz` is on and `drain_delay_secs` is 0 |
| `deploy/storage-redirect-http` | warning | `[storage_routes] downloads` is `redirect` and `[storage] endpoint` is `http://`, so the signed URL travels in clear text |
| `deploy/storage-signed-ttl` | warning | `[storage_routes] downloads` is `redirect` and `signed_ttl` is above 3600 seconds |
| `deploy/storage-sibling-domain` | warning | `[storage_routes] downloads` is `redirect` and `[storage] endpoint` shares its registrable domain with the site's own address (`[meta] base_url`, `[sitemap] base_url` or `[feed] site_url`) |
| `deploy/csrf-off` | error | the project has `sessions` or `auth`, and no `Csrf` hook is registered |
| `deploy/hooks-not-run` | error | a hook is registered, and nothing in `src/` serves through `brocanth_server::serve` or `Bridge` |
| `deploy/hsts` | warning | nothing in `src/` sets `Strict-Transport-Security` |
| `deploy/admin-unscoped` | error | `src/` calls `unscoped_rows_unsafe_for_development()` |

The exit code is 1 when an error remains. `--strict` makes a warning fail
too. `--allow <ID>` silences one finding, like Django's
`SILENCED_SYSTEM_CHECKS`. It is on the command line, where a reviewer sees
it.

Limits:

- **The source checks read text, not types.** A line comment is not code.
  Every other line that contains the name is. If this scan cannot see a
  registration, it reports it as absent. Look at the code, then use
  `--allow`.
- **A scaffolded project fails `deploy/csrf-off` today.** That is correct:
  the scaffold writes the CSRF registration as a comment, and that comment
  says the two changes that make it live.
- **brocanth has no security-headers hook.** `deploy/hsts` says so. Set the
  header at the TLS terminator and allow the finding, or write a
  `ResponseHook`.
- **It does not stop the application.** A plugin's `configure` can already
  refuse to start. This command is the earlier, offline half.

## 4. `dp-prefetch` (Astro A22)

`crates/brocanth-middleware/assets/dpprefetch.js`, published as
`brocanth_middleware::dp::PREFETCH`. Put it inline in a `<script>` or serve
it beside dp-swap. It needs neither dp-swap nor a server half.

```html
<a href="/posts/7" dp-prefetch>                 <!-- hover, the default -->
<a href="/posts/7" dp-prefetch="tap">           <!-- on the press -->
<nav dp-prefetch="viewport">...</nav>           <!-- when a link scrolls into view -->
<a href="/pricing" dp-prefetch="load">          <!-- when the page has loaded -->
<html dp-prefetch="hover">                      <!-- every link on the page -->
<a href="/logout" dp-prefetch="false">          <!-- never this one -->
```

| Astro | brocanth |
|---|---|
| `data-astro-prefetch` | `dp-prefetch`, inherited from the nearest ancestor, like `dp-target` |
| `prefetchAll` + `defaultStrategy` | `dp-prefetch="<strategy>"` on `<html>` |
| `hover`, `tap`, `viewport`, `load` | the same four. Hover waits 80 ms and includes keyboard focus. A hover link also prefetches on the press, because a touch screen has no hover |
| `prefetch(url)` | `dpprefetch.prefetch(url)` |

The rules:

- **GET links on this origin only.** An `<a href>` over http or https, on
  `location.origin`, with no `download` and no `dp-post`, `dp-put`,
  `dp-patch` or `dp-delete`. A link to this page with another `#hash` is
  skipped.
- **Save-Data is respected.** Nothing is prefetched when
  `navigator.connection.saveData` is on (that is where the `Save-Data`
  request header comes from) or the connection reports 2g.
- **One request per URL per page.** It is `<link rel="prefetch">` where the
  browser supports it, else a low-priority `fetch` with the page's cookies.
- **Links that dp-swap brings in are seen.** Viewport and load links are
  scanned again on `dp:afterSettle`.
- **It loads once.** A second copy on the page returns at once, through the
  same `window.__dp…` guard that `dpmutate.js` uses.

What it does not do: dp-swap sends `DP-Request`, and the server answers with
`Vary`. So a prefetched whole page does not answer a dp-swap partial
request. Prefetch helps a plain navigation, and a boosted link that falls
back to one.

Tests: JavaScript has no test harness here. `tests/prefetch.rs` checks the
script as text, runs `node --check` on it, and runs it in `node` over a stub
document for the link rules. Without `node`, the last two say SKIPPED on
stderr.

## Build cache and disk

### Where the bytes go (measured 2026-12-27)

Main's `target/` on the laptop, read-only, three days after a clean:

| Directory | Size | What |
|---|---|---|
| `target/debug` | 19 GB | 18 GB of it in `deps`: test binaries 6.9, `.rlib` 5.4, `.o` 4.9, `.rmeta` 1.8, proc-macro `.dylib` 0.6 |
| `target/generated` | 33 GB | the seed: `.rlib` 11.8, `.o` 9.5, test binaries 6.8, `.rmeta` 4.9, `.dylib` 2.3 |
| `target/tmp` | 5.4 GB | data that the embedded Postgres tests left behind |

- **Stale units.** `cargo test --workspace --no-run` read 5.0 of the
  19.5 GB in `deps`. 339 crates had more than one `.rlib`; the copies
  after the first were 7.0 GB. In the seed, 314 test binaries of
  `my_blog` were 7.0 GB.
- **Debug info, even at `line-tables-only`.** In the 60 largest `.rlib`
  files, DWARF was 45 % of the bytes (`__debug_str` alone 33 %), code and
  data 18 %, metadata 37 %. On macOS cargo also keeps each crate's `.o`
  files beside the `.rlib` (`split-debuginfo = "unpacked"`, the default):
  the debug map of a binary points into them.
- **Duplicate versions.** 62 crates in two or more versions (`syn` 1/2/3,
  `hashbrown` ×5, the RustCrypto 0.10/0.11 split). Only three are split
  inside the workspace (`sha2`, `getrandom`, `syn`), and each old version
  is also pulled by a dependency, so moving our crates frees nothing.

### The profile: no debug info for dependencies

`Cargo.toml` sets `[profile.dev] debug = "line-tables-only"` and
`[profile.dev.package."*"] debug = false`; `test` inherits both. The
workspace crates keep line tables, so a panic and a backtrace name
`file:line` in our code. A dependency's frame keeps its function name and
loses its line. A generated project is its own workspace and does not
see this profile: `scripts/generated.sh` builds those with no debug info
at all (`BROCANTH_BUILD_DEBUG=0`, see `mise run generated`).

Measured on `cargo test -p brocanth-admin --no-run` (199 packages), a
clean target without sccache, `CARGO_BUILD_JOBS=4`:

| | Target | `.o` | `.rlib` | Clean build | One-line change |
|---|---|---|---|---|---|
| line tables everywhere (before) | 576 MB | 145 MB | 202 MB | 2160 s (load 115) | 282 s (load 80) |
| no debug info for dependencies | 505 MB | 97 MB | 179 MB | 1071 s (load 80) | 294 s (load 70) |
| the same, `CARGO_INCREMENTAL=1` | 937 MB | 118 MB | 188 MB | 1084 s (load 80) | 185 s (load 80) |

The load is the 1-minute load average of a 12-core machine that other
builds shared; the times show the order of size, not a benchmark. That
crate has few heavy dependencies; on the whole workspace the cut is
larger. A dependency leaves no `.o` file at all once it has no debug
info.

The whole workspace, `cargo build --workspace` and `cargo test --workspace
--no-run` in one worktree, each time after `mise run clean-stale` removed
every other unit:

| | `target/debug` | dependency `.o` | DWARF in dependency `.rlib` |
|---|---|---|---|
| before | 11.0 GB | 1.7 GB (main's target) | 0.8 GB (main's target) |
| after | 9.0 GB | 0 | 0 |

After: test binaries 3.4 GB, `.rlib` 2.5, `.o` of the workspace crates
1.7, `.rmeta` 1.0. The first build after the change rebuilds every unit
(the profile is part of a unit's hash): 49 minutes for the build and 77
for the test binaries at a load of 70 with `CARGO_BUILD_JOBS=4`. Run
`mise run clean-stale` twice after it (mark, then sweep), or the old
copies stay.

Why it was taken: the bytes go, and an edit of our own code rebuilds the
same units as before, so a one-line change is not slower.

### The variables of the parent `mise.toml`

The laptop sets these in `~/Documents/Dev/rust/mise.toml` `[env]`, for
every Cargo project below it:

| Variable | Value | Why it was set |
|---|---|---|
| `RUSTC_WRAPPER` | `sccache` | one compile cache for every repository and worktree |
| `SCCACHE_CACHE_SIZE` | `30G` | |
| `CARGO_INCREMENTAL` | `0` | sccache cannot cache an incremental crate |
| `CARGO_PROFILE_DEV_DEBUG`, `CARGO_PROFILE_TEST_DEBUG` | `line-tables-only` | now also in `Cargo.toml`, so CI and other machines get it |

What the 2026-12-27 measurement says about sccache here:

- The cache was full: 30 GB in `~/Library/Caches/Mozilla.sccache`.
- In a worktree seeded with `cp -c` from main's target, 2 of 148
  compilations were cache hits (1.4 %). The dependencies are already in
  the clone, and a workspace crate misses because its path differs in
  each worktree.
- One `cargo build --workspace` under sccache hung for 58 minutes with
  four jobs waiting on rustc output and no rustc process left; without
  sccache the same build took 588 s.
- With sccache off, `CARGO_INCREMENTAL=1` would make a one-line change
  about a third faster (185 s against 294 s above), at the price of an
  incremental directory about as large as the rest of the target.

This is a choice for the machine, not for the repository, so it stays in
the parent file. The measurement favours removing `RUSTC_WRAPPER` and
`SCCACHE_CACHE_SIZE` (30 GB back), and turning incremental on only where
the disk allows it.

### Not taken

| Candidate | Why not |
|---|---|
| `split-debuginfo = "packed"` | runs `dsymutil` on every test binary at each link: slower, and the `.dSYM` holds the same bytes |
| `split-debuginfo = "off"` on macOS | the linker does not copy DWARF into a Mach-O binary, so backtraces lose `file:line` in our own code too |
| `debug = 0` for the workspace crates | loses `file:line` in backtraces of our code; the dependencies were most of the bytes |
| `opt-level` for heavy dependencies (`argon2`, `image`, `zstd`) | the tests already hash with `PasswordCost::insecure_for_tests()`; an `opt-level` change rebuilds those crates and their dependents with no measured test that waits on them |
| `codegen-units` | 256 is the dev default without incremental; fewer units make a crate build slower, more give nothing |
| `lld` instead of the default `ld` | not measured: the machine was too loaded to time a link. The Xcode linker (ld-prime) is already multi-threaded, and `RUSTFLAGS` for `rust-lld` would rebuild every unit and split the target from CI. Worth a timing on a quiet machine |
| a workspace-hack crate (`cargo-hakari`) | it unifies the features of every member, so `mise run scaffold` would no longer build a module crate with its scaffold side alone, which is the point of that gate; it also adds a crate to every manifest and to generated projects |
| `resolver.feature-unification = "workspace"` | still behind `-Zfeature-unification` in cargo 1.98 |
| removing duplicate versions | each old version is also pulled by a dependency (`sha2` 0.10 by `sqlx`, `jsonwebtoken`, `age`; `getrandom` 0.3 by `ahash`, `rand_core`), so nothing would leave the build |
| one target directory for the workspace and the generated projects | the generated runs need their own warm seed and its clones; one directory would make every workspace build wait on the generated builds' lock |

### Pinned versions of the generated projects

A generated project has no `Cargo.lock` of its own. Before 2026-12-27
each test build resolved the newest crates.io versions: a new `syn`
release during one run rebuilt every crate above it in every worker (one
clone grew 1.9 GB) and left the old versions in the seed. Two runs of the
same code could also build different crates.

Now each project that a test builds starts from the workspace's
`Cargo.lock` (`brocanth_scaffold::testing::pin`, called by
`testing::build` and by the golden shapes test):

1. It copies the first `Cargo.lock` above `CARGO_MANIFEST_DIR` into the
   project: this repository's, or a module crate's own elsewhere.
2. `cargo update --workspace --offline` keeps every locked version the
   project uses, drops the rest and adds the project's own package. It
   reads the registry index that the workspace's builds left on the
   machine; only when an entry is missing there does it go online.
3. A package in the project's lock that the workspace's lock does not hold
   fails the test, with its name, version and source. No version is
   picked in silence.
4. Every cargo step then runs with `--locked`.

A crate that only generated projects use must still be in the workspace's
lock. `qrcode` (written by `auth-mfa`) is the one such crate: it is a
dev-dependency of `brocanth-auth` for that reason only. A module that
writes a new crate (`Dep::version`) adds it the same way: to the
`[dev-dependencies]` of its crate, with the same requirement and features,
and commits the new `Cargo.lock`. The test says so when it is missing.

To move the generated projects to newer versions, update the workspace:
`cargo update` (or `cargo update -p <crate>`), and commit `Cargo.lock`.
The next generated run rebuilds what changed, once. `mise run
clean-stale` then deletes the old units from the seed.

Why the workspace's lock, and not a lockfile of their own: one file to
update, and the generated projects build the versions that the
workspace's tests and CI already passed with. The workspace's lock is
resolved with every feature of its members, so a feature that only a
generated project turns on finds its optional dependencies there (checked
on every golden shape: only `qrcode` was missing).

Measured on 2026-12-27, `CARGO_BUILD_JOBS=4`, third-party compilations
counted by a `RUSTC_WRAPPER` that logs each one:

| Run | Workers | Time | Third-party compilations | Seed |
|---|---|---|---|---|
| `-- shape`, first with the lock | 2 | 569 s | (not logged) | 6.5 → 9.0 GB |
| `-- shape` | 2 | 194 s | 75 in the seed, 155 in the clone | 9.0 → 9.2 GB |
| `-- shape` | 1 | 402 s | 155 | 9.2 → 9.8 GB |
| `-- shape` | 1 | 206 s | 0 | 9.8 → 9.8 GB |
| `-- brocanth-auth` | 1 | 502 s | 170 | 9.8 → 10.4 GB |
| `-- brocanth-auth` | 1 | 149 s | 0 | 10.4 → 10.4 GB |

Every compiled version was one of the lock. The first run moves the seed
to the lock's versions, once. The compilations after it are feature
variants, not versions: a unit that only a clone built is deleted with
the clone, so the next run builds it again wherever its project lands.
With the seed alone (one worker), the second run compiles no third-party
crate and the seed does not grow.

`brocanth create` still writes no `Cargo.lock`: a user's first build
resolves one, and the user commits it. The CLI cannot know which brocanth
commit the user's project builds (a git dependency on the default
branch), so a lock it wrote could hold versions that commit never used.

### Stale units: `mise run clean-stale`

Cargo never deletes a unit. A new feature set, a new `Cargo.lock` or a new
toolchain gives a unit a new hash, and the old copy stays. `mise run
clean-stale` deletes each unit of `target/debug` and of the generated seed
(`target/generated/debug`) that no cargo run read since the last call. It
then marks every unit again, and prints the size before and after. The
first call only marks. `-- --dry-run` lists the stale units and deletes
nothing.

How it knows what was read: cargo reads the fingerprint files of each unit
it considers, fresh or not. On APFS, a read sets the access time only when
it is older than the modification time (checked 2026-12-27; there is no
24-hour refresh, as Linux `relatime` has). So the mark sets the access
time of every fingerprint file to 2000-01-01, and a unit that keeps that
date was not read. A unit built after the mark is new and stays.
`scripts/generated.sh` copies the reads of its worker clones back to the
seed, so a unit that only a clone read stays too. `cargo-sweep` was not
taken: its age test reads the access time too, and that time does not
move on a second read on APFS.

Run it after `mise run ci`, or once a day: the window is the time between
two calls. Do not run it while cargo builds in the same target.

It also deletes the entries of `target/tmp` that did not change since the
mark: the test data that tests leave there.

Measured 2026-12-27 on a clone of main's target: after a `cargo build
--workspace` and a `cargo test --workspace --no-run`, it took
`target/debug` from 25.0 to 11.4 GB (2845 of 5018 units). The same two
commands then rebuilt nothing (874 and 1263 units fresh).

### Worktrees

The workspace takes `zod` from a path: `zod = { path = "../zod" }` in the
root `Cargo.toml`. A worktree in `.claude/worktrees/<name>/` resolves that
to `.claude/worktrees/zod`, which does not exist. Make the link once:

```sh
ln -s ../../../zod .claude/worktrees/zod
```

Every worktree in that directory then finds `zod`. Each worktree still has
its own `target/`. Seed it with a copy-on-write clone of main's:
`cp -c -R <main>/target/debug target/debug`. The dependencies are then
fresh, and only the workspace crates build: on 2026-12-27, 418 of 1263
units (20 minutes at a load of 80). Run `mise run clean-stale`
in the worktree after the first build, or delete its `target/` when the
work is done.

## Two suites: the module gate and the integration suite

### Why (2026-12-26 to 2026-12-28)

- `brocanth-cli` depends on every module crate (feature `scaffold`) for
  its registry, and every module crate takes `brocanth-cli` as a
  dev-dependency for its goldens. So a change to one module crate
  rebuilt the CLI, ran its tests again (about 350 in the binary, and the
  files of `crates/brocanth-cli/tests/`), and rebuilt the test binaries of
  every other module crate.
- Some outputs follow from the whole registry: `everything.txt` (every
  module), the `**Absent:**` line, the digest of `AGENTS.md` and the
  Cargo.toml receipt in every golden of every crate, the CLI's
  `revisions.toml`. Two branches that each blessed them conflicted on
  every merge. Most rebases were "take main's side, bless again, read the
  diff", and twice a golden in a crate the agent did not bless went stale
  on main.
- The laptop runs one test suite at a time (load 14 or less on 12 cores),
  and the agents queue for it. A smaller gate per change is the largest
  gain.

### Measured (2026-12-28)

On the laptop (12 cores), `CARGO_BUILD_JOBS=2`, sccache off
(`RUSTC_WRAPPER=`: a unit built for main elsewhere would be a cache
hit), each command in the test slot (4 test threads). Three other agents
built and tested at the same time: the 1-minute load was 7 to 12. The
times show the order of size; the comparisons ran back to back. The
change is a real one, a new public item in the crate's `lib.rs` (a
comment alone gave an identical library, and every dependent was a cache
hit or fresh).

A one-line change in `brocanth-robots`:

| What | Today: whole workspace | `-p brocanth-robots` |
|---|---|---|
| build of the test binaries | 143 s (1420 units, 220 s of unit time; the CLI 17 s of it) | 4 s |
| nextest | 353 s (4552 tests) | 3 s (26 tests) |
| doctests | 89 s | 1 s |
| bless, the CLI (`generator_writes docs_check`) | 22 s | - |
| bless, every `scaffold` binary | 51 s | - |
| total | 658 s | 8 s |

The share of brocanth-cli in the whole run: 351 of the 4552 tests and
270 of the 988 s of summed test time (27 %), 70 s of wall time alone
(`-p brocanth-cli`), and 17 s of the 220 s of compile. Its compile is
small: its library took 2.2 s. What a module change cost was the relink
of the 41 test binaries that take the CLI as a dev-dependency, and the
run of every test.

`mise run gate` on a branch with a one-line change in `brocanth-filters`
(load 7 to 9): the set was `brocanth-filters` and its golden neighbour
`brocanth-search`, no brocanth-cli, no other crate. fmt 0 s, clippy 6 s,
clippy `--all-features` 0 s, nextest 9 s (52 tests), doctests 1 s,
scaffold 6 s, database 7 s (the containers and 52 tests), generated
36 s (8 units on 2 workers): 65 s in all. Today's gate for a change of
the same kind (in `brocanth-robots`, above) was `mise run test` and the
two blesses, 658 s, before `mise run database` and the generated units of
every crate.

Per crate. "Cold" is the compile time of the crate's own units when
every workspace crate rebuilds (`cargo nextest run --workspace
--no-run --timings`, 201 s of wall time for 58 crates); "incremental" is
`cargo nextest run -p <crate> --no-run` after a one-line change in that
crate, and the run after it, for a sample; the tests and their summed
time are from the whole run (`target/nextest/ci/junit.xml`). Postgres
was not set, so the database tests skipped (`mise run database` runs
them).

| Crate | Cold compile of its units (s) | Incremental `-p` test build (s) | `-p` test run, wall (s) | Tests | Test time, summed (s) |
|---|---|---|---|---|---|
| brocanth-cli | 16.4 | 18 | 70 | 351 | 270.2 |
| brocanth-db | 7.8 | - | - | 141 | 163.6 |
| brocanth-auth | 25.3 | 22 | 29 | 360 | 80.8 |
| brocanth-db-backup | 10.2 | - | - | 98 | 90.6 |
| brocanth-storage | 16.0 | 15 | 18 | 270 | 62.3 |
| brocanth-backoffice | 13.5 | - | - | 79 | 26.7 |
| brocanth-admin | 17.3 | 15 | 15 | 180 | 17.4 |
| brocanth-middleware | 12.0 | - | - | 254 | 15.0 |
| brocanth-queue-conformance | (not rebuilt) | - | - | 4 | 25.4 |
| brocanth-jobs | 9.4 | - | - | 147 | 13.5 |
| brocanth-server | 16.6 | - | - | 108 | 6.2 |
| brocanth-cache | 7.6 | - | - | 99 | 13.4 |
| brocanth-rls | 13.9 | - | - | 116 | 6.9 |
| brocanth-policy-macros | 3.1 | - | - | 33 | 15.0 |
| brocanth-resource | 8.1 | - | - | 86 | 9.9 |
| brocanth-model | 16.1 | 22 | 1 | 90 | 1.8 |
| brocanth-cache-conformance | 1.9 | - | - | 2 | 13.6 |
| brocanth-admin-model | 14.1 | - | - | 32 | 0.8 |
| brocanth | 8.9 | 8 | 5 | 265 | 5.4 |
| brocanth-orgs | 4.5 | - | - | 24 | 9.4 |
| brocanth-attachments | 3.5 | - | - | 18 | 10.1 |
| brocanth-notifications | 3.2 | - | - | 13 | 8.4 |
| brocanth-i18n | 3.7 | - | - | 93 | 7.6 |
| brocanth-webhooks | 6.2 | - | - | 75 | 4.9 |
| brocanth-config | 5.0 | - | - | 85 | 6.0 |
| brocanth-observe | 4.1 | - | - | 40 | 6.8 |
| brocanth-openapi | 3.7 | - | - | 88 | 7.2 |
| brocanth-oauth-client | 5.6 | - | - | 41 | 5.2 |
| brocanth-analytics | 7.6 | - | - | 74 | 3.1 |
| brocanth-robots | 1.3 | 4 | 2 | 26 | 8.5 |
| brocanth-policy | 5.6 | - | - | 86 | 4.0 |
| brocanth-gtag | 4.5 | 7 | 3 | 35 | 4.8 |
| brocanth-audit | 5.6 | - | - | 60 | 2.9 |
| brocanth-migrate | 3.6 | - | - | 48 | 4.5 |
| brocanth-realtime | 4.0 | - | - | 70 | 3.5 |
| brocanth-flags | 4.2 | - | - | 48 | 3.0 |
| brocanth-content | 1.5 | - | - | 27 | 5.5 |
| brocanth-test | 4.8 | - | - | 61 | 1.1 |
| brocanth-errors | 2.7 | - | - | 43 | 2.6 |
| brocanth-pagination | 2.5 | 6 | 2 | 58 | 2.8 |
| brocanth-search | 2.0 | 5 | 2 | 26 | 3.3 |
| brocanth-input | 1.5 | - | - | 76 | 3.7 |
| brocanth-mail | 1.6 | - | - | 52 | 3.0 |
| brocanth-routes | 2.0 | - | - | 62 | 2.3 |
| brocanth-debug | 1.8 | - | - | 16 | 2.3 |
| brocanth-schema | 2.3 | - | - | 66 | 1.8 |
| brocanth-pages | 2.2 | - | - | 71 | 1.7 |
| brocanth-scaffold | 1.6 | 1 | 1 | 39 | 2.2 |
| brocanth-meta | 1.3 | - | - | 18 | 1.9 |
| brocanth-sanitize | 1.3 | - | - | 29 | 1.8 |
| brocanth-client | 1.4 | - | - | 39 | 1.4 |
| brocanth-filters | 1.7 | 5 | 2 | 26 | 1.1 |
| brocanth-command | 0.9 | - | - | 14 | 1.9 |
| brocanth-markdown | 1.4 | - | - | 22 | 1.4 |
| brocanth-cache-redis | 1.7 | - | - | 9 | 1.1 |
| brocanth-humanize | 1.0 | 4 | 2 | 10 | 1.3 |
| brocanth-queue-memory | (not rebuilt) | - | - | 20 | 1.9 |
| brocanth-static | 1.1 | - | - | 29 | 0.8 |
| demo-app | 1.2 | - | - | 11 | 0.6 |
| brocanth-image | (not rebuilt) | - | - | 11 | 1.0 |
| nested-cards | 0.9 | - | - | 2 | 0.0 |
| brocanth-queue-postgres | (not rebuilt) | - | - | 31 | 0.7 |
| brocanth-queue | (not rebuilt) | - | - | 20 | 0.4 |
| brocanth-events | (not rebuilt) | - | - | 18 | 0.3 |
| brocanth-assets | (not rebuilt) | - | - | 5 | 0.1 |
| brocanth-bundle | (not rebuilt) | - | - | 2 | 0.1 |
| brocanth-schema-derive | (not rebuilt) | - | - | 0 | 0.0 |
| brocanth-command-macros | (not rebuilt) | - | - | 0 | 0.0 |
| brocanth-model-derive | (not rebuilt) | - | - | 0 | 0.0 |

### The module gate: `mise run gate`

`scripts/gate.sh`. Run it before each merge: `mise run gate`. Each step
but `fmt` and `generated` takes the test slot for itself, so another
job's tests run beside the gate's `generated` step.
CI runs it again on each pull request (the `gate` job of
`.github/workflows/ci.yml`, `--base origin/<base>`), after the fact: the
merge does not wait for it.

1. The change: `git diff --name-only <base>...HEAD`, where `<base>` is
   the merge-base with main (`--base <ref>` for another one), and the
   changes not committed yet.
2. The set: each workspace package with a changed file (from `cargo
   metadata`); each package that depends on one of them in the workspace
   (normal, build or dev), again and again, but never through
   brocanth-cli; and the golden neighbours, each crate with a golden that
   holds a project with a changed crate (a `<crate> = ` line in a
   generated Cargo.toml). brocanth-cli is never in the set.
3. Over the set only: `cargo fmt --check` (the changed packages),
   clippy `-p` (default, then `--all-features`), nextest `-p`, the
   doctests `-p`, the scaffold side of each crate with a `scaffold`
   feature, `scripts/database.sh` with the set's crates of `DB_CRATES`,
   and `scripts/generated.sh` with the set's crates that have generated
   units (never the CLI's units).
4. A table of steps, results and times. `--list` prints the set and the
   reason for each crate, and runs nothing. `--skip` and `--only` take
   step names; `--fail-fast` stops at the first failure.

Why not through the CLI: a walk through it reaches every crate, because
the CLI depends on every module crate. What the CLI checks over all
modules moved to the integration suite. A golden neighbour still runs:
a change to `brocanth-admin`'s module changes each golden that picks
`admin`, and its crate is in the set.

The set widens to every package, brocanth-cli included, when the change
touches shared infrastructure: `brocanth` (the core every crate uses),
`brocanth-scaffold` (the generator's contract), `brocanth-cli` (the
generator), `Cargo.toml`, `Cargo.lock`, `mise.toml`, `mise.lock`,
`rust-toolchain*`, `rustfmt.toml`, `clippy.toml`, `.cargo/`, `.config/`
or `scripts/`. The gate prints each file that widened it. Run `mise run
integration` too before such a merge.

### What left the merge gate

| Check | Where it runs now | Why it can wait |
|---|---|---|
| the CLI's tests (`-p brocanth-cli`), its goldens, `everything.txt` | integration | they hold every module; each module change moved them |
| the CLI's `revisions.toml` (the core, the modules that live in the CLI, `model`, `static`, `validation`) | integration (`bless-shared`), and the gate when the CLI changes | the core's fingerprint follows the generator, and a generator change widens the gate |
| `docs_check` (each module has a page; the generated rows and table) | integration (`bless-shared`) | the table follows the manifest; a missing page fails the bless, and the bisect names the commit |
| the golden shapes, the CLI's e2e units | integration (`generated`) | they build projects with many modules |
| the module crates that are not in the set | integration (`workspace`) | they do not depend on the change |
| `fmt` and `lint` over the whole workspace | integration | the gate runs both on the set |

What stayed in the gate, and moved out of the CLI to do so: each module
crate's fingerprints. `crates/<crate>/tests/revisions.toml` holds the
revision and fingerprint of the crate's own modules, and
`each_module_holds_its_revision_to_its_output` in its `tests/scaffold.rs`
checks them through `brocanth_cli::testing::fingerprints`, as a module
crate outside the repository does. An output change without a bump fails
in the gate of the module that changed. The CLI's test compares every
module with the file that holds it, and writes only its own file. Before
this, one file in the CLI held all 107 rows, and two branches that each
bumped a module conflicted there when the rows were adjacent.

The module goldens leave out what follows from the registry:
`brocanth_cli::testing::generate` takes out the `**Absent:**` line and
the digest of `AGENTS.md`, and the receipt of `Cargo.toml` (the comment
block that lists each module not chosen), as the fingerprints already
did (MV36, MV47). `generate_for_build` keeps them: a built project is the
real one. A new module now changes no golden outside the CLI.

### The integration suite: `mise run integration`

`scripts/integration.sh`, on main, after the merges. Each step has its
log in `target/integration/<sha>/`, and each step runs after a failure
too:

| Step | What |
|---|---|
| `shared` | `scripts/bless-shared.sh`: the CLI's bless (`generator_writes docs_check`); with `--commit-shared` its changes become a commit |
| `fmt` | `cargo fmt --all --check` |
| `lint` | `mise run lint` |
| `cli` | `cargo nextest run -p brocanth-cli` |
| `workspace` | `cargo nextest run --workspace --exclude brocanth-cli` |
| `doc` | `cargo test --workspace --doc` |
| `scaffold` | `mise run scaffold` |
| `database` | `mise run database` |
| `generated` | `mise run generated`: every unit, the golden shapes and the CLI's e2e units too |
| `linux` | `mise run linux`, with `--linux` only |

The result is `target/integration/<sha>.json`: the commit, the start and
the end, and per step the result, the time and the log; for a red
`generated` step, the units that failed; for `shared`, the bless commit.

Measured on 2026-12-28 (the commit that brought the suites, in the test
slot, `CARGO_BUILD_JOBS=2`, load 4 to 10 with other agents): all green
in 2345 s. `shared` 22 s (the outputs were current), `fmt` 2 s, `lint`
214 s, `cli` 76 s, `workspace` 407 s, `doc` 81 s, `scaffold` 177 s,
`database` 497 s, `generated` 869 s (242 units on 2 workers).

The bisect, tried on a throwaway branch of three commits over a green
one (a harmless change, a broken `brocanth-humanize` test, a harmless
change) with `--only workspace`: the red run took 432 s, then two probes
of `shared` and `workspace` (444 s and 406 s) named the broken commit.

The shared outputs, and who writes them:

| File | Follows from | Written by |
|---|---|---|
| `crates/brocanth-cli/tests/golden/*.txt`, `explain.json`, `upgrade.json` | the generator and every module: `everything.txt` holds all of them; the Absent line and the receipt of each golden list the rest | `bless-shared` |
| `crates/brocanth-cli/tests/upgrade/*` | the generator | `bless-shared` |
| `crates/brocanth-cli/tests/revisions.toml` | the core, and the modules with no `tests/scaffold.rs` of their own crate | `bless-shared` |
| `docs/modules/*.md`, the generated rows and table | each manifest | `bless-shared` (`docs_check`) |
| `crates/<crate>/tests/revisions.toml` | the crate's own modules | the crate's bless, in its gate |
| `crates/<crate>/tests/golden/*.txt` | the crate's module and the modules it picks | the crate's bless, in its gate |
| `docs/module-catalog.md`, `docs/module-candidates.md` | prose | no test writes them; resolve a conflict by hand |

A bless never hides a real fault: a fingerprint that moved at the same
revision fails, bless or not, and so does a module with no page.

### The watcher: `mise run integrate-watch`

`scripts/integrate-watch.sh`, in a terminal of its own; no launchd job.
Every 5 minutes (`--interval`) it reads main. For a new commit, in its
own worktree (`.claude/worktrees/integration`, or
`BROCANTH_INTEGRATION_WORKTREE`; the first round seeds its `target/` from
main's with `scripts/with-io.sh cp -c -R`) and in the test slot, it runs
the suite with `--commit-shared`:

- Green: the commit is the last green one. A bless commit lands on main
  by a fast-forward (`merge --ff-only` in main's checkout). Git refuses
  it when main moved or the checkout has changes in those files; the
  commit then stays on the branch `integration/shared-<sha>`, and the
  next round blesses again. `--no-land` never moves main.
- Red: for each failed step, `bisect run` over the commits since the last
  green one, with that step alone (`--only shared,<step>`; a red
  `generated` step with its failed units only). Each probe blesses the
  shared outputs first and resets the tree after, so a stale golden at an
  older commit does not count. A probe whose bless fails, at a step that
  is not `shared`, exits 125 (skip). The watcher prints the first bad
  commit and the step, and writes them to `target/integration/<sha>.bisect`.

It never pushes, never kills a process, and runs a copy of the scripts
from `target/integration/bin/`, so a bisect over commits older than the
scripts works. `--once` runs one round; `--branch`, `--last-green`,
`--only` and `--linux` are for a test of the watcher itself.

A red main does not block the gates of other changes. Fix it with a
normal change through the gate.

Open item: GitHub Actions still runs `mise run test` (the CLI included)
on each pull request and push. Between a merge that adds a module and
the bless commit, that run is red on the CLI goldens. The laptop gate
decides a merge, so this is noise, not a block. A `gate` job for pull
requests is the next step.

### Not taken: the registry out of brocanth-cli

The idea: move the registry (`modules::ALL`) out of brocanth-cli into a
crate that only the integration build and the shipped binary take, so a
module crate's tests never build the CLI.

Measured (the table above): after a one-line change in
`brocanth-robots`, the CLI's library took 2.2 s of compile time, its
binary 3.8 s and its unit-test binary 6.8 s, 17 s of the 220 s of units
that the workspace test build ran. The cost of a module change was never
the CLI's compile. It was the relink of every module crate's test
binaries (each takes the CLI as a dev-dependency) and the run of every
test of the workspace, and the gate removes both without a move.

A move would also not be contained. A module crate's goldens pick other
modules (`admin`, `config`, `static`), so its tests need the generator
and each module it picks: the registry, or a list per test. The CLI's
own modules (`config`, `commands`, `docker`, `ci`, `rsx`, `jt`,
`logging`, `sessions`) would move with the generator, and 93 calls to
`brocanth_cli::testing::generate` in 40 crates would change. The gain is
at most the CLI's library, 2.2 s per change. Revisit it if the CLI's
library grows to a share of the gate that the gate's table shows.

### An agent brief can quote this

> Before the merge, run `mise run gate` in your
> worktree, and merge when it passes. It checks only the crates your
> change touches, their dependents and their golden neighbours, never
> brocanth-cli. Bless only your crates' goldens and fingerprints
> (`BROCANTH_BLESS=1 cargo test -p <crate>`). Do not bless the CLI
> goldens, `everything.txt`, the CLI's `revisions.toml` or the tables of
> `docs/modules/`: the integration suite does that on main after the
> merge. When the gate says that the set widened (a change to brocanth,
> brocanth-scaffold, brocanth-cli, Cargo.lock, mise.toml, scripts/ or
> .config/), also run `mise run integration`
> and bless the CLI's outputs in your change. A new module needs a page
> in `docs/modules/<key>.md`. After the merge, the watcher runs the
> integration suite on main; if it names your commit, fix it with a new
> change.
