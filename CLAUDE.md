# brocanth

A server framework for HTML-first applications in Rust. A Cargo workspace:
the crates under `crates/`, two examples under `examples/`. `Cargo.toml`
`members` is the list.

## Read first

- `PLAN.md` — the design. §12 has the build order. §13 has the ADRs.
- `docs/framework-gaps.md` — ranked gaps (G1–G14) with a status table.
  Update the table when you close a gap.
- `docs/llm-authoring.md` — the contract for writing brocanth with a model.
- `docs/modules.md` — how a crate reaches a generated project (`Slot`s,
  `scaffold` feature, the CLI registry).
- `crates/brocanth-queue/docs/DECISIONS.md` — the queue design and its open
  items (Part 4).

## Commands

Toolchain is pinned by `mise.toml` (Rust 1.98). Run through mise:

```
mise run gate      # the merge gate of one change: only the crates it touches
mise run gate -- --list          # print the set of crates and why, run nothing
mise run integration             # after a merge, on main: the CLI and the rest
mise run integrate-watch         # run integration on each new main, bisect a red
mise run bless-shared            # bless the outputs that follow from the registry
mise run ci        # every gate over the whole workspace: fmt, lint, test, scaffold, database
mise run ci-full   # the same, then generated, embedded and (Mac) linux
mise run fmt       # cargo fmt --all --check
mise run lint      # clippy -D warnings, default features, then --all-features
mise run test      # cargo nextest run --workspace, then the doctests
mise run scaffold  # the scaffold side of each module crate
mise run database  # the Postgres, Redis and object store tests (needs Docker)
mise run linux -p <crate>   # the tests on Linux, in a container (needs Docker)
mise run build     # cargo build --workspace
mise run generated -- <crate>... shape   # generated projects, scoped
mise run golden    # the golden shapes alone
mise run disk      # where the disk goes, and how many agents fit (reports only)
```

### Two suites: the module gate and the integration suite

docs/tooling.md "Two suites" has the measurements and the decisions.

**Before a merge, run the module gate:** `mise run gate`. It takes the
test slot itself, one step at a time, and leaves it free for its
`generated` step. Merge when it passes; do not wait for remote CI. It takes the
change since the merge-base with main (`--base <ref>` for another base),
and finds the set of crates: the changed crates, their dependents in the
workspace, and the golden neighbours (a crate whose golden holds a
project with a changed crate). brocanth-cli is never in the set. Over
the set only it runs fmt, clippy (default and `--all-features`),
nextest (the crate's own goldens and fingerprints too), the doctests,
the scaffold side, `mise run database` and `mise run generated`. It
prints the set and a table of steps and times.

A change to brocanth, brocanth-scaffold, brocanth-cli, Cargo.toml,
Cargo.lock, mise.toml, mise.lock, scripts/ or .config/ widens the set to
every package, brocanth-cli included. The gate says which file widened
it. Such a change also needs `mise run integration` before the merge.
In a widened set the gate leaves the CLI's two shared-output tests
(`the_generator_writes_what_it_wrote_yesterday`, the `docs_check` page
test) to integration, unless the change is to brocanth-cli or
brocanth-scaffold: those bless the shared outputs in the change.

**After a merge, the integration suite runs on main:** `mise run
integrate-watch` in a terminal of its own runs it on each new commit of
main, in `.claude/worktrees/integration`. Each step but `generated` takes
the test slot; `generated` takes the one `gen` slot, so it runs beside an
agent's gate but never beside another generated step (`with-slot.sh
--gen`; a gate's `generated` step takes it too). The last green commit is in
`.git/brocanth-integration-last-green`, so deleting the target keeps it.
It blesses
the shared outputs first (`mise run bless-shared`: the CLI goldens with
`everything.txt`, the CLI's `revisions.toml`, the tables of
`docs/modules/`) and lands that bless on main as a fast-forward commit.
Then it runs fmt, lint, the CLI's tests, the whole workspace, the
doctests, scaffold, database and every generated unit (the golden shapes
and the CLI's e2e units too). The result is
`target/integration/<sha>.json`. On a red run it bisects each failed
step over the commits since the last green one and prints the first bad
commit. It never pushes and never kills a process. Fix a red main with a
normal change through the gate.

Do not bless the shared outputs on a module branch: they are the
integration suite's, so two module branches do not conflict on them.

`mise run ci` still runs every gate over the whole workspace, one after
another, and prints a table (gate, result, time); `--fail-fast` stops at
the first failure.

The lock scripts are in the repository: `scripts/with-slot.sh` (one
laptop-wide test slot; 4 test threads, `BROCANTH_TEST_WORKERS=2`; the
file `slots` in the lock directory sets how many; `--short` takes the
one short slot, 2 threads, for a job under about 5 minutes such as a
crate's tests or a bless; `scripts/slot.sh` holds the functions) and
`scripts/with-io.sh` (one big copy or deletion at a time). They use the
lock directory of the copies in `/tmp/claude-<uid>/brocanth-test-slots`
(`BROCANTH_LOCK_DIR` changes it), so both sets share one slot.

`mise run test` uses cargo-nextest: it runs the tests in parallel, each in
its own process (about 3 minutes, against 9 with `cargo test`). nextest
does not run doctests, so the task runs them after with `cargo test
--doc`. mise installs nextest from `mise.toml`; `mise.lock` pins its hash
per platform. One crate: `cargo nextest run -p <crate>`. The longest
tests start first (`priority` in `.config/nextest.toml`): the trybuild
chain and the CLI's `upgrade` and `remove` tests.

CI: `.github/workflows/ci.yml` checks each push to `main` and each pull
request again, after the fact. Each job runs the mise task of its name
(`fmt` and `lint`, `test`, `scaffold`, `database`) and has no command of
its own, so the laptop and CI cannot drift. `mise run generated` runs on
a push to `main`, nightly and on demand, not on a pull request. On a
pull request, the `gate` job runs `mise run gate -- --base
origin/<base>`; it checks the merge again and blocks nothing. `mise run
embedded` runs nightly and on demand only: it downloads a Postgres
archive.

`mise run database` (`scripts/database.sh`) holds the service images (by
digest), the crate list (`DB_CRATES`) and the variables; the CI job runs
it too. It starts Postgres 16 (a second server for
`brocanth-queue-postgres`), Redis 7, MinIO, a GCS emulator and Azurite in
containers with names unique to the run, on free ports of 127.0.0.1, so
two worktrees can run it at once. It makes the S3 bucket, exports the
variables of "Tests" below with both `REQUIRE_POSTGRES` guards, runs
nextest and the doctests of `DB_CRATES` with `--all-features`, and removes
the containers at the end, also after a failure or Ctrl-C.
- `mise run database <crate>...`: a subset of the crates.
- `BROCANTH_DB_KEEP=1`: keep the containers; the next run with it uses
  them again. `bash scripts/database.sh --down` removes them.
- `bash scripts/database.sh --check`: fail when a crate reads a database
  variable but is not in `DB_CRATES` (each full run checks it too).
- `BROCANTH_DB_STREAM_1GIB=1`: also the stream memory rows at 1 GiB (CI
  does it nightly).

`mise run linux [nextest args]` (`scripts/linux.sh`) runs `cargo nextest
run` on Linux, in a container, from the Mac. CI runs on Linux, and some
behaviour differs from macOS: `sh -c` is dash and forks a child where
macOS execs (a kill of the shell then leaves the child), signals,
`/proc`, file system rules. The image (`scripts/linux.Dockerfile`) has
the toolchain of `mise.toml` and the cargo-nextest it pins (hash-checked);
the script builds it when the Dockerfile changes. The worktree is mounted
read-only; the Linux target is the Docker volume
`brocanth-linux-target-<hash of the worktree path>`, so each worktree has
its own and it stays warm. `--clean` removes it. `--doc` adds the
doctests. `--database` reaches the services that `bash
scripts/database.sh --up` starts and keeps (`--down` removes them):
`mise run linux --database --all-features -p <db crate>`. The tests run
as a user that is not root, as on a runner. The cargo registry is the
shared volume `brocanth-linux-cargo`. Each container has a unique name
and the label `brocanth.linux=<worktree>`; a trap removes it on exit,
failure or Ctrl-C. The last line gives the size of the target volume.
The build jobs fit the VM's memory: one per 3 GiB (2 on colima's
8 GiB), no more than `CARGO_BUILD_JOBS`; `BROCANTH_LINUX_JOBS` overrides.
Four jobs in 8 GiB ran the VM out of memory. A container stopped for
memory fails with a message that says so. The VM is shared with every
other container on the Mac: with them running, even 2 jobs filled it
(a link of the full workspace takes over 2 GiB), so a full `mise run
linux` needs a larger VM or the other containers stopped. A `-p` run
fits.
`mise run ci-full` runs it on a Mac;
`mise run ci` does not: a full Linux run is not yet measured under ten
minutes warm, and colima's VM (8 GB) is the bottleneck.

Agents and the Linux gate:
- A change that touches processes, signals, file systems, paths or shell
  commands runs `mise run linux -p <each touched crate>` before the
  merge. macOS hides this class of bug: a base backup's stop took 30 s
  on Linux only (fixed in 96199a8b).
- At teardown, beside `rm -rf target`, run `mise run linux --clean`. It
  removes the worktree's target volume and containers. A volume left
  behind holds gigabytes on the colima disk, which does not shrink.

`mise run standalone` (`scripts/standalone.sh`) is opt-in and local, not
a CI job: run it before a merge that touches the standalone backoffice
binary or the image (docs/backoffice.md §8.9.9). It needs Docker. It
generates the `backoffice-standalone` shape into
`target/generated/standalone`, runs both binaries against Postgres in a
container (the probes, the 403 page and its sign-in link, a sign-in, the
admin and its tabs through the backoffice, a restart of the
application), then builds the image from `git archive HEAD` copied in as
`vendor/brocanth` (and `../zod` as `vendor/zod`), with the generated
Dockerfile unchanged (the form without cargo-chef that `--brocanth-path`
gets), and checks both containers. It also generates a second project
(`db-embedded-prod`, `db-embedded-backup` on a disk store,
`observability-metrics`) run in `staging`, and checks the backups tab,
Back up now and the backup series on `/metrics`; it needs the Postgres
archive that `mise run embedded` downloads, and
`BROCANTH_STANDALONE_BACKUPS=0` skips it. Commit first: the image builds
the committed tree. It removes its containers, network and image;
the base images stay in Docker's cache. `BROCANTH_STANDALONE_IMAGE=0`
skips the image.

`mise run generated` (`scripts/generated.sh`) builds and tests the
generated projects: each crate test that calls `testing::build`, and each
golden shape. The work is cut into units: one per test
(`<crate>:<file>:<test>`, run alone with `cargo test -- --exact`) and one
per shape (`shape:<name>`). A test file builds its projects one at a time
under a process-wide lock, so one process per test is what lets them run
side by side. The arguments pick units: an argument picks each unit it
names or that starts with it and a colon. `mise run generated --
brocanth-auth` runs auth's tests, `-- shape` every golden shape (that is
`mise run golden`), `-- shape:model` one shape. An argument that picks
nothing is an error.

The agents' gate is `mise run generated -- <each touched crate> shape`:
the generated tests of the crates the change touches, and every golden
shape. A change to a crate that every project uses (`brocanth`,
`brocanth-scaffold`, `brocanth-cli`) runs it all: `mise run generated`.

The warm target directory is `target/generated` (the seed). On macOS the
units run on workers, each with twice its share of `CARGO_BUILD_JOBS`
(a warm build seldom uses all its jobs). Worker 1
builds in the seed; each other worker builds in a copy-on-write clone of
it (`cp -c`), taken before the builds start and deleted at the end
(`BROCANTH_SHAPES_KEEP=1` keeps them). An empty seed is primed first: the
units run alone in it, with every job, until one has built a project
there, so the clones do not each build the framework. Never merge a clone back into the seed file by file: cargo then
finds a fingerprint without its `.rmeta`. The slowest units start first,
by the times of the last run (`target/generated-times`).

The generated builds carry no debug info (`BROCANTH_BUILD_DEBUG`, default
`0`; this workspace's test binaries keep theirs): a third less disk than
`line-tables-only`, and no object files beside each library on macOS. A
panic still names its `file:line`. A seed built with other debug info is
deleted at the start of a run. A project that passes leaves none of its
own artifacts behind (`testing::clean`, `cargo clean --package`): they
rebuild each time anyway, and kept they took 6.8 GB of a 33 GB seed.

Workers: `BROCANTH_GENERATED_JOBS`, or half the cores, as many as the free
disk allows. A worker other than the first takes up to
`BROCANTH_GENERATED_WORKER_GB` (default 6) for what it rebuilds, and the
run keeps `BROCANTH_GENERATED_MIN_FREE_GB` (default 25) free: a worker
other than the first stops, and deletes its clone, under that floor.
Measured cost of a clone (2026-12-27): 0.03 to 0.4 GB when nothing below
the projects changed since the seed; 1.9 GB for three shapes after a new
`syn` release; about 8 GB per worker for a whole run after a change to
`brocanth` (with debug info). One target shared by all workers is not
safe: two projects of one name get one test binary, and cargo can run
the first one's binary for the second.
Elsewhere a clone is a full copy, so the units run one after another in
the seed. A cargo that a test starts goes through
`brocanth_scaffold::testing::cargo()`: it drops the test's `CARGO_PKG_*`
and `CARGO_MANIFEST_*` variables, so a build script such as `ring`'s does
not rerun at each crate.

## Build and disk

`docs/tooling.md` "Build cache and disk" has the measurements and the
decisions. In short:

- `mise run clean-stale` deletes the units of `target/debug` and of the
  generated seed that no cargo run read since its last call, and marks
  again. Run it after `mise run ci` or once a day. On 2026-12-27 it took a
  clone of main's target from 25.0 to 11.4 GB, and the next build and
  test build rebuilt nothing.
- Dependencies build with no debug info (`[profile.dev.package."*"]`);
  the workspace crates keep line tables. To step through a dependency in
  lldb, add `--config 'profile.dev.package.<name>.debug=true'` to that
  cargo run.

## Tests

- Postgres tests are skipped when no database is set.
  `BROCANTH_TEST_DATABASE_URL` runs most of them. Per-crate overrides
  exist: `BROCANTH_MODEL_TEST_POSTGRES`, `BROCANTH_JOBS_TEST_POSTGRES`,
  `BROCANTH_CACHE_TEST_POSTGRES`. `brocanth-queue-postgres` reads only
  `BROCANTH_QUEUE_TEST_DATABASE_URL`, so set it too.
  `BROCANTH_QUEUE_REQUIRE_POSTGRES=1` makes a missing database a failure
  there.
- Object storage conformance (`brocanth-storage`, `docs/object-storage.md`
  §7) runs on the disk always, on Postgres with
  `BROCANTH_TEST_DATABASE_URL` (feature `postgres`), on S3 with
  `BROCANTH_STORAGE_TEST_S3=http://minioadmin:minioadmin@localhost:9000/brocanth-test`
  (feature `s3`; the bucket must exist), on GCS with
  `BROCANTH_STORAGE_TEST_GCS=http://localhost:4443/brocanth-test` (feature
  `gcs`; the run makes the bucket) and on Azure with
  `BROCANTH_STORAGE_TEST_AZURE=http://devstoreaccount1:<key>@localhost:10000/brocanth-test`
  (feature `azure`; the run makes the container; `<key>` is Azurite's
  well-known key, percent-encoded, in `scripts/database.sh`). `mise run
  database` starts `pgsty/minio`, `tustvold/fake-gcs-server` and Azurite
  by digest and sets all three. Each run works under its own prefix.
- Isolation differs per crate, and no rule covers them all:
  - own schema: most crates, `brocanth-auth`, `brocanth-middleware` (rate
    limit), every `brocanth-jobs` Postgres test, and the two
    `brocanth-cache` sweep tests (a sweep deletes expired rows table-wide).
  - a transaction that rolls back: `brocanth-model`.
  - shared tables, isolated by name: `brocanth-cache` (a namespace per
    test) and `brocanth-storage` (unique bytes per test, feature
    `postgres`). They run in parallel and truncate nothing.
  - shared `queue_*` tables, serialised: `brocanth-queue-postgres`. A
    process-wide lock (`SERIAL`) runs its tests one at a time under `cargo
    test`. A test deletes only its own queue's rows, or clears the outbox
    under the lock.
  In a new test, create a schema. Never truncate a shared table.
- nextest runs each test in its own process, so a process-wide lock such
  as `SERIAL` orders nothing there. `.config/nextest.toml` puts each test
  set that needs one at a time in a test group with `max-threads = 1`:
  - `queue-postgres`: the `brocanth-queue-postgres` Postgres tests. Without
    the group they fail: they clear and read the same `queue_*` tables.
  - `embedded-postgres`: the `brocanth-db` embedded tests. The first run
    downloads one archive into one place.
  - `trybuild`: the compile-fail tests (`binary(trybuild)`,
    `binary(compile_fail)`). They build in one shared directory,
    `target/tests/trybuild`, under one cargo lock; run at once, each
    waits on the lock with its clock running, and the CI profile stops
    them at 600 s on a cold directory.
  A new test set that relies on a process-wide lock or on shared rows
  needs a group there. Give `brocanth-queue-postgres` its own database
  (CI does): a `brocanth-jobs` worker on the same database can take the
  archive sweep lock that a queue test waits for.
- `brocanth_scaffold::testing::build` with `BROCANTH_BUILD_TARGET` builds one
  project at a time under a process-wide lock. `mise run generated` runs
  each of those tests alone with `cargo test`, one process per target
  directory at a time; do not move them to nextest without a group. Two
  processes must never share one `BROCANTH_BUILD_TARGET`: cargo's own lock
  orders the builds, but a project whose files are older than the test
  binary of a same-named project gets that binary (seen with cargo 1.98).
  A project that passes is cleaned out of that directory
  (`testing::clean`).
- A project that a test builds (`testing::build`, the golden shapes)
  builds the versions of the workspace's `Cargo.lock`
  (`testing::pin`), with `--locked`. A package that lock does not hold
  fails the test: add the crate to the `[dev-dependencies]` of the module
  crate that writes it (as `brocanth-auth` does for `qrcode`) and commit
  `Cargo.lock`. To move the generated projects to newer versions, run
  `cargo update` in the workspace and commit `Cargo.lock`.
  docs/tooling.md "Pinned versions of the generated projects" has why.
- `crates/brocanth-cli/tests/e2e.rs` runs the compiled `brocanth` binary
  over real projects, command by command: a project's life (`create`,
  `add` two modules, `remove` one, `check --deploy`), `upgrade`
  (`--check`, `--json`, `--apply` on an old fixture) and the refusals.
  It checks exit codes, stdout against stderr, each `help:` line, and
  the files after each step, byte for byte, against another run of the
  binary. Without `BROCANTH_BUILD` it runs in seconds under nextest;
  with it (`mise run generated -- brocanth-cli`, one unit per scenario)
  the life scenario also runs `cargo test` in the project after each
  step, in `BROCANTH_BUILD_TARGET` under `testing::build_turn`. A
  project a test writes outside that turn needs a package name no other
  test of the process builds (`e2e-life`).
- The trybuild tests share one target directory (`target/tests/trybuild`)
  and run in the nextest group `trybuild`, one at a time.
- CLI golden files live in `crates/brocanth-cli/tests/golden/`. They
  follow from the whole registry, so they are the integration suite's:
  `mise run bless-shared` writes them on main. A change to the generator
  itself (brocanth-cli, brocanth-scaffold) blesses them in the change:
  `BROCANTH_BLESS=1 cargo test -p brocanth-cli --bin brocanth -- generator_writes docs_check`,
  and read the diff before you commit it.
- A module crate keeps its own goldens and fingerprints through
  `brocanth_scaffold::testing`: `tests/golden/*.txt` and
  `tests/revisions.toml`, both checked by `tests/scaffold.rs`. Bless them
  with `BROCANTH_BLESS=1 cargo test -p <crate>`; a bless records a
  fingerprint only after a bump of `.revision()`. Its goldens leave out
  what follows from the registry (the `**Absent:**` line, the digest of
  `AGENTS.md`, the Cargo.toml receipt of the modules not chosen), so a
  new module elsewhere does not change them. The CLI's
  `revisions.toml` holds only the core and the modules that live in the
  CLI, `model`, `static` and `validation`.
- Use `brocanth-test` (`TestClient`, HTML reader) to test a screen. Assert on
  behaviour, not on CSS class names.

## Templates and editors

- `.rsx` files are templates for the `rsx` compiler
  (github.com/DHHwasRight/rsx). `.jt` files are `jt` templates
  (github.com/DHHwasRight/jt). Both have language servers. The LSP tool works
  on them: hover, definition, references, workspace symbols.
- Both servers are installed binaries. After you change `rsx-lsp` or
  `jt-lsp`, reinstall: `cargo install --path crates/rsx-cli --force` in
  `rust/templ`, `cargo install --path crates/jt-lsp --force` in `rust/jt`.

## Conventions

- A capability crate reaches applications through a `Module` behind an
  off-by-default `scaffold` feature. Nothing ships unless it is asked for
  (PLAN.md §8).
- Authorization goes through `brocanth-policy`: `condition()` for lists,
  `Verified` consumed by the write. Do not filter after a paginated load.
- Errors and CLI diagnostics carry a `help:` line that says what to do next.
- Commits: conventional (`feat(scope): …`), one subject that says what now
  works. Stage by explicit path.
- Docs: short sentences, active voice. Record a decision with its reason.

## Remote

`git@github.com:DHHwasRight/brocanth.git`, branch `main`.
