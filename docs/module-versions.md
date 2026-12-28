# Module versions and `brocanth upgrade`

Status: **accepted and built** (accepted 2026-12-06, built 2026-12):
the owner took every recommendation in section 10. Written against
`main` at `ddf45a7a`. **Phases 1 to 7 are built** (section 11): the
revisions, `brocanth.lock`, one "unedited" test for `add` and `remove`,
the `brocanth upgrade` report, `--apply` with `[pending]` and `--done`,
the declared steps with the revision fingerprint test, `--apply
--merge`, and the docs (the `AGENTS.md` section, the revisions in
`brocanth explain`, the record headers that name `upgrade`). The
decisions number MV1 to MV22, and MV23 on are the changes the build
made. Section 10 holds the questions for the owner, each with a
recommendation first.

A generated project records which modules it has and which revision of
each module wrote it. After the developer moves to a newer brocanth,
`brocanth upgrade` shows what changed for each module. On request it
applies the safe part: files nobody edited, owned files, and config keys
that are missing. It prints the rest as manual steps with `help:` lines,
and it can three-way merge an edited file when it finds the base.

## 1. What exists today

Read these before you change this design. The design keeps each of them.

| What | Where | What it does now |
|---|---|---|
| The record | `brocanth.toml`, written by `create`, `add`, `remove` | `[modules] enabled`, `[bindings]`, and per module `version`, `kind`, `files` (paths and directories), `config`, `crates`, `adapted_to`. Owned: a header and a `brocanth-digest:` line. |
| The module version | `Manifest::version`, `create::module_version` | The crate version of the code that writes the module. A workspace module records the CLI's `CARGO_PKG_VERSION`. `admin` and modules from other repositories declare it (`docs/modules.md` §7, "Module versions"). |
| The version check | `brocanth check`, `check/module-version` (`commands/check.rs:183`) | A warning when the installed CLI writes another version than the recorded one, or when no version is recorded. The `help:` line says: install the old CLI, or run `add`/`remove` and apply the printed changes by hand. |
| Three kinds of file | `owned::kind` (`crates/brocanth-cli/src/owned.rs`) | **Owned** (`brocanth.toml`, `src/main.rs`, `src/plugins/mod.rs`, `src/commands/mod.rs`, `src/modules/mod.rs`, `src/plugins/shape.rs`, `build.rs`, `AGENTS.md`): rewritten whole, refused when the digest does not match. **Shared** (`Cargo.toml`, `config/*.toml`): `add` adds what is missing and never rewrites a key. **Theirs**: everything else. |
| "Unedited" | `commands/add.rs`, `commands/remove.rs` | A theirs file is unedited when it holds, byte for byte, what the **installed** generator writes for the recorded modules. |
| The known hole | `docs/modules.md` §7, last paragraphs | After a brocanth bump that changed a template, an untouched file reads as edited. `add` and `remove` then refuse with a diff. Safe, but the developer does the upgrade by hand. **Closed by phase 2.** |
| Record upgrades | `resolve::upgrade_record`; the `src/flags.rs` move, now in `commands/upgrade.rs` | Two one-off migrations of an old project: `storage` without a backend becomes `storage-db` or `storage-fs`; `src/flags.rs` moves into `src/modules/<key>.rs`. **Since phase 4** `brocanth upgrade` runs them, and `add` and `remove` refuse a project that needs one (MV19, MV35). |
| Upgrade notes | `docs/modules/storage-index.md` "Upgrading"; `docs/object-storage.md` §12 (D68, D69), D102 | Prose only. Example: with `rls`, run `brocanth rls make <name>` before you set `sweep_after`. The note lives on the module page because "a config comment reaches only a new project, because `brocanth add` never rewrites a key". **Since phase 5** both notes are `Upgrade` declarations (`storage-index`, `storage-routes`), and the "Upgrading" section of each page is generated from them (MV22). |
| Module tables | `brocanth-storage/src/index.rs`, `brocanth-jobs/src/schedule.rs` | A capability crate creates its own tables at run time (`CREATE TABLE IF NOT EXISTS`). The project's `migrations/` holds the developer's history: `model` migrations and `rls make` policies. |
| Goldens | `crates/brocanth-cli/tests/golden/*.txt`, `brocanth_scaffold::testing::golden` | A whole project as one text, `===== <path> =====` per file. Blessed with `BROCANTH_BLESS=1`. Old goldens stay in git history. |

Two facts shape the design more than any other:

1. **The crate version does not move.** Every workspace crate takes
   `[workspace.package] version = "0.1.0"`. A generated project takes
   brocanth by `git = "https://github.com/DHHwasRight/brocanth.git"` with
   no `rev`, and `Cargo.lock` pins the commit. The CLI installs from a
   checkout (`cargo install --path crates/brocanth-cli`). So two CLIs one
   month apart both say `0.1.0`, and the templates between them differ.
   `docs/modules.md` already says so: "The version does not say what
   changed."
2. **The generator is the one source of what a module writes.** `add` and
   `remove` regenerate and diff. They never read the `files` list. This
   design keeps that rule: the upgrade also regenerates and diffs. What it
   adds is a record of **what the generator wrote last time**, so it can
   tell "the developer edited this" from "the generator changed this".

## 2. Goals and non-goals

Goals:

1. **The project says which code wrote it.** Per module, a revision
   number that changes when the module's output changes.
2. **"Unedited" survives a brocanth bump.** A file that holds what the
   generator wrote last time is unedited, whichever generator wrote it.
   `add`, `remove` and `upgrade` all use this one test.
3. **One command shows the change, per module.** `brocanth upgrade`
   prints a report by default and writes nothing.
4. **It applies what is safe.** Unedited theirs files, owned files with a
   good digest, and missing config keys, dependencies and features. It
   never overwrites an edit and never rewrites a config key.
5. **It says what it cannot do.** A module declares the steps a
   regeneration cannot find: a command to run, a default that changed, a
   manual note. Each prints with a `help:` line.
6. **It merges on request.** With `--merge`, an edited file whose base it
   can prove gets a three-way merge.
7. **An agent can drive it.** `--json` gives the same report as data, and
   `AGENTS.md` tells an agent to read it.
8. **A test proves it.** An old golden, upgraded, equals a fresh
   generation of the same modules.

Non-goals:

- **Moving the brocanth dependency.** `cargo update -p brocanth` stays the
  developer's act. The upgrade reads `Cargo.lock` and warns when the
  project builds other brocanth code than the CLI writes for (MV17).
- **Building, running or connecting.** The CLI writes files. It does not
  run `cargo`, `migrate up` or `rls make` (MV14). Same rule as `check`.
- **Changes to the developer's code that calls brocanth.** An API change
  is a compile error and a changelog line, not a scaffold step.
- **Downgrades.** A project at a newer revision than the CLI is refused
  with a `help:` line to install the newer CLI.
- **Fetching old generators.** The upgrade never builds or downloads an
  old CLI (MV10).
- **Module renames and splits beyond the record.** The CLI keeps its own
  record upgrades (`upgrade_record`). The upgrade runs them first (MV19),
  but this design adds no general rename machine.
- **Per-file attribution of changes inside a shared file.** `Cargo.toml`
  and `config/*.toml` stay add-only.

## 3. The record

### 3.1 `brocanth.toml`: one number more per module

```toml
# Written by `brocanth`. Do not edit -- `brocanth add`, `brocanth remove` and `brocanth upgrade` rewrite this file.
# Change the module list with `brocanth add` and `brocanth remove`, not here.

[project]
name = "my-blog"
title = "My Blog"
revision = 8            # the core generator: src/main.rs, src/pages/mod.rs, Cargo.toml, ...

[modules]
enabled = ["config", "db", "storage", "storage-fs", "storage-index"]

[modules.storage-index]
version = "0.1.0"       # unchanged: the crate version, for a person
revision = 3            # new: which output of this module the project holds
kind = ["enhancer"]
files = ["src/modules/storage_index.rs", "src/plugins/storage_index/"]
config = ["storage_index"]
crates = ["brocanth-storage"]
adapted_to = ["db", "storage"]

# brocanth-digest: ...
```

`version` stays. It is what a person reads, and what `admin eject` stamps
into each copy. `revision` is what the tools compare (MV1).

### 3.2 `brocanth.lock`: what the generator wrote

A new owned file beside `brocanth.toml` (MV4):

```toml
# Written by `brocanth`. Do not edit -- `brocanth add`, `brocanth remove` and `brocanth upgrade` rewrite this file.
# What the generator wrote into each file, so a later run can tell your edit from a change of brocanth. Commit it.

format = 1
generator = "0.1.0+ddf45a7a"   # CLI version and the commit it was built from

[files]
"src/pages/mod.rs" = { hash = "c685d75bfefeefb8", by = ["brocanth", "admin"] }
"src/pages/index.rs" = { hash = "1b0e6a9d2f774c10", by = ["brocanth"] }
"src/plugins/storage_index/mod.rs" = { hash = "8e21f0c3aa5b9d47", by = ["storage-index"] }
"src/modules/storage_index.rs" = { hash = "f00d3c2b19e84a65", by = ["storage-index"] }

[pending]
"storage-index@3" = "run `brocanth rls make <name>`, then `migrate up`, before you set `[storage_index] sweep_after`"

# brocanth-digest: ...
```

- **`[files]`** has one row per **theirs** file the generator wrote. The
  hash is of the generator's text, never of the developer's (MV5). Owned
  files are not listed: their digest line is their record. Shared files
  are not listed: they are add-only (MV12). `migrations/mod.rs` is not
  listed: the `migrate` tool owns it.
- **`hash`** is FNV-1a 64, the function `owned::digest` already uses
  (MV6).
- **`by`** names the modules that wrote into the file: the scaffold's
  writer for a module file, the slot owners for a slot, `brocanth` for
  what `create.rs` writes itself. The report groups by it.
- **`[pending]`** holds the manual steps the last `--apply` printed and
  nobody has marked done (MV16).
- **`generator`** comes from a `build.rs` in `brocanth-cli` that reads
  `git rev-parse --short HEAD` at build time, and `unknown` outside a
  checkout. It is for the report and for MV17.

### 3.3 Who writes the record

| Command | `brocanth.toml` `revision` | `brocanth.lock` `[files]` |
|---|---|---|
| `create` | every chosen module, and the core, at the CLI's revision | every theirs file it writes |
| `add` | the new module at the CLI's revision; the others unchanged (MV18) | rows for the files it writes; rows of files it leaves alone unchanged |
| `remove` | drops the module | drops the rows of the files it deletes |
| `upgrade --apply` | each module whose files and steps are all settled (MV15) | the new generator text's hash for each file it wrote, merged, or found already equal |

### 3.4 A project with no record

A project from before this design has `version` and no `revision`, and no
`brocanth.lock`. The upgrade reads that as **revision 0** for each module
and the core, and **no base** for each theirs file (MV20):

- A file that equals what the installed generator writes is unedited and
  current. Its row is the hash of that text.
- A file that differs is "edited or old: unknown". With `--merge` and a
  git repository, the upgrade looks for a base in git (MV10). Without a
  base it prints the two-way diff as a manual step, as `add` does today.
- The first `upgrade --apply` writes `brocanth.lock` and the revisions.
  Before that, `add` and `remove` work as today.

## 4. What a module version is

A **revision**: a whole number per module, declared on the manifest,
starting at 1. One more number, `[project] revision`, covers the core
generator (what `create.rs` writes outside any module). It goes up by one
each time the module's generated output changes (MV1, MV2, MV3).

```rust
// in the module's scaffold.rs
Manifest::new("storage-index", "a files index in Postgres")
    .revision(3)
```

A module that does not call `revision` is at 1.

Why a revision and not the other two candidates:

- **The crate version** (today's `version`) does not move between two
  commits of the workspace (§1, fact 1). Bumping the workspace version on
  every template change would bump 54 crates for a comment. A crate from
  another repository has the same problem: its own version moves with its
  runtime API, not with its templates.
- **One generator schema number** for the whole CLI changes for every
  module at once. The report could then not say which module changed, and
  a module from another repository could not move it at all.

A revision is cheap, local to the module, and works the same in another
repository. A test holds it to the output (MV3), so it cannot drift.

## 5. How a module declares its changes

Most of a change needs no declaration. The upgrade **computes** the file
changes and the missing config keys: it regenerates and compares, as `add`
does. A module declares only what a regeneration cannot see (MV7):

```rust
Manifest::new("storage-index", "a files index in Postgres")
    .revision(3)
    .upgrade(
        Upgrade::to(2, "the backoffice tab lists files by owner")
    )
    .upgrade(
        Upgrade::to(3, "claims and the unclaimed-upload sweep")
            .run(
                "brocanth rls make <name>",
                "the storage_index role needs UPDATE on brocanth_files (D68, D69)",
            )
            .only_with("rls")
            .run("migrate up", "`rls make` writes the policies and applies nothing")
            .only_with("rls")
    )
```

As built, the `_when` twins are one modifier, `only_with(key)`, on the
step before it (MV38). The real declarations are at revision 1, for a
project from before revisions (MV37).

```rust
// brocanth-scaffold
pub struct Upgrade {
    pub to: u32,                 // the revision this step brings
    pub why: &'static str,       // one line for the report header
    pub steps: Vec<Step>,
}

pub enum Step {
    /// A command the developer runs. The CLI never runs it (MV14).
    Run { command: &'static str, why: &'static str, when: Option<&'static str> },
    /// A default the generator writes changed. The key in the project
    /// keeps its value (MV12); the report shows both values.
    DefaultChanged { section: &'static str, key: &'static str,
                     was: &'static str, now: &'static str, why: &'static str },
    /// A file the module wrote moved. Applied when the old file is unedited.
    Moved { from: &'static str, to: &'static str },
    /// Anything else, as prose.
    Manual { what: &'static str, why: &'static str, when: Option<&'static str> },
}

impl Upgrade {
    pub fn to(revision: u32, why: &'static str) -> Self;
    pub fn run(self, command: &'static str, why: &'static str) -> Self;
    pub fn run_when(self, key: &'static str, command: &'static str, why: &'static str) -> Self;
    pub fn default_changed(self, section: &'static str, key: &'static str,
                           was: &'static str, now: &'static str, why: &'static str) -> Self;
    pub fn moved(self, from: &'static str, to: &'static str) -> Self;
    pub fn manual(self, what: &'static str, why: &'static str) -> Self;
    /// As built (MV38): the step before it applies only with `key`.
    pub fn only_with(self, key: &'static str) -> Self;
}

impl Manifest {
    pub fn revision(self, revision: u32) -> Self;
    pub fn upgrade(self, upgrade: Upgrade) -> Self;
}
```

- `when` names a module key. The step applies only to a project that has
  it, as `rls` above. It reads `Project::has`, as `adapts_to` does. The
  key must be one the manifest names with `adapts_to`, `needs` or
  `parent`; `testing::check_module` fails another.
- `Upgrade::to(n)` for each `n` from 2 to the module's revision must
  exist, even with no steps: its `why` line is the report's header for
  that revision. `testing::check_module` fails a missing one
  (`testing::upgrade_declarations`), a second one for the same `n`, and
  one past the revision.
- The core's steps live in the CLI, in one list beside
  `create::module_version`.
- A module page's "Upgrading" section is generated from the declarations,
  as the manifest table already is (`explain.rs`). One source, so the page
  and the command cannot disagree.

The `Module` trait does not change. The additions are on `Manifest`,
which is where `version`, `tables` and `adapts_to` already live.

## 6. `brocanth upgrade`

### 6.1 The command

```
brocanth upgrade [MODULE]...    report; write nothing (the default)
  --apply                       write the auto changes; record the revisions
  --merge                       with --apply: three-way merge edited files that have a base
  --json                        the report as JSON
  --check                       exit 1 when anything is behind (for CI)
  --done <MODULE@REV>           mark a pending manual step as done
  --force                       refused: an upgrade never discards an edit (MV13)
```

`MODULE` narrows the run to some modules. The core goes with any run that
touches a file it shares. **Not built** (MV28): the command runs on the
whole project. `--merge` is built (phase 6, §6.4).

### 6.2 What it does

1. Read `brocanth.toml` and `brocanth.lock`. Refuse an edited
   `brocanth.toml`, as `add` does. Run the CLI's record upgrades
   (`upgrade_record`, the `src/flags.rs` move) on the record (MV19).
2. Compare each recorded revision with the installed CLI's. A module at
   the CLI's revision, whose files all match, is current.
3. Generate the project with the recorded modules and choices: the same
   inputs `add` reads (the record and `src/modules/`).
4. Classify each path in the new generation and in `[files]`:

| On disk vs record | New text vs record | Class | `--apply` does |
|---|---|---|---|
| owned, digest good | differs | `auto` | rewrite |
| owned, digest bad | differs | `manual` | nothing; prints the diff (as `add`) |
| theirs, equal to recorded hash | differs | `auto` | rewrite |
| theirs, differs from record | equal to record | `yours` | nothing: only you changed it |
| theirs, differs from record | differs | `merge` with a base, else `manual` | with `--merge`: three-way merge (§6.4) |
| absent, in record | still generated | `kept-deleted` | nothing: you deleted it (rule 5 of `add`) |
| absent, not in record | generated | `auto` | write |
| present, not in record | generated, text differs | `manual` | nothing; prints the diff |
| theirs, equal to record | no longer generated | `auto` | delete, then empty directories |
| theirs, differs from record | no longer generated | `manual` | nothing: "the module no longer writes this; delete it or keep it" |
| `Cargo.toml` | new dependency or feature | `auto` | add it (the `add` code path) |
| `Cargo.toml` | spec differs, or a dependency gone | `manual` | nothing; prints the line |
| `config/<env>.toml` | new section or key | `auto` | append it, with its comment |
| `config/<env>.toml` | a key's default changed | `manual` | nothing; prints both values (MV12) |

5. Collect the declared steps for each revision in (recorded, current],
   filtered by `when`, and the `[pending]` rows.
6. Print the report. With `--apply`, write the `auto` rows (and the
   `merge` rows with `--merge`), update `brocanth.lock`, and bump each
   module whose rows are all settled (MV15). Move its new `Run` and
   `Manual` steps into `[pending]`.

Nothing is written when any `--apply` write would fail on a read-only
file or a parse error: the command checks everything first, as `add`
does.

As built (phase 4): the two shared-file `manual` rows of the table above
are not computed (MV29), the receipt in `Cargo.toml` is the generator's (MV36), a manual row settles into `[pending]` (MV34),
and `migrations/` is never written (MV32). The report's real text and
JSON are `crates/brocanth-cli/tests/golden/upgrade.txt` and
`upgrade.json`; the example below shows the classes phases 5 and 6 add.

### 6.3 Example output

A blog made in October with `db`, `storage`, `storage-fs`,
`storage-index`, `storage-routes`, `rls`, upgraded with a CLI from
December:

```
$ brocanth upgrade
my-blog: 3 modules and the core are behind this brocanth (0.1.0+ddf45a7a)

storage-index 2 -> 3: claims and the unclaimed-upload sweep
  auto     src/plugins/storage_index/mod.rs   unedited; rewritten
  auto     config/development.toml            adds [storage_index] sweep_after = 0
  auto     config/production.toml             adds [storage_index] sweep_after = 0
  run      brocanth rls make <name>, then migrate up, before you set `[storage_index] sweep_after`
           why: the storage_index role needs UPDATE on brocanth_files (D68, D69)

storage-routes 4 -> 5: uploads stream (docs/object-storage.md §13)
  merge    src/plugins/storage_routes/mod.rs  edited; base found in git (3f1c2a9)
  manual   RoutesConfig::server_max_body is deprecated and no longer read
           help: delete the call; `src/main.rs` now calls `.with_body_plans(..)`

core 7 -> 8: the generated main takes body plans
  auto     src/main.rs                        owned; rewritten (adds .with_body_plans(..))
  auto     AGENTS.md                          owned; rewritten
  yours    src/pages/mod.rs                   you edited it; brocanth did not change it

warning: Cargo.lock builds brocanth at 77ab12c; this CLI writes for ddf45a7a
  help: run `cargo update -p brocanth` before you build, so the code matches what the CLI writes

5 auto, 1 merge, 1 manual, 1 run. Nothing written.
help: run `brocanth upgrade --apply` to write the 5 auto changes; add `--merge` to merge the 1 edited file
```

After `--apply` without `--merge`, `storage-routes` stays at 4: its
merge row is not settled. `storage-index` goes to 3, and its `run` step
goes to `[pending]`. The next `brocanth upgrade` lists it under "pending"
until `brocanth upgrade --done storage-index@3`.

### 6.4 Edited files: three-way merge

A three-way merge needs the base: the text the old generator wrote. The
upgrade finds it in git and proves it with the hash (MV10):

1. Walk `git log --format=%H -- brocanth.lock brocanth.toml` from the
   newest commit.
2. At each commit, read `git show <commit>:<path>`. The first text whose
   FNV hash equals the recorded `[files]` hash is the base. For a project
   with no lock (§3.4), the candidate is the file at the commit that last
   changed `brocanth.toml`, and it is marked "unverified" in the report.
3. Run `git merge-file -p <ours> <base> <theirs>` with the developer's
   file, the base and the new text (MV11). A clean merge is written. A
   conflict is written with the usual markers and the report says which
   lines; `[pending]` gets "resolve the conflict markers" for the module
   (MV43).
4. Without git, or with no matching commit, the row is `manual` with the
   two-way diff.

After a merge, the lock records the hash of the **new generator text**,
not of the merged file. The merged file then reads as "edited" against
the new base, which is true.

As built (phase 6): the row's class is `merge`, its `diff` is brocanth's
change since the base, and its JSON has `base`, the commit's first eight
characters. `--apply` without `--merge` writes nothing to the file and
holds the module at its revision (MV15). A project with no lock gets no
"unverified" base: each such row is `manual` (MV44). The tests are
`upgrade::tests::an_edit_merges_cleanly_with_its_base_from_git`,
`a_conflicting_edit_is_written_with_markers_and_pends` and
`without_git_or_a_proved_base_an_edit_is_manual`.

## 7. How it fits the rest

### 7.1 `add`, `remove` and `check`

- **One test for "unedited".** `add` and `remove` read `brocanth.lock`
  first: a file that matches its recorded hash is unedited. Only a file
  with no row falls back to today's test, the installed generator's
  text. This closes the hole in `docs/modules.md` §7.
- **A project behind the CLI.** `add` and `remove` refuse while a module
  they would regenerate is behind, with `help: run brocanth upgrade
  first`. One command, one kind of change in the diff (MV18).
- **`check/module-version`** compares revisions, not versions. Its `help:`
  line becomes "run `brocanth upgrade` to see what changed". A new
  `check/upgrade-pending` warns while `[pending]` has rows.
- **`brocanth explain`** shows each module's revision beside its version,
  in text and JSON.

### 7.2 Migrations

The upgrade never writes into `migrations/` and never runs a migration
(MV14):

- A capability crate's own tables change at run time, in the crate
  (`CREATE TABLE IF NOT EXISTS` and its follow-ups). That is the crate's
  job and not a scaffold step.
- A change to the project's migration history (new RLS policies, a model
  change) is a `Run` step: `brocanth rls make <name>`, `migrate make
  <name>`, then `migrate up`. Those tools own the file names, the stamps,
  `migrations/schema.json` and `migrations/rls.json`. A file the upgrade
  wrote there would collide with them.

### 7.3 Goldens and `mise run generated`

- Every golden gets `brocanth.lock` and the `revision` lines. One bless,
  then they move with the generator, as today.
- `mise run generated` needs no new job. An upgraded fixture must equal a
  fresh generation (§8), and the golden shapes already build and test
  the fresh generation.
- The CLI's own golden of the report text (`tests/golden/upgrade.txt`)
  keeps the output from drifting.

### 7.4 LLM authoring

The generated `AGENTS.md` gets one section (owned, so `upgrade` rewrites
it like the rest):

```markdown
## After brocanth changes

Run `brocanth upgrade --json` and read every row before you change code.
- `auto` rows: run `brocanth upgrade --apply`.
- `merge` rows: run `brocanth upgrade --apply --merge`, then resolve each
  conflict marker it leaves.
- `run` and `manual` rows: show them to the person. Do not run a database
  command without them. Mark each one done with `brocanth upgrade --done
  <module>@<rev>`.
Never edit `brocanth.lock` or `brocanth.toml` by hand. Then run the tests.
```

`docs/llm-authoring.md` gets the same rule. The JSON has one object per
row: `module`, `from`, `to`, `class`, `path` or `command`, `why`,
`help`, and for `merge` the `base` commit. An agent reads the classes, not
the prose.

## 8. Tests

| What | How | Where |
|---|---|---|
| An old project upgrades to the current one | A fixture is an **old golden**, copied from git history (`git show <rev>:crates/brocanth-cli/tests/golden/db.txt`). The test writes it to a temporary directory, runs `upgrade --apply`, and compares the snapshot with a fresh `generate` of the same modules. Equal, byte for byte, `brocanth.lock` included. Three fixtures: `db` from `ddf45a7a` (no lock: the adoption path), `everything` from `8dc37e6f` (a lock; MV33), `default` from `f1d99a00` (a lock; MV48). | `crates/brocanth-cli/tests/upgrade/*.txt`, a test in `commands/upgrade.rs` |
| An edit survives | The same fixture with one edited theirs file and one edited owned file. The edited theirs file is unchanged and reported; the owned one is refused with the diff. | same |
| A deleted file stays deleted | The fixture without `src/pages/about.rs`. The upgrade does not write it back. | same |
| A merge | A temporary git repository holds the fixture in one commit, then an edit. `--merge` writes the clean merge; a conflicting edit gets markers and stays `manual`; with no git, a `manual` row. | same |
| The revision moves with the output | `tests/revisions.toml` holds, per module and for the core, the revision and a fingerprint: the hash of the files the module writes in its alone shape (its `needs` and itself) and in each golden shape that holds it. A changed fingerprint at the same revision fails with `help: bump .revision() and add Upgrade::to(n, ..)`. `BROCANTH_BLESS=1` writes the new fingerprint only after the bump. As built, the shapes are the alone shape and the alone shape plus each `adapts_to` module, not the golden shapes (MV39). | each module crate's `tests/revisions.toml` (its own modules, checked in its `tests/scaffold.rs`), and `crates/brocanth-cli/tests/revisions.toml` for the core and the modules without one (since 2026-12-28, docs/tooling.md "Two suites"); a module crate outside the repository gets the same through `brocanth_scaffold::testing::revisions` |
| Each declared step applies | Per module with steps: a project at the old revision lists the step; with the `when` module absent, it does not. | the module's scaffold tests |
| The report | The golden of the text and of the JSON for one fixture. | `tests/golden/upgrade.txt`, `upgrade.json` |
| `add` after a template change | A file written by the old text, recorded in the lock, is unedited for `add`. | `commands/add.rs` |

The fixture-equals-fresh test is the contract. If it fails, either the
upgrade missed a change, or a change needs a declared step.

## 9. Decisions

| # | Decision | Reason | Rejected |
|---|---|---|---|
| MV1 | A module's version for the tools is a **revision**, a whole number on the manifest, starting at 1. `version` stays for people. | The crate version does not move between workspace commits (§1). A number per module says which module changed. | Crate version: constant at `0.1.0`. One generator schema number: every module changes at once, and another repository cannot move it. A content hash as the version: says "different", never "older" or "newer", so steps cannot be ordered. |
| MV2 | The core generator has its own revision, `[project] revision`. | `create.rs` writes files outside any module (`src/pages/mod.rs`, the starter pages, `Cargo.toml`). Their changes need a home in the report. | Attribute core files to `config`: wrong when `config` is not chosen. |
| MV3 | A test holds each revision to the module's output by fingerprint. A changed output at the same revision fails. | A number nobody is forced to bump drifts. The failure is the moment to ask "does an old project need a step?". | Bump only when a step is needed: the report then hides real file changes behind an unchanged number. |
| MV4 | File hashes live in a new owned file, `brocanth.lock`. | `brocanth.toml` is "what this project is made of", and agents read it as the summary. A hash per file is churn on every add. Same split as `Cargo.toml` and `Cargo.lock`. | Inline in `brocanth.toml`: one file fewer, a noisy summary (question 1). |
| MV5 | The lock records the hash of the **generator's** text, never the developer's. | The question is "did a person change this since the generator wrote it". The developer's text answers nothing. | Record the disk text after each run: a merge would then hide the edit. |
| MV6 | The hash is FNV-1a 64, `owned::digest`. | One function for "did a person change this". No adversary: a person who wants to fool the check can pass `--merge` anyway. | SHA-256: a dependency in the CLI for no gain here. |
| MV7 | A module declares only what regeneration cannot find: commands, changed defaults, moves, prose. File and key changes are computed. | The generator is the one source of what a module writes (§1, fact 2). A declared file list would drift from it. | Declared patches per revision: two sources of one truth, and every template change needs a hand-written patch. |
| MV8 | The command is `brocanth upgrade`. | Next.js names the same act `next upgrade` (`docs/framework-gaps.md`, N43), and the module pages already head the notes "Upgrading". | `update`: confused with `cargo update`, which moves the lock. `sync`: says nothing about direction. `migrate`: the project's migration command. |
| MV9 | The default is a report. `--apply` writes. | An upgrade touches many files at once. The developer, or the agent, reads first. | Apply by default with `--dry-run`: one forgotten flag rewrites a project. |
| MV10 | The merge base comes from git, proved by the recorded hash. | No copy of the generated tree in the project, no network, no old CLI. The hash makes a wrong commit harmless: it does not match. | `.brocanth/base/`, a copy of every generated file: an agent that greps the project finds every file twice, and edits the wrong one. Build the recorded CLI from its commit: minutes, a network, a toolchain. Patch file for `git apply -3`: needs git too, and adds a file to clean up (question 2). |
| MV11 | The merge runs `git merge-file`. | The base came from git, so git is present. No new dependency. Developers know the markers. | `diffy::merge`: a dependency for a path that already needs git. A merge of our own: diff3 is easy to get wrong. |
| MV12 | Shared files are add-only: missing dependencies, features, sections and keys. A changed default is a `manual` row with both values. | `brocanth add` never rewrites a key, and the docs promise it. A config value is a deployment decision even when it equals the old default. | Rewrite a key that still holds the old default: breaks the promise, and a reviewed value looks the same as an untouched one (question 8). |
| MV13 | No `--force`. | `add --force` discards one edit the developer has seen. An upgrade spans many files; a flag that discards all of them is a foot-gun for an agent. | `--force` as in `add`. A developer who wants the new text deletes the file and runs again: a deleted file not in the record is written. |
| MV14 | The upgrade runs no project command and writes no migration. | The CLI writes files and links nothing (`check.rs`). `rls make` and `migrate` own `migrations/`. A database command needs the person. | Run `rls make` for the developer: it needs the project built, and its output is a migration someone must review. |
| MV15 | A module's revision moves only when all its rows are settled. | A half-upgraded module recorded as current would hide the rest at the next run. | Move every module on `--apply`: the unsettled merge vanishes from the report. |
| MV16 | Manual and run steps go into `[pending]`, cleared with `--done <module>@<rev>`. | After `--apply` the revision has moved, so the step would never print again. A pending row keeps it visible to the next person and to `check`. | Print once: lost in a terminal scroll (question 6). |
| MV17 | The upgrade reads the brocanth commit from `Cargo.lock` and warns when it differs from the CLI's build commit. | The generated code calls the API of the CLI's commit. An old lock fails to compile in ways the report cannot explain. | Run `cargo update` for the developer: a network call and a lock change nobody asked for. |
| MV18 | `add` and `remove` refuse while a module they regenerate is behind, with `help: run brocanth upgrade first`. | One command, one kind of change: a reviewer sees an add, not an add mixed with an upgrade. | Upgrade in passing: today's hole, made silent (question 4). |
| MV19 | `brocanth upgrade` runs the CLI's record upgrades (`upgrade_record`, the `src/flags.rs` move) first. | They are upgrades. One place to find them. `add` and `remove` keep calling them until phase 4 lands, then the refusal of MV18 sends the developer to `upgrade`. | Keep them only in `add` and `remove`: an old project that never adds anything never gets them. |
| MV20 | A project with no record starts at revision 0, and a file with no row has no base. The first `--apply` writes the lock. | Nothing can prove what an old generator wrote. Treating unknown as edited is the safe direction, as `add` does today. | Assume the old text equals today's: overwrites an edit. |
| MV21 | An unedited `src/modules/<key>.rs` (equal to its recorded hash) is rewritten like any theirs file. An edited one is never touched. | Rule 4 of `add` ("written once") existed because nothing recorded what was written. With the hash, an unedited module file holds no choice, so a rewrite loses nothing and brings new options. | Keep "written once": every new option of a module stays a manual step forever (question 5). |
| MV22 | A module page's "Upgrading" section is generated from the `Upgrade` declarations. | The note and the command cannot disagree. Today's note in `storage-index.md` becomes the first declaration. | Keep hand-written notes: two sources. |
| MV23 | Until phase 4, `add` and `remove` record every module, and the core, at the CLI's revision, as they record `version` today. "The others unchanged" (§3.3) arrives with the MV18 refusal. | `brocanth.toml` is owned and regenerated whole, and without the refusal `add` already rewrites the other modules' unedited files with the current text (phase 2). The lock keeps the per-file truth: a file `add` left alone keeps its old row, so `upgrade` still sees its base. Holding old revisions would leave `check/module-version` warning with no command to clear it until phase 4. | Patch the old revisions back into `brocanth.toml`: a warning nobody can act on for three phases. |
| MV24 | The lock's `generator` holds the commit only from the installed CLI. The unit tests and `brocanth_cli::testing` (goldens, `testing::build`) write the version alone, `0.1.0`. `build.rs` reads `git rev-parse --short=8 HEAD`, and reruns when `HEAD` moves. | A golden that held the commit would change with every commit, and so would the lock's digest. | Normalize the line in each golden after the fact: the golden's digest would then not match its text. |
| MV25 | `by` is a difference, as the record's `files` is: `brocanth` when a project with no module writes the file, then each module whose absence changes or removes it. `brocanth` alone when no single absence changes it. | The generator does not track which module wrote which line of a file it assembles from slots. Generating without each module is what `files` already does; the two share one pass. | Slot owners per file: `create.rs` does not record which slots fill which file. |
| MV26 | A `--<module>.<option>=VALUE` choice is not in the hash: the row holds the generator's text without it. | MV5. A choice is the developer's: `remove` keeps a module file that holds one, so a re-add finds it. A hash of the chosen text would make `remove` delete it. | Hash the text as written: the choice would read as unedited and be lost. |
| MV27 | A file is unedited when it matches its row **or** equals what the installed generator writes for the recorded modules, row or not. §7.1 said the second test applies only to a file with no row. | That text can be written again, so rewriting or deleting a file that holds it loses nothing. A row that does not match then never refuses a file the generator could reproduce: a developer who applied a change by hand to the exact new text, or a row a command left at the old base. Migrations kept by an earlier `remove` are still never rewritten. | Lock row only, when a row exists: refuses files that hold the generator's own text. |
| MV28 | `brocanth upgrade [MODULE]...` is not built: the command runs on the whole project. | The owned files (`src/main.rs`, `src/modules/mod.rs`, `AGENTS.md`) come from one generation of every module. Writing them for all modules and the theirs files of a few leaves owned files that name code nobody wrote. | Filter the rows by module: a project that does not build. |
| MV29 | A shared file reports only what `--apply` adds: dependencies, features, keys, sections, `[[bin]]`. A changed default and a dependency spec that differs are not computed. | Without the old generator's text, a value that differs from the new default cannot be told from a value the developer chose. A computed row would flag every `url` and every pinned `rev`. A changed default is a declared step (`Step::DefaultChanged`, phase 5). | Compare each value with the new default: noise on every project. |
| MV30 | `--check` exits 1 while a revision is behind, or an `auto`, `manual` or `pending` row is left. `yours` and `kept` rows do not count. | CI asks "does this project hold what this brocanth writes, with nothing left to do". A pending step is work nobody marked done. | Fail only on a revision behind: a project at the right revision with files that differ (before the fingerprint test of phase 5) would pass. |
| MV31 | The report shows `yours` and `kept` rows only in a module, or the core, that is behind. A manual row's diff is a line diff (longest common subsequence) of the file on disk against the new text. | A `yours` row is true for as long as the edit lives, so it would print on every run of a current project. Without a base there is no "brocanth's change" to show, and the head-and-tail diff of `owned::diff` prints the whole file when the edit sits at one end. | Every `yours` row on every run. `owned::diff`, whose output `add` and `remove` keep. |
| MV32 | `brocanth upgrade` never writes into `migrations/`: a generated migration that differs, or that the project lacks, is a `manual` row with `help: migrate make <name>`. `migrations/mod.rs` has no row. | MV14. A migration may already have run against a database; a rewritten one would diverge from it. | Write a missing migration: the `migrate` tool owns the names and `migrations/mod.rs`. |
| MV33 | The `everything` fixture comes from `8dc37e6f`, not `ddf45a7a`. `default` and `db` stay at `ddf45a7a`. A second test takes the `everything` fixture without its lock. | Between `ddf45a7a` and `main`, two module files of `everything` changed (`i18n.rs`, `middleware_csrf.rs`). Without a lock, MV20 makes each a `manual` row, so that fixture cannot equal a fresh generation. `8dc37e6f` is the first commit whose `everything` lock matches its text (at `99277b8f` the `i18n.rs` row was stale). The test without the lock covers the adoption path on those two files. | Hold the fixture to `ddf45a7a` and accept manual rows: then no fixture tests the lock path on a changed theirs file. |
| MV34 | `--apply` settles a `manual` row on a file of the developer's: the module's revision moves, and `[pending]` gets one row per `<module>@<rev>`, its steps joined by `; `. The lock keeps the file's old row, so the report shows the row and its diff until `--done <module>@<rev>`, which moves the row to the new generator's text (or drops it, for a file brocanth no longer writes). An edited **owned** file does not settle: the core keeps its revision. | Without a base (phase 6, or no git) a manual row never settles. MV15 would then hold the module behind forever, and MV18 would refuse every `add` and `remove`. `[pending]` keeps the step visible, which is MV15's reason. An owned file is different: `add` and `remove` refuse its edit too, so the developer must move the edit out either way. `[pending]` holds one string per key in format 1, so several steps share it. | Hold the revision until the file equals the new text: the developer loses their edit or stays stuck. Move the lock row on `--apply`: the diff is lost after one run. |
| MV35 | The MV18 refusal also covers a record upgrade that is due: a `storage` with no backend, an old `src/flags.rs`. `add` and `remove` no longer run them. With the refusal, MV23 needs no change: every module is at the CLI's revision when `add` runs, so "the others unchanged" holds. | MV19: one place for upgrades. A record upgrade inside an add is the mixed diff MV18 refuses. | Keep the record upgrades in `add` and `remove`: two paths for one change. |
| MV36 | `--apply` rewrites the receipt in `Cargo.toml` (the `# Not here, because nothing asked for it:` block above `[dependencies]`, one line per capability the project lacks) to the generator's lines, as an `auto` row: replaced where it is, put in above `[dependencies]` where the project has none, taken out where the generation has none. Every other byte of the file stays add-only (MV12, MV29). | The receipt follows from the module list alone, like an owned file: it is the generator's text, not the developer's. Each new brocanth module adds a line to it, so an add-only upgrade left every old project unequal to a fresh generation (`image-avif` did, for the `db` fixture). It is the only generator-written region of a shared file: a config comment arrives with the key it documents, which add-only already handles. | Leave the receipt alone: every new module breaks the fixture contract of §8. Rewrite all of `Cargo.toml`: discards the developer's dependencies and pins. |
| MV37 | `Upgrade::to(1, ..)` is allowed: it holds the steps for a project at revision 0, from before revisions. The `storage-index` (`rls make`) and `storage-routes` (`server_max_body`) notes are declared there. | Both changes came before revisions (2026-12-05, revisions 2026-12-06), so a project at revision 1 already has them. Bumping the two modules to 2 for an output that did not change would ask every new project to run steps it does not need. | Bump to 2 and declare there: a step for projects that already hold the change. |
| MV38 | "Only with module X" is one modifier, `.only_with(key)`, on the step before it, for every kind of step. `run_when` and `manual_when` are not built. | One method instead of a twin per step kind, and `default_changed` and `moved` get it too. | A `_when` twin of each builder: four more methods. |
| MV39 | The fingerprint is the multiset of lines the module adds and takes away, per file, in its alone shape and in that shape plus each module it `adapts_to`; not in the golden shapes. A child the module cannot stand without (`storage-fs` of `storage`) goes with it, so in the alone shape its lines count as the parent's; a pair whose removal also takes the adapted module is skipped. The core's fingerprint is a project with no module, without the `Cargo.toml` receipt. | In a golden shape, removing `config` or `commands` changes every other module's settings code, so their fingerprints would move on every change of any module, and a revision bump would land on a module nobody touched. A multiset does not move when the core or a neighbour moves the module's lines. The receipt grows with each new module (MV36). The goldens still hold the whole output. | The golden shapes of §8: false failures on unrelated modules. A positional diff: a core change moves every module. |
| MV40 | The fingerprint test is `revisions::tests::revision_fingerprints_generator_writes_one_output_per_revision`: its name holds `generator_writes`, so the CLI's bless records a bumped revision with the goldens. A bless never records a changed output at the same revision. | One bless command after a generator change, as today. A bless that recorded any change would make MV3 a formality. | Its own bless command: one more step to forget. |
| MV41 | A declared `Run` step is a `run` row, and a `Manual` or `DefaultChanged` step a `manual` row with no path; each carries `step = <module>@<n>` of the revision that declared it, and `why`, and `--apply` records it in `[pending]` under that key. A `Moved` step is no row of its own: it names the new path on the old file's row, which belongs to the module that moved it. | The pending key says which revision asked for the step, as `storage-index@3` in §6.3. An unedited old file is deleted and the new one written by the computed rows; only an edit needs words. | A `moved` class: a row that says what the file rows already show. |
| MV42 | The generated "Upgrading" section is a block of its own, `<!-- generated: upgrading -->`, above `## Decisions` or `## Read more`, only on a page whose manifest declares an upgrade. A hand-written `## Upgrading` heading fails `docs_check`. | A page without declarations stays as it is, and the capabilities table does not grow a row on every page. | A row in the capabilities table: 99 pages change, and a revision bump touches the table. |
| MV43 | A conflicting merge settles its module, as a manual row does (MV34): the file is written with the markers, the revision moves, and `[pending]` gets "resolve the conflict markers `git merge-file` left in `<path>`" under `<module>@<rev>`. §6.4 said the row "stays `manual`". | After the merge the markers are in the file and the lock holds the new base, so a second run has nothing more to merge; only the person can finish it. Holding the revision would make MV18 refuse every `add` until the markers go, with no command to say so. `[pending]` keeps the step visible, and `check/upgrade-pending` warns. | Hold the revision until the markers go: the upgrade cannot tell a resolved file from an edit. |
| MV44 | A project with no lock has no merge base: its edited rows are `manual`. §6.4 step 2 offered the file at the last commit of `brocanth.toml` as an "unverified" base. | Without a hash nothing proves that text is the generator's. When the developer's edit is in that commit, the base equals their file, and `git merge-file` returns brocanth's text with the edit gone and no conflict. The first `--apply` writes the lock, so the next upgrade has a proved base. | The unverified base, marked in the report: a silent loss of an edit for a word in a report. |
| MV45 | The `AGENTS.md` section and the headers of `brocanth.toml` and `brocanth.lock` that name `brocanth upgrade` are core revision 2, with `Upgrade::to(2, ..)` and no step. The other owned files keep their header. `brocanth explain` shows the revision this CLI writes, not the project's record. | Both change the core's output, so MV3 asks for the bump. An owned file is an `auto` row, so no step is needed. The two record files are the ones a person or an agent is tempted to edit when a module is behind; the other headers already name a command that rewrites them. The record's revision is `brocanth upgrade`'s report, and `explain` reads the CLI's manifests. | Every owned header names `upgrade`: every golden and every project churns for no new fact. |
| MV46 | A neighbour that changes how the core writes a module's lines moves the module's revision too. `mail` 2 made the route-table test in `src/pages/mod.rs` list routes as `String`s, so `impersonate`'s `/impersonate` lines changed form and `impersonate` went to 2. | The fingerprint counts the lines a module's presence adds (MV39). A line that changed text is a changed output, whoever caused it, and a project at the old revision holds the old text. | Strip the formatting from the fingerprint: a rule per slot, and a real change of form would pass unseen. |
| MV47 | Every fingerprint, a module's and the core's, leaves out what follows from the registry: the receipt in `Cargo.toml` and the `**Absent:**` line of `AGENTS.md` with that file's digest. MV39 left the receipt out of the core's only. | `debug-reload`, the first module added after the fingerprint test, moved every other fingerprint: each project's `**Absent:**` line and digest named one module more, and the receipt's column width followed the longest absent key (`notifications`). An upgrade rewrites all three without a step (MV36, and `AGENTS.md` is owned), so no project at an old revision holds stale text a step must fix. The change of rule re-recorded every fingerprint once, at the same revisions; a run without `debug-reload` and a run with it then differ by its own line only. | Bump every module for a new neighbour: each project would be told to upgrade for nothing. Leave the lines in: each new module repeats that. |
| MV48 | The `default` fixture comes from `f1d99a00`, with a lock, not from `ddf45a7a`. `db` stays at `ddf45a7a` and keeps the adoption path. | `docker` 3 and `ci-github` 2 pin the images and the actions, so the `default` Dockerfile and ci.yml changed. Without a lock, MV20 makes each a `manual` row, so the `ddf45a7a` fixture cannot equal a fresh generation. `f1d99a00`, from before the pins, has a lock that proves both files unedited. | Hold the fixture at `ddf45a7a` and accept manual rows: the contract test then checks nothing for `default`. A step that knows the old text: a second record of what brocanth wrote, beside the lock. |

## 10. Questions for the owner

1. **Where do the file hashes live?** Recommended: a new owned file,
   `brocanth.lock` (MV4). Trade-off: one more file at the project root.
   The other choice, a `[files]` table in `brocanth.toml`, keeps one file
   but puts 50 to 150 hash lines into the file an agent reads as the
   project's summary.
2. **Where does the merge base come from?** Recommended: git history,
   proved by the hash (MV10). Trade-off: no merge for a project outside
   git, or one whose generated files were edited before the first commit;
   those get a two-way diff. A `.brocanth/base/` copy works everywhere and
   doubles every generated file in the tree.
3. **Must every output change bump the revision?** Recommended: yes,
   enforced by the fingerprint test (MV3). Trade-off: a comment fix in a
   template costs a one-line bump and an `Upgrade::to(n, "why")`. The
   other choice bumps only when a step is needed, and the report then
   shows file changes under an unchanged number.
4. **What do `add` and `remove` do on a project behind the CLI?**
   Recommended: refuse with `help: run brocanth upgrade first` (MV18).
   Trade-off: one more command before an add after each bump. The other
   choice upgrades in passing and mixes two changes in one diff.
5. **May an upgrade rewrite an unedited `src/modules/<key>.rs`?**
   Recommended: yes (MV21). Trade-off: it changes rule 4 of
   `docs/modules.md` §7. The other choice keeps the rule and makes each
   new module option a manual step.
6. **How are manual steps tracked?** Recommended: `[pending]` in the
   lock, cleared with `--done` (MV16). Trade-off: one more flag, and a
   row the developer must clear. The other choice prints each step once.
7. **The name.** Recommended: `brocanth upgrade` (MV8). Trade-off: none
   known; `update` and `sync` are the alternatives.
8. **A changed config default.** Recommended: report both values, never
   rewrite (MV12). Trade-off: a project keeps an old default until the
   developer acts. The other choice rewrites a value that still equals
   the old default, and breaks "`add` never rewrites a key".

## 11. Phases

| Phase | Work | Gate | Hours |
|---|---|---|---|
| 1 | **Built.** The record. `Manifest::revision`, `[project] revision`, `brocanth.lock` written by `create`, `add` and `remove` (`[files]`, `generator` from a `build.rs`). `Project` reads both. `check/module-version` compares revisions. Bless every golden once. | Goldens hold the lock and the revisions; `add` then `remove` round-trips the lock (`remove::tests::add_then_remove_round_trips_the_lock`); `cargo nextest run -p brocanth-cli`; clippy. | 6-8 |
| 2 | **Built.** One "unedited" test (`lock::unedited`, MV27). `add` and `remove` read the lock first and fall back to the installed generator for a file with no row. | A test changes a template between two runs: the file written by the old text is unedited for `add` and `remove` (`remove::tests::a_file_an_older_template_wrote_is_unedited_for_add_and_remove`). The `docs/modules.md` §7 hole is closed in its text. | 4-6 |
| 3 | **Built.** The report. `commands/upgrade.rs`: generation, the classes of §6.2, declared steps (empty for now), `Cargo.lock` commit check, text and `--json`, `--check`. Adoption of a project with no lock. | Unit tests per class (`upgrade::tests::each_class_is_found_and_only_the_auto_rows_are_written`); the report golden for the `ddf45a7a` `db` fixture (`tests/golden/upgrade.txt`, `upgrade.json`); no file written. | 8-10 |
| 4 | **Built.** `--apply`. Writes the auto rows through `add`'s writers (owned, theirs, shared), updates the lock, bumps settled modules, `[pending]` and `--done`. MV18 refusal in `add` and `remove`. Record upgrades move in (MV19). `check/upgrade-pending`. | The three fixtures of §8 upgrade to a fresh generation, byte for byte (`upgrade::tests::the_*_upgrades_to_a_fresh_generation`); the edit, delete and refusal tests; the full CLI test suite. | 8-10 |
| 5 | **Built.** Steps. `Upgrade` and `Step` in `brocanth-scaffold`; `check_module` checks the `to` chain (`testing::upgrade_declarations`). Port today's notes: `storage-index` (rls), `storage-routes` (`server_max_body`, D102), both at revision 1 (MV37). Generated "Upgrading" sections (MV22, MV42). The fingerprint test (`crates/brocanth-cli/tests/revisions.toml`, MV39, MV40) and, for a module crate, `brocanth_cli::testing::fingerprints` with `brocanth_scaffold::testing::revisions`. | An unbumped output change fails the fingerprint test (`testing::tests::an_output_change_without_a_bump_fails_even_with_a_bless`, and by hand on `storage-index`); each ported step shows with its `when` module and hides without it (`upgrade::tests::a_declared_step_shows_with_its_module_and_hides_without_it`, `a_moved_file_and_a_changed_default_are_reported`); `docs_check` passes. | 6-8 |
| 6 | **Built.** `--merge`. Base search in git, proof by hash, `git merge-file`, conflict reporting. | Tests in a temporary git repository: a clean merge, a conflict, no git, a commit whose text does not match the hash. | 5-7 |
| 7 | **Built.** Docs. `AGENTS.md` section (core revision 2, MV45), `docs/llm-authoring.md`, `docs/module-authoring.md` (`revision`, `upgrade`), `docs/tooling.md` check table, `docs/modules.md` §7 rewritten to point here, a row in `docs/framework-gaps.md`, this page to "accepted and built". | `docs_check`; the readme test; a scoped `mise run generated` on the golden shapes. | 2-3 |
| | Total | | 39-52 |

Phases 1 and 2 ship alone: they fix today's false "edited" after a bump,
with no new command. Phase 3 needs 1. Phase 4 needs 2 and 3. Phases 5
and 6 need 4 and do not depend on each other. Phase 7 closes.
