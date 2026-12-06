# Embedded Postgres in production

**Status:** accepted (2026-11-22). **ADR:** PLAN.md §13, ADR 12.
**Touches:** `brocanth-db` (feature `embedded`), the `db-embedded` and
`db-embedded-prod` modules, `brocanth check --deploy`.

The owner decision (2026-11-22): embedded Postgres must also work in
production, for some cases: first experiments, a single-binary deploy, a
shape close to PocketBase (one binary, one data directory, nothing else to
install). It is an explicit opt-in per project, never a default. The
development-only module stays the default mode.

This page records each decision and its reason. The user manual is
[`docs/modules/db-embedded-prod.md`](modules/db-embedded-prod.md).

## 1. The opt-in

**Decision:** a separate module, `db-embedded-prod`. It is a child of `db`,
off until asked for, and it conflicts with `db-embedded`. Its manifest has
no `development_only`, so `brocanth check --deploy` does not report it.
`db-embedded` keeps `development_only`, and `check --deploy` still reports
it as `deploy/development-only`.

```
brocanth create my-app --with config,db,db-embedded-prod,commands
brocanth remove db-embedded && brocanth add db-embedded-prod   # switch
```

**Reason, against a build-time option (`production = true` in
`src/modules/db_embedded.rs`):** the CLI does not read the values of a
module file. It links no Rust parser, and `check` reads only the presence
of the files (see `module_files`). A module key is in `brocanth.toml`, so
`check --deploy`, `explain` and the wizard see the choice. The two modules
write the same plugin file, the same `[db_embedded]` section and use the
same runtime (`brocanth_db::embedded`), so a switch is one `remove` and one
`add`.

- **The resolver:** no change. Neither module provides `PgPool`; `db`
  stays its one provider. The resolver never adds an embedded module for a
  requirement. A project gets one only when it names it.
- **The mode at run time:** the module is the structural choice, made at
  build time. The environment picks the profile, as for every other
  plugin. With `$<APP>_ENV` set to `development` or `test`, the server
  runs as `db-embedded` runs it (default directory, shared by the tests
  and a second terminal). In any other environment it runs in
  **production mode**: the rules below.
- **The plugin of `db-embedded`** still refuses to start outside
  `development` and `test`. Its `help:` line now names
  `db-embedded-prod`.

## 2. The supply chain

**Decision:** one SHA-256 per target, pinned in the code next to
`POSTGRES_VERSION`, in `crates/brocanth-db/src/embedded_pins.rs`. Bump the
two together. Every archive is checked against the pin before extraction,
in every mode and from every source: the bundled bytes, a file, the cache,
a download. A mismatch is an error with a `help:` line, and nothing is
extracted.

**Reason:** the GitHub release also publishes a `.sha256` file, and
`postgresql_archive` checks a download against it. That hash comes from the
same place as the archive, so it proves only that the download is whole. A
pin in the source proves that the archive is the one a reviewer accepted.
The pins were taken from the release's `.sha256` files and confirmed
against a download of each of the eight archives (2026-11-22).

**Decision, production:** a production start never uses the network and
never reads the per-user cache (`~/.theseus`). It installs from the first
of:

| Source | How |
|---|---|
| bundled | `BROCANTH_POSTGRES_BUNDLE=<archive> cargo build --release`. The build script checks the pin and embeds the archive in the binary (`include_bytes!`). The start checks it again. One binary, nothing else on the box. |
| a file | `--db_embedded.archive=/opt/postgresql.tar.gz` (or `$BROCANTH_POSTGRES_ARCHIVE`). An image build copies the file in (`ADD --checksum=sha256:…`). |
| installed | `<dir>/server/<version>/` with every binary the server needs: a later start reads no archive. |

With none of them, the start fails with a `help:` line that names the
three. **Reason:** a start that downloads depends on GitHub and on its rate
limit at the worst moment (a restart during an incident), and it fetches
code to run on a production box.

**Reason, against a `brocanth db install` step:** the archive file plus the
first start does the same work with one fewer command, and the `brocanth`
CLI links no runtime. The image build verifies the file with
`ADD --checksum`, and the start verifies it again.

**The install check:** a start used to test only that `server/<version>/`
exists, so an emptied copy (a cache that keeps directories and drops files)
passed it and then failed in `initdb`. It now checks that `postgres`,
`pg_ctl`, `initdb`, `pg_dump` and `pg_restore` are non-empty files. An
incomplete copy is removed and extracted again.

## 3. Data safety

- **The directory:** `--db_embedded.dir=…`, required in production. A
  relative path (the default `tmp/postgres`) or a path under the system
  temporary directory is refused at start, with a `help:` line. **Reason:**
  a deploy that forgets the flag must not write its data into the working
  directory of the image, where a restart loses it.
- **The major version:** a start refuses a `data/` whose `PG_VERSION` is
  not the major of `POSTGRES_VERSION`, in every mode. The `help:` line
  gives the dump-and-restore steps. **Reason:** Postgres cannot read the
  files of another major, and a silent `initdb` or upgrade would lose or
  hide data.
- **Durability:** `fsync`, `synchronous_commit` and `full_page_writes`
  stay at the Postgres defaults (all on). **Reason:** the defaults are
  durable; a faster setting trades data for speed, and that is the
  operator's call.
- **SIGTERM:** `serve` drains on SIGTERM, and the shutdown runs the plugins
  in reverse: `db` closes its pool, then the server stops with
  `pg_ctl stop -m fast` and the plugin waits for it. Each transaction in
  flight rolls back.
- **A crash:** Postgres recovers from its own WAL at the next start. A
  server left running by a killed process is stopped and started again
  (the existing orphan logic). The tests kill the process and the
  postmaster with SIGKILL and read the rows back.
- **One owner:** in production, one process owns the server. It takes
  `users.lock` exclusive and keeps it. A second process (or a second start
  in the same process) is refused with a `help:` line. **Reason:** sharing
  exists for `cargo test` and a second terminal. In production, a second
  process means a second deploy on the same volume, and its stop would
  stop the server under the first one. `db_backup` still reads a running
  server: it connects, and owns nothing.

## 4. Security

- **Listen:** `listen_addresses` is set to `localhost` on the command line,
  in every mode, so a `postgresql.conf` edit cannot open it to the
  network. The Unix socket stays at the Postgres default. Every local
  connection needs a password (below). With `listen = "socket"`, see §7.
- **Authentication:** a new cluster gets `scram-sha-256` in `pg_hba.conf`
  in place of the `password` method that `postgresql_embedded` writes.
  **Reason:** `password` sends the password in clear text.
- **Secrets:** the superuser password and the application role's password
  come from the operating system's random source (`getrandom`), 32 bytes
  in hex. They are written with mode `0600`, in `<dir>/password` and
  `<dir>/app_password`. **Reason:** the volume is the only place the
  server and the application share; a secret manager adds a dependency the
  PocketBase shape does not want. Both passwords can come from a secret
  store instead: §8 and §10.
- **The application role:** `db-embedded-prod` connects the pool as a
  role named after the database, not as the superuser. The role has
  `LOGIN` and `CREATEROLE`, and has no `SUPERUSER`, `CREATEDB` or
  `BYPASSRLS`. It owns the database, so the migrations that run through the
  pool create and own the tables. The superuser is used only to set up the
  role and the database, and for backup and restore.
- **RLS:** the owner of a table bypasses its policies unless the table is
  forced. `brocanth-rls` forces each table by default, and a request
  assumes a role that owns nothing (`SET LOCAL ROLE app_user`), so the
  policies apply. `CREATEROLE` lets the migrations create that role
  (`docs/rls.md`, "The privileges the migration role needs").
- **Not as root:** `initdb` and `postgres` refuse to run as root. The
  image runs as a user that is not root (the `docker` module does already).

## 5. Operations

- **Backup:** `my-app db_backup <file>` (with `commands`): `pg_dump
  --format=custom` of the application's database, from the binaries in
  `<dir>/server`. It connects to the running server (port from
  `postmaster.pid`), or starts the server for the dump when nothing runs.
  The file is written aside and renamed.
- **Restore:** `my-app db_restore <file>`, with the application stopped
  (refused otherwise). It restores into a new database in one transaction,
  then swaps the names. **Reason:** a failed restore leaves the old
  database as it was.
- **The volume:** `<dir>` holds everything: `data/`, `server/`, the two
  password files and the locks. Mount one volume there. Back it up with
  `db_backup`; a copy of `data/` while the server runs is not a backup.
- **Memory:** Postgres defaults (`shared_buffers` 128 MB,
  `max_connections` 100). They run on a 512 MB box; the pool opens 10
  connections. Server settings change them: §11.
- **Logs:** in production mode the plugin copies each new line of
  `data/start.log` to the process's stderr, with the prefix `postgres: `.
  **Reason:** a container platform collects stderr only. `pg_ctl` detaches
  the server and writes its log to a file.
- **Health:** the existing check. `/readyz` calls `Db::ping`, and the pool
  goes through the embedded server: a stopped server fails the check.
- **Minor upgrade** (18.7.0 to 18.8.0, same major): bump `POSTGRES_VERSION`
  and the pins together. The next start extracts the new binaries into
  `server/18.8.0/` and starts them on the same `data/`. Delete the old
  `server/<version>/` by hand.
- **Major upgrade** (18 to 19): the start refuses the old `data/`. With the
  old binary, run `db_backup`; deploy the new binary on an empty `dir`,
  start it once, stop it, and run `db_restore`.

## 6. Deferred

The first three items have a proposed design:
[`embedded-postgres-operations.md`](embedded-postgres-operations.md)
(2026-12-06).

- Replication, a standby, failover.
- Point-in-time recovery (WAL archiving, base backups).
- `pg_upgrade` in place.
- The deletion of old log files: Postgres's collector deletes none (§11).
- Production on Windows: built, not tested. `listen = "socket"` is refused
  there.

## 7. A Unix socket only

**Decision:** an opt-in setting, `listen`, with `tcp` (the default, as
before) and `socket`. With `socket`, `listen_addresses` is empty on the
command line, so no TCP port is open, and the server listens on a Unix
socket in `socket_dir`. The pool URL names the socket (`?host=<dir>`), and
`db_backup` and `db_restore` pass it to `pg_dump` and `pg_restore` as
`--host <dir>`. `/readyz` goes through the pool, so it checks the socket.
`port` still names the socket file, `.s.PGSQL.<port>`.

**Reason:** a server with no TCP port cannot be reached from another
network namespace, a sidecar or a port scan; only a process that can open
the directory connects, and it still needs the password.

- **The default directory is `dir`.** **Reason:** the volume is already
  the application's own place, and in an image its path is short
  (`/var/lib/<app>`). `socket_dir` moves it, for example to `/run/<app>`.
- **The path length:** the start refuses a socket path over the system's
  limit (103 bytes on macOS, 107 on Linux, the size of `sun_path` less its
  NUL), counted with the longest port, with a `help:` line that names
  `socket_dir`. It refuses a space or a quote too: `pg_ctl` starts the
  server through a shell. **Reason:** Postgres reports a long path in its
  log only, with a message that names no setting, and a deep `dir` (a
  checkout, a CI work directory) passes the limit easily.
- **One way per directory:** every process on one `dir` must use the same
  `listen`. A process that joins a running development server connects
  with its own setting. **Reason:** reading the listen mode back from
  `postmaster.pid` adds a second path for an edge case of development.

## 8. The superuser password from a secret store

**Decision:** a setting `superuser_password`, declared as a secret. A
secret has no value flag, because a flag shows in `ps` and in the shell
history. It has two pointer flags instead,
`--db_embedded.superuser_password_file=PATH` and
`--db_embedded.superuser_password_env=VAR`, and the config file and
`$<APP>_DB_EMBEDDED__SUPERUSER_PASSWORD` still set it. **Reason:** it is
the code every other secret goes through (`storage-s3`
`secret_access_key`, the backoffice `service_secret`): the settings report
masks it, the generated `Debug` prints `<redacted>`, and there is no third
copy of the file and variable reading.

- **Which one wins:** the usual layer order. The config file, then the
  environment variable, then the flags; of two flags, the last one typed.
  **Reason:** one rule for every setting; a special order for one secret
  would surprise an operator who knows the others.
- **The generated file:** written only when no password is given, as in
  v1. With a given password, the start writes no `<dir>/password`;
  `initdb` reads the password from `<dir>/password.initdb` (mode `0600`),
  removed when `initdb` ends. **Reason:** a copy on the volume is a second
  place for the secret to leak and to fall out of step with the store.
- **Neither set:** the v1 behaviour, unchanged.
- **A cluster with no `<dir>/password` and no given password:** refused,
  with a `help:` line. A new generated one would not be the cluster's.

### A change of the password (2026-12-02)

**Decision:** the next start changes the password of an existing cluster
when it has an old password to connect with. A second secret setting,
`superuser_password_previous` (`_file`/`_env`), gives the old one. The
content of `<dir>/password` counts as an old one too, when a given
password differs from it. The start connects with the given password; when
the server refuses it (SQLSTATE `28P01`), it connects with each old one in
turn and runs `ALTER ROLE postgres PASSWORD …`. Then it removes a
`<dir>/password` that holds another password.

**Reason, the start and not a command:** the change needs the server
running and the new password in the config, and the start has both. A
command would need the same two settings and a second step in each
deploy. The old password must be given, so a mistyped new one is not set
by accident: without an old one, the start refuses as before, and the
`help:` line names `superuser_password_previous`.

**Reason, the old password and not peer authentication on the socket:**
`pg_hba.conf` stays `scram-sha-256` only, on every cluster, and Windows has
no peer. A `peer` rule would let any process of the same user connect as
the superuser with no password.

- **Nothing is recorded.** `ALTER ROLE` is one statement, so the cluster
  holds the old password or the new one. A start after a crash tries the
  new one first, then the old ones again. A restart with the new one alone
  works, and an old one left in the config is harmless: it is tried only
  when the new one is refused. **Reason:** a record on the volume is one
  more copy of a secret, and the server already holds the truth.
- **Never in a log.** The session sets `log_statement = none` and
  `log_min_error_statement = panic` before the `ALTER ROLE`. **Reason:** a
  failed statement is logged with its text, and in production the server
  log goes to stderr. No error message holds a password.
- **The old one lost:** the cluster refuses the given and every old
  password. The start fails, and the `help:` line gives the recovery:
  stop the application, run `<dir>/server/<version>/bin/postgres --single
  -D <dir>/data postgres` as the user that owns the directory, type
  `ALTER ROLE postgres PASSWORD '<new>';` and Ctrl-D. **Reason:**
  single-user mode needs no password, only the files, which that user owns
  already. Typed on standard input, the password stays out of `ps` and the
  shell history. A test runs these steps.
- **From a generated password into a store:** give the new password. The
  start changes it from `<dir>/password` and deletes the file.
- **Any character:** the password is percent-encoded in the URL the pool
  and the setup use, and passed to `pg_dump` in `PGPASSWORD`. A line break
  or a NUL is refused. **Reason:** a file or a store may hold `@`, `/` or
  `%`, and a generated hex password never needed the encoding.

## 9. The `docker` module

**Decision:** with `docker` and `db-embedded-prod`, the generated
Dockerfile bundles the archive into the binary and declares the volume:

- one `FROM scratch` stage per platform (`amd64`, `arm64`) fetches the
  glibc archive with `ADD --checksum=sha256:<pin>`; `FROM
  postgres-${TARGETARCH}` picks the build's own. The version and the hash
  stand side by side on each `ADD`, with a note to bump them together;
- the builder copies the archive in and sets `BROCANTH_POSTGRES_BUNDLE`
  before `cargo chef cook`;
- the runtime makes `/var/lib/<app>`, owned by uid 10001, declares it a
  `VOLUME`, and sets `<APP>_DB_EMBEDDED__DIR` to it;
- `.dockerignore` leaves out `/tmp/postgres`.

**Reason, the bundle over an archive file in the image:** the binary
carries the archive, so the image needs no second file and no flag, and
the archive is checked three times: by `ADD`, by brocanth-db's build
script, and at the first start. The download is never piped into `tar` or
a shell.

**Reason, one stage per platform:** an `ADD --checksum` takes one fixed
hash, and an image builds for `amd64` or `arm64`. A stage per platform
keeps each hash beside its URL, and BuildKit fetches only the one the
build needs. The archives are the glibc ones: the runtime is Debian.

**Reason, the pins at generation:** the generator reads
`brocanth_db::embedded_pins`, so a bump there reaches every Dockerfile
generated after it. A Dockerfile generated before a bump still fetches the
old archive, and brocanth-db's build script refuses it with a `help:`
line: copy the new version and hashes, or generate the file again.

**Reason, `dir` in the environment:** the image already sets
`<APP>_ADDR` and `<APP>_ENV` that way, and `CMD` stays `serve`, so a
`docker run … serve --flag` override keeps the directory.

## 10. The application role's password from a secret store

**Decision:** a secret setting `app_password`, with the pointer flags
`--db_embedded.app_password_file=PATH` and `--db_embedded.app_password_env=VAR`,
as for the superuser (§8). Given, each start sets it on the role with
`ALTER ROLE`, and removes `<dir>/app_password`. Unset, the start reads or
generates `<dir>/app_password`, as before.

**Reason, a change at each start with no old password:** the start sets the
role's password as the superuser, at every start already. So a changed
value takes effect at the next start, and no old password is needed. The
pool is the role's only user, and it reads the same setting.

- **No copy on the volume.** With a given password, the start removes a
  generated `<dir>/app_password`. **Reason:** as in §8, a copy is a second
  place to leak and to fall out of step with the store. Unset again, the
  start generates a new file and sets it: nothing locks out.
- **Any character.** The password is percent-encoded in the pool's URL,
  and a `'` is doubled in the statement. A line break or a NUL is refused
  at start. The statement runs with statement logging off (§8).
- **Only with the role.** `app_password` without an application role is
  refused: the pool then connects as the superuser.

## 11. Server settings and log rotation

**Decision:** a small typed set under `[db_embedded]`: `shared_buffers`,
`max_connections` and `work_mem`, and `server_settings`, a list of
`name = value` entries for any other setting. Each set value goes on the
`postgres` command line, as `-c name=value`, at each start. An empty value
(`0` for `max_connections`) adds nothing, so the defaults stay as before.

**Reason, the command line and not `postgresql.auto.conf`:**

- The config stays the one source. A setting removed from it is back on
  the Postgres default at the next start. With the file, the start would
  have to remove what it wrote before, and tell it from what an operator
  wrote with `ALTER SYSTEM`.
- Nothing is written into `data/`, and `listen_addresses` already goes
  this way (§4).
- The cost: `ALTER SYSTEM` cannot override these settings, and `ps` shows
  them. They hold no secret.

**The checks:** the start refuses, with a `help:` line, an entry that is
not `name = value` with a lower-case name, a value with a quote, a line
break or a NUL, a typed setting in `server_settings`, and a setting
brocanth sets itself (`listen_addresses`, `port`,
`unix_socket_directories`, `logging_collector`, `lc_messages` and the file
paths).
Postgres checks the rest: an unknown name or a bad value fails the start,
and `data/start.log` says why. **Reason:** `pg_ctl` starts the server
through a shell, so the start quotes each value, and a quote cannot be
quoted safely; Postgres knows its own settings best.

**Log rotation:** `log_rotation_age` and `log_rotation_size`, passed to
Postgres. With either, the start also sets `logging_collector = on`,
`log_directory = log` and `log_filename =
postgresql-%Y-%m-%d_%H%M%S.log`: the log goes to `data/log/`, a new file at
each rotation. `server_settings` may replace `log_filename`, for example
with `postgresql-%a.log` and `log_truncate_on_rotation = on` for a ring of
seven daily files.

- **Stderr still gets every line.** In production the plugin follows the
  file that `data/current_logfiles` names, and the next one after each
  rotation, as well as `data/start.log`. **Reason:** a container platform
  collects stderr only (§5).
- **Postgres's own collector, not a rotation in brocanth.** **Reason:** the
  collector rotates without a restart and without lost lines; the server
  keeps `start.log` open (`pg_ctl` redirects to it), so brocanth cannot
  rotate that file safely.
- **No deletion.** Postgres deletes no old file, and the start deletes
  none. Delete them by schedule (`find <dir>/data/log -mtime +7 -delete`),
  or use a ring of names as above. **Reason:** a deletion inside the
  server process is a policy each deploy sets differently.

## 12. A picked port another process takes first

With `port = 0`, brocanth picks a free port and passes it to Postgres. The
picker binds port 0 and releases it, so another process can take that port
before Postgres binds it. Two servers started in parallel then get the same
port, and the second start fails. (2026-12-05)

- **Pick again.** When the start fails because the port is taken, the
  start picks a new port and tries again, at most five times. **Reason:**
  a port cannot be reserved and handed to another process; only a retry
  closes the race.
- **Read the log, not a guess.** The start reads the lines `pg_ctl` added
  to `data/start.log` during this try. `Address already in use` or the
  socket's `.s.PGSQL.<port>.lock` means the port is taken. Any other
  failure fails the start at once, with its `help:` line. **Reason:** a
  retry on any failure hides a real fault and multiplies its cost.
- **One address taken is taken.** Postgres starts when it binds one
  address of `localhost` and not the other (`::1` or `127.0.0.1`). The
  start then stops it and picks again. **Reason:** a client that resolves
  `localhost` to the other address reaches another process, which refuses
  the password or serves other data.
- **A fixed port never changes.** A port set in the config fails the start
  when it is taken, with the `help:` line. **Reason:** a client or a
  firewall rule may depend on that port; a silent change breaks it.
- **English on every locale.** Each start passes `-c lc_messages=C`, so
  Postgres writes these lines in English whatever locale `initdb` wrote
  into `postgresql.conf` and whatever the environment says. (2026-12-05)
  **Reason:** a translated `Address already in use` does not match, and the
  start then fails at once instead of picking again.
- **A user `lc_messages` is refused.** `server_settings` may not name
  `lc_messages`: the start refuses it with a `help:` line. **Reason:** the
  only other choice applies the user's value after `C` and breaks the
  match without a word. The refusal costs little: a client still runs
  `SET lc_messages` in its own session for translated errors, and the
  server log in English is what an operator searches anyway.
  `the_pool_opens_on_the_url_and_a_restart_keeps_the_rows` checks that the
  server runs with `lc_messages = C`.
- **Test:** `a_picked_port_another_process_holds_is_picked_again` in
  `embedded.rs` holds two ports, the first on both addresses and the second
  on `::1` only, and feeds them to the picker. The start lands on a third
  port. `mise run embedded` runs it (`--lib`).
