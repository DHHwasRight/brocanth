# `db-embedded-prod`

A Postgres server started from the binary, in production too: one binary, one data directory, an archive pinned by hash.

The wizard shows it under the database, in the Data question:
*Postgres inside the binary, in production too*.

| | |
|---|---|
| Categories | **Enhancer** |
| Wizard question | Data |
| Default | off |
| Presets | none |
| Part of | [`db`](db.md), off until you tick it |
| Conflicts | [`db-embedded`](db-embedded.md): both start the server of `[db_embedded]`; this one adds the production rules, so keep one; [`static`](static.md): this module needs a running server |
| Outside the runtime | no |
| Development only | no: `brocanth check --deploy` accepts it |
| Crates | `brocanth-db` (feature `embedded`) |
| Without it | the pool opens on `[db] url`, a server you run |

<!-- generated: capabilities -->
## Capabilities

Generated from the manifest; do not edit. `docs_check` compares it. After a manifest change, run `BROCANTH_BLESS=1 cargo test -p brocanth-cli --bin brocanth -- docs_check`.
An option is set at build time in `src/modules/db_embedded_prod.rs`. A setting is read at run time from these layers, lowest first: the default, the module file, the config file (with a `ConfigSource`), the environment, the flags.

| | |
|---|---|
| Needs | none |
| After | none |
| Provides | none |
| Requires | none |
| Uses | none |
| Adapts to | [`commands`](commands.md): `db-backup`, `db-restore` and `db-upgrade` commands: a dump, its restore, and a major upgrade of the cluster |
| Contributes | `AgentsSection` `db-embedded-prod`: the database runs in the binary, in production too |
| Collects | none |
| Exports | none |
| Hooks | none |
| Options (build time) | none |
| Settings (run time) | `[db_embedded]`: `dir`, `port`, `database`, `timeout`, `archive`, `listen`, `socket_dir`, `superuser_password` (secret), `superuser_password_previous` (secret), `app_password` (secret), `shared_buffers`, `max_connections`, `work_mem`, `log_rotation_age`, `log_rotation_size`, `server_settings`, `upgrade`, `upgrade_archive` |
<!-- end generated: capabilities -->

It is the explicit production opt-in of [`db-embedded`](db-embedded.md),
for a first experiment or a single-binary deploy: the binary and one data
directory are the whole install, close to PocketBase. It is never a
default. The decisions and their reasons are in
[Embedded Postgres in production](../embedded-postgres-production.md).

## Opt in and deploy

```
brocanth create my-app --with config,db,db-embedded-prod,commands
# or, from the development module:
brocanth remove db-embedded && brocanth add db-embedded-prod
```

Build one binary that carries the Postgres archive. The build checks the
file against the SHA-256 pinned in `brocanth-db`, and fails on a wrong one:

```
curl -fsSLo postgresql.tar.gz \
  https://github.com/theseus-rs/postgresql-binaries/releases/download/18.7.0/postgresql-18.7.0-x86_64-unknown-linux-gnu.tar.gz
echo "53ca01952cb581145e4fb16b6b3b675da345a82879f350707b9f65863a0642f4  postgresql.tar.gz" | sha256sum -c
BROCANTH_POSTGRES_BUNDLE=$PWD/postgresql.tar.gz cargo build --release
```

Run it as a user that is not root, on a directory that survives a restart:

```
MY_APP_ENV=production ./my-app serve --db_embedded.dir=/var/lib/my-app
```

Without the bundle, copy the archive in and name it with
`--db_embedded.archive=<file>`; the start checks it against the pin.

## With `docker`

With the [`docker`](docker.md) module too, the generated Dockerfile does
the bundle build. Nothing to add by hand:

```
brocanth create my-app --with config,db,db-embedded-prod,commands,docker
docker build -t my-app .
docker run --rm -p 3000:3000 -v my-app-data:/var/lib/my-app my-app
```

- One `FROM scratch` stage per platform (`amd64`, `arm64`) fetches the
  glibc archive with `ADD --checksum=sha256:<pin>`; the build uses the one
  of its `TARGETARCH`. The version and the hashes are the ones of
  `crates/brocanth-db/src/embedded_pins.rs` when the file was generated.
- The builder sets `BROCANTH_POSTGRES_BUNDLE` before `cargo chef cook`:
  brocanth-db's build script checks the archive against its pin again and
  embeds it. The runtime image holds no archive file.
- The runtime makes `/var/lib/my-app`, owned by the user that runs the
  server, declares it a `VOLUME`, and sets `MY_APP_DB_EMBEDDED__DIR` to it.
- `.dockerignore` leaves out `/tmp/postgres`, the development server.

After a bump of `POSTGRES_VERSION` in brocanth, the Dockerfile still names
the old archive, and brocanth-db's build script refuses it. Copy the new
version and hashes from `embedded_pins.rs` into the two `ADD` lines, both
together, or generate the Dockerfile again.

The superuser password from a Docker or Kubernetes secret:

```
docker run --rm -p 3000:3000 -v my-app-data:/var/lib/my-app \
  -v /path/to/pg-superuser:/run/secrets/pg-superuser:ro my-app \
  /app/my-app serve --db_embedded.superuser_password_file=/run/secrets/pg-superuser
```

## Development and production

The module is the build-time choice. `$<APP>_ENV` picks the profile:

| | `development`, `test` | any other environment |
|---|---|---|
| `dir` | `tmp/postgres` by default | required, an absolute path outside the temporary directory |
| Processes | shared: tests in parallel, a second terminal | one owner; a second process is refused |
| Archive | bundled, `archive`, `$BROCANTH_POSTGRES_ARCHIVE`, the cache, or one download | bundled, `archive` or `$BROCANTH_POSTGRES_ARCHIVE`; never the network |
| Server log | `data/start.log` (`data/log/` with a rotation) | the same, and each line on stderr as `postgres: …` |

In both, every archive is checked against the pinned SHA-256 before
extraction, a data directory of another major version is refused, the
server listens on localhost only (or on a Unix socket only), and the pool
connects as a role that is not the superuser.

Every refusal happens at start, with a `help:` line.

## The role and RLS

The pool connects as a role named after the database (`database`, for
example `my_app`). It has `LOGIN` and `CREATEROLE`, and has no
`SUPERUSER`, `CREATEDB` or `BYPASSRLS`. It owns the database, so the
migrations create and own the tables. Its password is generated at the
first start, in `<dir>/app_password` (mode `0600`). Only the setup, the
backup and the restore use the superuser.

To keep the role's password in a secret store, give `app_password`
(`--db_embedded.app_password_file=PATH` or `_env=VAR`). Each start sets it
on the role, so a changed one takes effect at the next start, and removes
`<dir>/app_password`. Unset it, and the start generates the file again.

## The superuser password

By default the first start generates it, in `<dir>/password` (mode
`0600`). To keep it in a secret store instead, give `superuser_password`.
It is a secret: it has no value flag, because a flag shows in `ps` and in
the shell history. Give it with one of:

- `--db_embedded.superuser_password_file=/run/secrets/pg` (the file's
  content, without its final line break);
- `--db_embedded.superuser_password_env=VAR` (the value of `$VAR`);
- `$MY_APP_DB_EMBEDDED__SUPERUSER_PASSWORD`, or the config file.

When several are set, the usual layer order decides: the config file, then
the environment variable, then the flags; of two flags, the last one wins.

| Given | No `data/` yet | A cluster exists |
|---|---|---|
| no | generated into `<dir>/password` | read from `<dir>/password`; with no file, refused |
| yes | `initdb` reads it from `<dir>/password.initdb`, removed after; no `password` file | used; when `<dir>/password` holds another one, the start sets the given one and deletes the file |

To change the password of an existing cluster, give the new one as
`superuser_password` and the old one as `superuser_password_previous`
(`--db_embedded.superuser_password_previous_file=PATH` or `_env=VAR`). The
next start connects with the old one and sets the new one. A restart with
the new one alone works; remove the old one from the config when you like.
Without the old one, a given password that the cluster refuses fails the
start with a `help:` line.

With the old password lost, the start fails and the `help:` line gives the
recovery. Stop the application, then, as the user that owns `<dir>`:

```
<dir>/server/<version>/bin/postgres --single -D <dir>/data postgres
ALTER ROLE postgres PASSWORD '<the new one>';
```

and Ctrl-D. Type the statement: it stays out of the shell history.

## A Unix socket only

`listen = "socket"` (`--db_embedded.listen=socket`) opens no TCP port:
`listen_addresses` is empty, and the server listens on a Unix socket in
`socket_dir`, by default `dir` itself. The pool, `/readyz`, `db-backup` and
`db-restore` connect through it. `port` still names the socket file,
`.s.PGSQL.<port>`.

The socket's path must fit the system's limit: 103 bytes on macOS, 107 on
Linux. A longer one is refused at start, with a `help:` line; set
`socket_dir` to a short directory such as `/run/my-app`. Every process on
one `dir` must use the same `listen`. Not on Windows.

The owner of a table bypasses its policies unless the table is forced.
`brocanth-rls` forces each table by default, and a request assumes a role
that owns nothing (`SET LOCAL ROLE app_user`), so the policies apply.
`CREATEROLE` lets a migration create that role.

## Backup and restore

With `commands`, the project gets two commands. Both read `[db_embedded]`
the way the server does:

```
MY_APP_ENV=production ./my-app db-backup /backups/app.dump --db_embedded.dir=/var/lib/my-app
MY_APP_ENV=production ./my-app db-restore /backups/app.dump --db_embedded.dir=/var/lib/my-app
```

- `db-backup` writes a `pg_dump --format=custom` file (mode `0600`). It
  connects to the running server, so the application keeps serving; with
  no server running, it starts one for the dump.
- `db-restore` needs the application stopped. It restores into a new
  database in one transaction, then swaps the names: a failed restore
  changes nothing. The roles the dump names must exist: restore into the
  directory the dump came from, or start the application once on the new
  one first.

Library: `brocanth_db::embedded::backup` and `restore`.

A dump is a copy of one moment. For WAL archiving and base backups to an
object store, and a restore to any second of the last week, add
[`db-embedded-backup`](db-embedded-backup.md). It asks this plugin for
archiving through the services at registration (`WalArchiving`): the
server then starts with `archive_mode = on` and `basic_archive` into
`<dir>/wal-spool`, and this plugin gives the backup plugin the superuser
client its base backups run `pg_basebackup` with.

## Server settings and log rotation

With nothing set, Postgres keeps its defaults. To tune the server:

```toml
[db_embedded]
shared_buffers = "256MB"
max_connections = 50
work_mem = "16MB"
server_settings = ["effective_cache_size = 1GB", "log_line_prefix = '%m [%p] '"]
```

Each value goes on the `postgres` command line (`-c name=value`) at each
start, so a removed setting is back on the default at the next start, and
`ALTER SYSTEM` cannot override it. The start refuses an entry that is not
`name = value`, a value with a quote inside, and a setting brocanth sets
itself (`listen_addresses`, `port`, `logging_collector`, `lc_messages`,
…): the server logs in English on every locale, so a start can read its
log (docs/embedded-postgres-production.md §12). Postgres
refuses an unknown name or a bad value: the start fails, and
`data/start.log` says why. The flag takes the entries joined by commas.

`log_rotation_age` (such as `"1d"`) or `log_rotation_size` (such as
`"100MB"`) turns on Postgres's logging collector. The server log then goes
to `<dir>/data/log/postgresql-<date>_<time>.log`, a new file at each
rotation. In production each line still reaches stderr. Postgres deletes no
old file: delete them by schedule, or set a ring of names:

```toml
log_rotation_age = "1d"
server_settings = ["log_filename = postgresql-%a.log", "log_truncate_on_rotation = on"]
```

## The volume

`<dir>` holds everything; mount one volume there.

| Path | What |
|---|---|
| `server/<version>/` | the binaries, extracted at the first start (about 100 MB on Linux). A clean start keeps the current minor and one previous, and deletes older minors of the same major |
| `data/` | the cluster. A copy while the server runs is not a backup: use `db-backup` |
| `password`, `app_password` | the two passwords, mode `0600`; no `password` with `superuser_password`, no `app_password` with `app_password` given |
| `.s.PGSQL.<port>` | the Unix socket, with `listen = "socket"` and no `socket_dir` |
| `setup.lock`, `users.lock` | the locks; `users.lock` is held exclusive by the owner |
| `upgrade.json`, `data.pg<old>/`, `pre-upgrade-<old>.dump` | after `db-upgrade`: the record, the old cluster and its dump, until `db-upgrade --forget-old` (the dump stays) |

## Upgrades

- **Minor** (18.7.0 to 18.8.0): bump `POSTGRES_VERSION` and the pins in
  `crates/brocanth-db/src/embedded_pins.rs` together. The next start
  extracts `server/18.8.0/` and runs it on the same `data/`. After a clean
  start it keeps one previous `server/<version>/` of the same major (a
  rollback is a deploy of the previous binary) and deletes older ones.
- **Major** (17 to 18): the start refuses the old `data/` and names
  `db-upgrade`. With `commands`, and the application stopped:

  ```
  MY_APP_ENV=production ./my-app db-upgrade --check --db_embedded.dir=/var/lib/my-app
  MY_APP_ENV=production ./my-app db-upgrade --db_embedded.dir=/var/lib/my-app
  MY_APP_ENV=production ./my-app db-upgrade --rollback     # back to the old cluster
  MY_APP_ENV=production ./my-app db-upgrade --forget-old   # delete it and the old binaries
  ```

  `db-upgrade` runs `pg_upgrade --check` (nothing changes when it fails),
  dumps the database with the old binaries to
  `<dir>/pre-upgrade-<old>.dump`, upgrades into `data.next/` (clone when
  the file system can, else copy, with 1.1 times `data/` free), and swaps
  it in: the old cluster stays as `data.pg<old>/`, and `--rollback` renames
  it back (writes on the new cluster are then only in the directory set
  aside). `--mode=link` and `--mode=swap` need no disk and have no rollback
  but the dump. A WAL spool that still holds files moves to
  `wal-spool.pg<old>/`, and a rollback puts it back. The next start runs
  `vacuumdb --missing-stats-only` in the background. A crash during the
  swap leaves `upgrade.json`: the start refuses, and `db-upgrade --resume`
  finishes it. `upgrade = "on-start"` runs the same steps at start, in the
  default mode, for a platform with no shell.

  The old binaries come from `server/<old>.*/` on the volume. When that is
  gone (a volume restored without it), pass
  `--db_embedded.upgrade_archive=<file>` with the previous release's
  archive (`PREVIOUS_VERSION` in `embedded_pins.rs`); it is checked against
  `PREVIOUS_ARCHIVE_SHA256` before extraction. An image adds it by hand:

  ```dockerfile
  # Bump with PREVIOUS_VERSION and PREVIOUS_ARCHIVE_SHA256 together.
  ADD --checksum=sha256:<PREVIOUS_ARCHIVE_SHA256 for the target> \
      https://github.com/theseus-rs/postgresql-binaries/releases/download/17.12.0/postgresql-17.12.0-x86_64-unknown-linux-gnu.tar.gz \
      /opt/postgres-previous.tar.gz
  ```

  A cluster two majors old needs a dump: `db-backup` with the old binary,
  `db-restore` with the new one on an empty `dir`.

## Shutdown and crashes

`serve` drains on SIGTERM. Then `db` closes its pool and this plugin stops
the server with `pg_ctl stop -m fast` and waits for it. After a crash, the
next start stops a server the dead process left running, and Postgres
replays its WAL. `fsync` and the other durability settings stay at the
Postgres defaults.

## Not in v1

Replication, the deletion of old log files,
Windows in production (built, not tested). Point-in-time recovery is
[`db-embedded-backup`](db-embedded-backup.md).

## Settings

Section `[db_embedded]`. Environment variable: `$<APP>_DB_EMBEDDED__<KEY>`. Flag: `--db_embedded.<key>`.

| Key | Kind | File value | Flag | Help |
|---|---|---|---|---|
| `dir` | text | `"tmp/postgres"` | `--db_embedded.dir` | The directory for the server's binaries, data and passwords. Production needs an absolute path on a volume. |
| `port` | integer | `0` | `--db_embedded.port` | The port on localhost. 0 takes a free one at each start. |
| `database` | text | the project name, `_` for `-` | `--db_embedded.database` | The database the pool opens, created at the first start. The pool's role has the same name. |
| `timeout` | integer | `60` | `--db_embedded.timeout` | Seconds initdb or pg_ctl may take, each. |
| `archive` | text | `""` | `--db_embedded.archive` | A `postgresql-<version>-<target>.tar.gz` file to install from, checked by SHA-256. Empty: none. |
| `listen` | text | `"tcp"` | `--db_embedded.listen` | `tcp`: localhost on `port`. `socket`: a Unix socket only, no TCP port. |
| `socket_dir` | text | `""` | `--db_embedded.socket_dir` | The Unix socket's directory with `listen = "socket"`. Empty: `dir`. |
| `superuser_password` | text, secret | `""` | `--db_embedded.superuser_password_file`, `--db_embedded.superuser_password_env` | The superuser's password. Empty: generated at the first start, in `<dir>/password`. |
| `superuser_password_previous` | text, secret | `""` | `--db_embedded.superuser_password_previous_file`, `--db_embedded.superuser_password_previous_env` | The superuser's old password: the start changes the cluster's to `superuser_password`. Empty: none. |
| `app_password` | text, secret | `""` | `--db_embedded.app_password_file`, `--db_embedded.app_password_env` | The pool's role's password. Empty: generated at the first start, in `<dir>/app_password`. |
| `shared_buffers` | text | `""` | `--db_embedded.shared_buffers` | Postgres's `shared_buffers`, such as `"256MB"`. Empty: the Postgres default (128MB). |
| `max_connections` | integer | `0` | `--db_embedded.max_connections` | Postgres's `max_connections`. 0: the Postgres default (100). |
| `work_mem` | text | `""` | `--db_embedded.work_mem` | Postgres's `work_mem`, such as `"16MB"`. Empty: the Postgres default (4MB). |
| `log_rotation_age` | text | `""` | `--db_embedded.log_rotation_age` | Start a new server log file after this time, such as `"1d"`. Empty: no rotation. |
| `log_rotation_size` | text | `""` | `--db_embedded.log_rotation_size` | Start a new server log file at this size, such as `"100MB"`. Empty: no rotation. |
| `server_settings` | list | `[]` | `--db_embedded.server_settings` | Other Postgres settings, each `"name = value"`, such as `"effective_cache_size = 1GB"`. |
| `upgrade` | text | `"command"` | `--db_embedded.upgrade` | A cluster of the previous Postgres major: `command` refuses to start and names db-upgrade; `on-start` upgrades it first. |
| `upgrade_archive` | text | `""` | `--db_embedded.upgrade_archive` | The previous major's `postgresql-<version>-<target>.tar.gz`, for an upgrade when `<dir>/server/<old>/` is gone. |

## What it writes

Files:

- `src/plugins/db_embedded/mod.rs`
- with `commands`: `src/commands/db_backup.rs`, `src/commands/db_restore.rs`,
  `src/commands/db_upgrade.rs`

Slots: the same as [`db-embedded`](db-embedded.md#what-it-writes), with
`## The embedded database` in AGENTS.md.

<!-- generated: upgrading -->
## Upgrading

Generated from the manifest's `Upgrade` declarations; do not edit. `brocanth upgrade` prints these steps for a project at an older revision, and records them in `brocanth.lock` until `brocanth upgrade --done db-embedded-prod@<revision>`. This module writes revision 5; revision 1 covers a project from before revisions.

- **Revision 5**: the plugin streams to a standby, or from a primary, when a replica module asks for it in the services.
- **Revision 4**: a major upgrade of the embedded cluster: the `db-upgrade` command, and `upgrade` and `upgrade_archive` under [db_embedded].
- **Revision 3**: the plugin turns on WAL archiving when a backup module asks for it in the services.
- **Revision 2**: the generated text names the commands in kebab-case: `db-backup` and `db-restore`.
<!-- end generated: upgrading -->

## Read more

- [Embedded Postgres in production](../embedded-postgres-production.md): the decisions
- [`db-embedded`](db-embedded.md): the development module, the archive, the lock files
- Source: [`crates/brocanth-db/src/scaffold_embedded.rs`](../../crates/brocanth-db/src/scaffold_embedded.rs), [`crates/brocanth-db/src/embedded.rs`](../../crates/brocanth-db/src/embedded.rs)
