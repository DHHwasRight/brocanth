# Embedded Postgres operations: PITR, replicas, major upgrades

**Status:** accepted (2026-12-07): the owner took every recommendation in
§12, including ADR 18. Phases 0 to 8 are built (§1.4, §3.9, §3.10,
§3.11, §3.12, §3.13, §4.2.1, §4.5, §5.9). It
answers the three items deferred in
[`embedded-postgres-production.md`](embedded-postgres-production.md) §6:
point-in-time recovery, replication and `pg_upgrade` in place.
**Touches (when built):** `brocanth-db` (feature `embedded`), a new crate
`brocanth-db-backup` (E34), `brocanth-storage` (`NamedStore` gains a `Bucket`), two
new modules (`db-embedded-backup`, `db-embedded-replica`), the
`db-embedded-prod` commands, `brocanth check --deploy`, the backoffice.
**Needs:** an ADR (proposed ADR 18) that amends `PLAN.md` §12. §12 says
that backups are the operator's job, and that shipping a dump to an object
store "stays the operator's job". This design moves WAL and base backups
into the binary for `db-embedded-prod` only. Question 1 asks the owner.

Read first: `crates/brocanth-db/src/embedded.rs` (`install`, `verify`,
`start_server`, `check_major`, `backup`, `restore`),
`crates/brocanth-db/src/embedded_pins.rs`,
[`docs/modules/db-embedded-prod.md`](modules/db-embedded-prod.md),
[`docs/object-storage.md`](object-storage.md) §2.1 (`Bucket`), §9 (named
stores) and §13 (streaming).

## 0. Decisions, one line each

| # | Decision | Reason |
|---|---|---|
| E1 | Build on the Postgres tools in the pinned archive (`pg_basebackup`, `pg_verifybackup`, `pg_upgrade`, `pg_rewind`, `pg_controldata`), with orchestration in Rust. Ship no pgBackRest, WAL-G or Barman. | The archive already holds these tools, pinned by SHA-256 (§1.3). A second tool means a second binary per target to pin, bundle and verify, and a second config file. That breaks the one-binary shape. |
| E2 | Postgres reads and writes local directories only. The application process moves files between those directories and the store. | `archive_command` and `restore_command` run through a shell. A shell that calls a cloud client needs the credentials in the server's environment and a binary per call. A local copy needs neither, and the application already holds the store. |
| E3 | WAL archiving uses `archive_library = 'basic_archive'` into `<dir>/wal-spool/`. An uploader task in the application ships each file to the store and then deletes it. | `basic_archive` ships in the archive (§1.3). It copies with `fsync` and a rename, and runs no shell. Postgres marks a segment done only after the copy is durable. |
| E4 | `archive_timeout` defaults to 60 s. | It bounds the RPO of a quiet application. A busy one fills 16 MiB segments sooner. |
| E5 | Base backups use `pg_basebackup --format=tar --wal-method=none --pgdata=-`, streamed through zstd and encryption into a multipart put. No local copy. | Memory stays at about 15 MiB (object-storage D77). No disk the size of the database. `--wal-method=none` is allowed with stdout, and the archive holds the WAL. |
| E6 | A base backup counts only when the store holds every WAL segment from its start LSN to its stop LSN. `backup.json` is written last, as the commit marker. | A base backup without its WAL cannot reach a consistent state. A reader ignores a directory with no `backup.json`. |
| E7 | Backups go to a **named store** of the `ObjectStore` Kind, by default `backups` (`brocanth add storage-s3@backups`). `NamedStore` gains `bucket: Option<Arc<dyn Bucket>>`. `storage-db` is refused. | One copy of the S3, GCS, Azure and disk code, with its secrets, probes and `help:` lines (object-storage §5, §9). A backup inside the database it backs up is no backup. |
| E8 | Encryption with `age` (X25519 recipients), on by default. The application holds the public recipients only. Restore needs the identity (the private key). `encryption = "none"` must be typed. | A leaked store credential then reads nothing. A compromised host cannot read old backups with what it holds. `age` is a small, audited format with streaming, and the crate is MIT OR Apache-2.0. |
| E9 | Compression with zstd (level 3) before encryption, for base backups and WAL. | Encrypted bytes do not compress. A WAL segment that a timeout closed early has a large unused tail. |
| E10 | Store layout: `<prefix>/pg<major>-<system identifier>/` holds `base/<id>/` and `wal/`. Each object records the SHA-256 of its ciphertext. | Two clusters never mix, even on one prefix: a `db-restore` or `pg_upgrade` makes a new cluster, and so a new chain. The hash catches a truncated or swapped object. |
| E11 | Each WAL put is create-only. An `Exists` answer with the same hash is success. An `Exists` with another hash stops the uploader with an error. | A retry after a crash is safe. Two servers that write one chain (split brain) are found at the first common segment name. |
| E12 | Retention: keep every base backup younger than `retain_days` (7), and at least `retain_min` (2). Delete WAL older than the start of the oldest base backup kept. Keep every `.history` file. | The recovery window is then a fixed number of days. The minimum keeps a usable chain after a long outage. History files are tiny, and a timeline switch needs them. |
| E13 | Scheduled base backups run in the serving process, every `base_backup_every` (24 h), and at once when the chain has none. No `brocanth-jobs` dependency. | WAL without a base backup restores nothing. A job queue may be in memory or absent, and a standby cannot write one. A timer in the plugin needs neither. |
| E14 | Restore to a point in time is a command, `db-recover`, with the application stopped. It writes a new `data.restore/`, recovers it, and swaps it in. The old `data/` stays as `data.before-<time>/`. | A restore that fails halfway leaves the old cluster as it was, as `db-restore` does today (production §5). A deletion is the operator's choice. |
| E15 | `db-recover` downloads every WAL segment it needs before it starts Postgres. `restore_command` copies from that local directory. | During recovery, a missing file means "end of the archive": Postgres stops early and promotes with less data. A full local set makes that impossible. |
| E16 | After the recovery, `db-recover` sets the current superuser password in single-user mode. | The restored cluster holds the password of the backup's day. The single-user step is the recovery path production §8 documents and tests already. |
| E17 | Verification is a command, `db-backup-verify`. It restores the latest chain into a temporary directory, runs `pg_verifybackup`, starts the server, and runs a check query. The operator schedules it where the identity is. | A backup is proven only by a restore. The identity should not live on the serving host (E8). |
| E18 | The archiver never fails `/readyz`. Its lag shows in the log (an error each minute past `max_archive_lag`), in metrics and in the backoffice. | A single instance taken out of the load balancer for a store outage is a full outage for a risk that has not happened yet. |
| E19 | Replication v1 is an **archive-fed standby**: another instance restores WAL from the store in standby mode. No port opens on the primary. | It reuses E2 to E15 completely. The primary keeps "localhost only" (production §4). The lag is the archive lag (E4). |
| E20 | Replication v2 adds **streaming**: the primary opens one address for the `replication` database only, over TLS, for one role with `REPLICATION` and nothing else. The standby keeps the store as its fallback. | Streaming gives a lag under one second. `pg_hba.conf` limits the network to replication. The fallback means an invalidated slot costs lag, not a re-clone. |
| E21 | A streaming slot has a cap: `max_slot_wal_keep_size` (default 2 GB) and `idle_replication_slot_timeout` (default 1 d). | A slot of a dead standby otherwise holds WAL until the disk is full, and Postgres stops at `PANIC`. |
| E22 | Failover is manual: `db-promote` on the standby. No automatic failover. | Automatic failover needs a quorum to tell "the primary is dead" from "I cannot see it". Two instances cannot form one. brocanth will not ship a split-brain generator. |
| E23 | A **store fence**: a server that finds a timeline in its own chain higher than its own stops archiving, stops its database and fails `/readyz`. | A promote or a PITR writes a new `.history` file. An old primary that can still reach the store then stops taking writes that would be lost. It is best effort: a primary that cannot reach the store is not fenced (§7). |
| E24 | A standby serves no requests in v1 (`/readyz` answers 503 with `standby`). Read routing is a later design. | A brocanth request writes on many GETs: sessions, rate limits, CSRF, the files index. On a read-only database those fail in ways a user sees. |
| E25 | Major upgrade is a command, `db-upgrade`, with the application stopped. `upgrade = "on-start"` runs it at start, opt-in. | An upgrade is the one step that cannot undo itself. An explicit step keeps it out of a routine restart. The opt-in covers a single-binary deploy that has no shell. |
| E26 | The old binaries come from `server/<old major>.*/` on the volume. When that copy is missing, an archive file named by `--db_embedded.upgrade_archive` is checked against `PREVIOUS_ARCHIVE_SHA256`, one previous major pinned in `embedded_pins.rs`. Production never downloads. | Every start since the cluster's creation left the old binaries there. The pin keeps the verify-every-download rule for the one case that needs an archive. |
| E27 | Upgrade mode: `--clone` when the filesystem supports it, else `--copy` when the free space is enough, else a refusal. `--link` and `--swap` only with `--mode=link` or `--mode=swap` typed, and a fresh base backup or dump first. | Clone and copy leave the old cluster intact, so a rollback is a rename. Link and swap change or move the old files, so the only rollback is a restore. |
| E28 | `db-upgrade` always runs `pg_upgrade --check` first, then takes a base backup (with the backup module) or a `pg_dump` (without it), then upgrades. | The check finds a missing library or a bad setting with nothing changed. The backup is the rollback for every mode. |
| E29 | After the upgrade: `ALTER EXTENSION … UPDATE` for each extension, and `vacuumdb --all --analyze-in-stages --missing-stats-only` in the background. A new backup chain starts. | The archive ships contrib only, and both majors ship it, so an update is enough. Postgres 18 keeps the statistics, so only the missing ones need a pass. The new cluster's WAL is a new history. |
| E30 | Minor upgrades stay as built (production §5). New: the start keeps one previous `server/<version>/` and deletes older ones after a clean start. | A minor version keeps the file format, so the previous binary is a rollback. More copies cost 100 MB each. |
| E31 | Two modules: `db-embedded-backup` (requires `db-embedded-prod` and the `ObjectStore[backups]` binding) and `db-embedded-replica` (requires `db-embedded-backup`). `db-upgrade` is a command of `db-embedded-prod`. | Nothing ships unless asked (PLAN §8). An upgrade concerns every embedded production project, with or without backups. |
| E32 | Unix only in v1 (Linux and macOS). Windows is refused at start with a `help:` line. | Production on Windows is untested (production §6). `restore_command` needs a copy command, and the shell differs. |
| E33 | The module does not set `wal_recycle = off`. (Phase 0, 2026-12-07.) | Measured (§1.4): Postgres fills the rest of a switched segment with zeros, so an idle segment is about 1.2 KB after zstd with recycling on or off. Recycling saves a file creation per segment. |
| E34 | The orchestration lives in a crate of its own, `brocanth-db-backup`, not behind a feature `embedded-ops` of `brocanth-db`. (Phase 1.) | `brocanth-storage` depends on `brocanth-db` (feature `index`), and Cargo refuses a cycle of packages even when one edge is optional. The new crate depends on both. `brocanth-db` keeps what the server needs: `WalArchiving`, the spool, `cluster_identity`. |
| E35 | E11 compares the SHA-256 of the **plaintext**, stored as the metadata `plainsha256`, beside `sha256` of the stored bytes. (Phase 1.) | `age` picks a new file key at each encryption, so a retry of one file makes other ciphertext, and a ciphertext hash would call every retry a split brain. No `-` in the name: Azure takes a metadata name only as a C# identifier (`InvalidMetadata`), found on Azurite. |
| E36 | The uploader reads the spool every second; no file-system watch. (Phase 1.) | One directory read a second costs nothing beside a 60 s RPO, and a watch needs one more dependency with a backend per system. |
| E37 | A stored WAL object without `plainsha256` is written again (a plain put), with a log line. (Phase 1.) | `FsBucket` links the object, then writes its metadata: a crash between the two leaves an object with no hash. The layout is the archiver's alone, so the object is its own cut-short put. A halt would need a person for a crash that lost nothing. |
| E38 | The timeout on `pg_basebackup` is a stall timeout: 30 minutes with no byte on its stdout kill it. There is no bound on the whole run. (Phase 2.) | A bound on the whole run cuts the backup of a large cluster. The stream has two quiet times: the spread checkpoint at the start (up to 4.5 minutes with the defaults) and the wait for the last segment in the spool at the end (§1.4). A broken spool stalls the second one without end. |
| E39 | The base backup's tar object carries no `sha256` metadata. The SHA-256 of its stored bytes is in `backup.json` only. (Phase 2; amends E10 for the tar.) | A streamed put sends its metadata before the first byte, and the hash is known after the last one. `backup.json` is written after the tar and is the commit marker, so a reader that trusts the tar has read it already. |
| E40 | The scheduler counts only the base backups on the server's timeline or a later one. A new timeline takes a base backup at once. (Phase 2.) | A point-in-time recovery keeps the system identifier, so the chain is the same, and the newest base backup is on the old timeline. "The newest is older than `base_backup_every`" would skip the backup §3.5 step 8 asks for. |
| E41 | Retention dates a base backup by its stop time, and keeps one it cannot date. `retain_min = 0` is refused at start. A dropped backup loses its `backup.json` before its tar. Retention runs after each successful base backup, and then deletes every directory without `backup.json`. (Phase 2.) | The stop time is where a restore from it can start. A time that does not read is no reason to delete data. A crash between two deletions then leaves an incomplete directory, never a marker without its tar. After a success no other base backup runs, so a directory without its marker is a cut one. |
| E42 | The WAL range wait asks the store for each segment of the range (`head`) every second, for up to `max_archive_lag`. (Phase 2.) | A range is one to three segments; a listing of `wal/` is a week of segments. `max_archive_lag` is the delay past which the archive is already late. A wait past it fails the backup with no `backup.json`, and the next run tries again. |
| E43 | `db-backups` is the library call `db_backups(bucket, prefix)`, which returns the text the command prints. The `#[cmd]` file comes with the module in phase 4. (Phase 2.) | The generated commands, the settings layering and the `backups` binding are the module's (§8.2). No generated project uses the crate before phase 4. |
| E44 | `db-recover` downloads every WAL segment from the base backup's start to the end of the stored run with no gap, for every target, and every `.history` file. A gap refuses `--latest` and an `--lsn` past it; a time target replays up to the gap. (Phase 3; amends §3.5 step 4.) | A time names no segment: only the replay finds where it falls. Postgres stops at a time only on a commit past it, so a set cut at the target's segment fails as "past the end". |
| E45 | The replaying server is `postgres` itself, a child in a process group of its own, not `pg_ctl`. It has no TCP port and its socket is in a new private directory (`0700`) in the temporary directory. `restore_command` names `../restore-wal/%f`, a path relative to the data directory. (Phase 3; amends §3.5 step 5.) | A stop or a failure ends the server and its backends by the group, and never another process (the base backup's pattern). `<dir>` can be too long for a socket path (103 bytes on macOS). A relative path needs no quoting of `dir` in the shell that runs `restore_command`. |
| E46 | The end of the replay is read from the disk: `recovery.signal` is gone and `pg_controldata` reads `in production`. No connection. (Phase 3.) | The restored cluster has the password of the backup's day until E16 runs, and no client knows it. Found: a base backup's `pg_control` reads `in production` before the replay starts, so the state alone ends the wait at once. |
| E47 | The replaying server of `db-recover` archives with `basic_archive` into `<dir>/wal-spool` once it promotes. (Phase 3.) | Postgres marks the new timeline's `.history` file, and the old timeline's `.partial`, for archiving only when archiving is on at the promotion. Without it, the history never reaches the store, and the fence (E23) and a later recovery across the timeline need it. |
| E48 | `db-recover` holds `setup.lock` and `users.lock` from its start to the end of its swap. A start reads the marker `recover.swap` under `setup.lock`, and refuses while it exists, or while `data.restore/` exists without `data/`. `db-recover --resume` finishes a cut swap; a start does not. (Phase 3.) | A start that waits on `setup.lock` never sees a half-replaced cluster. A start with no `data/` would `initdb` an empty cluster beside the restored one. §7 says the start refuses; the way to finish stays a person's choice. |
| E49 | The base backup is downloaded whole to `<dir>/restore-base.partial` and its SHA-256 checked against `backup.json`; then it is decrypted, decompressed and unpacked. Before the download, a ranged read of its first 64 KiB checks the identity against the `age` header. (Phase 3.) | E10 checks the bytes before any decryption. The file costs the stored size, a fraction of the cluster (3.8 MB for 33 MB, §3.10), for the time of the unpack. A wrong identity fails after one small read (§7). |
| E50 | `db-backup-verify` replays the newest base backup to the end of the archive, or `--backup <id>` to its consistent point (`recovery_target = 'immediate'`). It sets a random superuser password in single-user mode and checks through `psql` on the private socket. It runs the binaries under `--db_embedded.dir`, installed there from the archive when missing, and changes no cluster there. (Phase 3.) | A named backup is proved by its own consistency, not by WAL that a newer backup also covers. The single-user step is E16's, so the check proves it too. The host that holds the identity may have no install. |
| E51 | The backup plugin archives and takes base backups only outside `development` and `test`, where `db_embedded` runs in production mode. In those two it starts nothing and logs one line. (Phase 4.) | The development server is shared by every process on its directory, the tests in parallel included: each would run an uploader on one spool, and a test run would fill the store. Production mode has one owner. |
| E52 | `db-embedded-backup` needs `commands`. (Phase 4; amends §8.2, which wrote the commands only with `commands`.) | The restore is `db-recover`, a command of the same binary. A project that archives and cannot restore has no backup. One code path, not two. |
| E53 | The backup module asks for WAL archiving at registration: a line in `register!` puts `WalArchiving` in the services, and the `db_embedded` plugin reads it in `configure` before it starts the server, then publishes its `SuperuserClient`. The backup plugin registers after `db_embedded` and `storage`, starts its two tasks in `start` and stops them in `begin_shutdown`. (Phase 4; amends §8.2, which said `configure` and `shutdown`.) | `needs` orders the backup plugin after `db_embedded`, whose `configure` starts the server: the backup plugin's own `configure` is too late for `archive_mode`, which needs a restart. Registration runs before any `configure`. `start` runs after the readiness gate, so a store probe that fails stops the start first. `begin_shutdown` of every plugin runs before `shutdown` of any, so the tasks stop before the server. |
| E54 | In phase 4 the fence (E23) stops the archiver and the base backups and fails `/readyz` with `fenced`. It does not stop the database. (Phase 4; amends E23 until phase 7.) | The server belongs to the `db_embedded` plugin, and its pool holds open connections: a stop from the backup plugin turns each request into an error, while a failed `/readyz` already takes the instance out of the load balancer. The stop comes with `db-promote` in phase 7, the step that makes a second primary likely. |
| E55 | The commands open the store's bucket from the storage settings (`stores::bucket`) and the server's config from the layers. They never build the application. (Phase 4.) | Building the application runs `db_embedded`'s `configure`, which starts the server: `db-recover` refuses a running server, and in production a second owner is refused. |
| E56 | The named binding is not a generation-time requirement. Without a named store, the generated plugin and commands stop with a `help:` line that names `brocanth add storage-s3@backups`, and `deploy/backup-no-store` reports it. (Phase 4.) | A named binding never meets a `requires` (object storage D20), and `store` is a run-time setting: the name the binding needs is known only to the config. The project still builds, so `add` can come in either order. |
| E57 | `check --deploy` has three rules beyond §8.3: `deploy/backup-no-store` (error: `store` names no named store, or one on `storage-db`), `deploy/backup-recipients` (error: `age` with no recipient) and `deploy/backup-retention` (warning: `retain_days` shorter than `base_backup_every`). (Phase 4.) | The first two are starts that fail: the check finds them before the deploy. The third is a window shorter than the setting says: retention then keeps `retain_min` backups by count alone. |
| E58 | The `backups` tab lives in `brocanth-db-backup` (feature `admin`), not in `brocanth-db`. (Phase 5; amends §8.4.) | The tab reads the archiver, the scheduler and the chain, which are in `brocanth-db-backup`. That crate depends on `brocanth-db`, and Cargo refuses the cycle back (E34). |
| E59 | The chain gaps are a gauge, `brocanth_db_archive_missing_segments`: the segments missing from the recovery window, counted from the scheduler's listing each minute. A scrape never lists the store. (Phase 5; adds to §8.5.) | A listing of a week of WAL at every scrape (each 15 to 60 s) costs store requests, and money on a cloud. The scheduler lists the chain each minute already, and a gap appears no faster than the archive. |
| E60 | With no base backup on the server's timeline, `brocanth_db_base_backup_age_seconds` counts from the start of the backups in this process. (Phase 5.) | `prometheus-client` writes an infinity as `inf`, which OpenMetrics does not accept. The time since the start is a lower bound of the real age: the alert at twice `base_backup_every` still trips, and a new install does not alert in its first minute. |
| E61 | `backup_now` asks the scheduler: a flag and a wake-up, and the scheduler takes one base backup at its next turn, with retention after. It is refused while one runs or one waits. A refusal is an answer (`BackupNow::Refused`), shown on the page the POST answers, never through the query string. (Phase 5.) | One at a time is the scheduler's rule, so the scheduler keeps it. A refusal in a link would let any link put words in front of an operator (the cache tab's rule). |
| E62 | The metrics live in `brocanth-db-backup` (feature `metrics`): `metrics::register` adds the series to the `brocanth-observe` registry and reads them from memory at each scrape. `brocanth-observe` gains no backup code. (Phase 5.) | The jobs series live in `brocanth-observe` behind a feature, but this crate links `age`, zstd and the Postgres tools: a project with metrics and no backups must not compile them. |
| E63 | The plugin puts a `BackupsHandle` on every request context from its construction: `Off` with the reason in `development` and `test`, `Running` once the tasks start, `Stopped` at the shutdown. The tab and the metrics read it. (Phase 5.) | The admin fills its late cell from the first request. A handle that exists before the start lets the tab say why there is nothing to show, where a missing one would be an error page. |
| E64 | The plugin registers the series in `after_config`, and only where the backups run. (Phase 5.) | The observability plugin publishes its `Observer` in `register`, and the framework runs `configure` before `register`: a lookup in `configure` finds none, and the series never show (found in the standalone run). In `development` the gauges would read zero, which looks like health. |
| E65 | `mise run standalone` checks the tab on a second project (`db-embedded-prod`, `db-embedded-backup` on a disk store, `observability-metrics`), run in `staging` beside the first. Its server starts from the archive in the per-user cache that `mise run embedded` downloads, checked against the pin at the start; the step downloads nothing, and `BROCANTH_STANDALONE_BACKUPS=0` skips it. (Phase 5.) | The first project runs on a Postgres container, and the backups need the embedded server. `staging` is outside `development` and `test` (E51) with the production rules, and needs no SMTP server beyond a setting. A second download path would need its own pin. |
| E70 | The upgrade library is `brocanth_db::embedded::upgrade` (feature `embedded`), not a part of `brocanth-db-backup`. (Phase 6; amends §8.2. Numbered from E70: phase 5 may add E58 and up in parallel.) | `db-upgrade` is a command of `db-embedded-prod` (E31), and a project without the backup module links no `brocanth-db-backup`. |
| E71 | Step 2 reads the old cluster with `pg_controldata` only: its checksum state, and a clean shutdown (a cluster that crashed is started and stopped once). `initdb` of the new cluster takes `-E UTF8` and the old checksum state; encoding and locale are not matched. (Phase 6; amends §5.2 steps 2 and 3.) | Checked on the real archives: `pg_upgrade` 16 and later gives the new `template0` the old one's encoding and locale (a new cluster made with `SQL_ASCII` and `C` came out `UTF8`, `en_US.UTF-8`). A checksum mismatch fails the check, and Postgres 17's `initdb` has checksums off where 18's has them on. No server start is needed to read either. |
| E72 | Step 5 is always a `pg_dump --format=custom` of the database with the old binaries, to `<dir>/pre-upgrade-<old>.dump`, with or without the backup module. (Phase 6; amends §5.2 step 5.) | `db-upgrade` belongs to `db-embedded-prod` and opens no store (E55); a base backup of the old cluster needs the archiver on the old major's chain, with the old binaries. The dump is the way back after a link or swap upgrade, and both majors' `pg_restore` read it. With the module, the old chain stays in the store until retention drops it. |
| E73 | A WAL spool that holds files at the swap moves to `wal-spool.pg<old>/`; a rollback puts it back. (Phase 6.) | The new cluster has a new system identifier and starts again at timeline 1. The uploader would put the old cluster's waiting segments into the new chain, under names the new cluster writes later: create-only puts with another hash then stop the uploader as a split brain (E11). |
| E74 | The statistics pass (`vacuumdb --all --analyze-in-stages --missing-stats-only`) runs at the first start after the upgrade, in the serving process, as a child in its own process group. The record keeps `stats_pending` until it exits 0; a stop ends it first, and the next start runs it again. (Phase 6; amends §5.2 step 8.) | The command stops its server when it ends, and a pass in the background would die with it. The pass does not block serving. |
| E75 | `<dir>/upgrade.json`, the record, holds the state (`upgrading`, `swapping`, `upgraded`, `rolling-back`), the mode, the old version, the old directory, the dump, and the renames as an ordered list. The next rename is a pure function of which sources and targets exist. A start refuses every state but `upgraded`; `db-upgrade --resume` finishes a cut swap; `--rollback` again finishes a cut rollback; a clone or copy upgrade cut during `pg_upgrade` starts again at the next `db-upgrade`. (Phase 6.) | One record answers the start check, the rollback (it needs the mode and the old directory) and `--forget-old`. One state machine covers the swap, the spool and the rollback. |
| E76 | The nightly test gets the previous archive from `fetch_previous_archive`, which checks it against `PREVIOUS_ARCHIVE_SHA256` before it caches or returns it. No `curl` and `sha256sum -c` in the job. (Phase 6; amends §8.6.) | The same check as the current archive's, in one place, run by the code under test. A wrong hash fails the step (`an_archive_that_does_not_match_its_pin_is_refused` covers both tables). |
| E77 | Without `--mode`, `pg_upgrade --check --clone` decides: a "could not clone" failure falls back to copy, which needs 1.1 times `data/` free (`statvfs`). (Phase 6.) | It is `pg_upgrade`'s own clone test, on the two directories it will use: no code per platform and file system. |
| E78 | The disk says what a cluster is: `data/standby.signal` makes a standby, and every start on it is a standby start (`restore_command` from `<dir>/restore-wal/`, no writes). `role = "standby"` decides only what an empty `dir` becomes. (Phase 7.) | Postgres removes the signal at the promotion, so the disk is right after a `db-promote` that the config does not know of. `brocanth-db` reads the file and needs no new setting: `db-embedded-prod` keeps its revision and its plugin file. |
| E79 | A standby writes nothing at start. Its superuser and application role have the primary's passwords: each is given as a secret, or is the primary's generated file copied into `dir`. The start checks each by a connection and sets none; without them the clone and the start refuse. (Phase 7; amends §3.6, where only the identity was the standby's.) | A standby is a copy of the primary's cluster, roles included, and a read-only server cannot change a password. Single-user mode would write WAL the primary never wrote, and the replay would break on it. |
| E80 | The clone runs in `register!` (`clone_on_first_start`), before `db_embedded` starts the server, and downloads every WAL file to the end of the stored run, as `db-recover --latest` plans it. (Phase 7.) | `db_embedded` starts the server in its own `configure`, and needs `data/` before it. `pg_ctl start -w` returns only when a hot standby accepts connections, which is after the base backup's stop LSN: its WAL must be on the disk first. |
| E81 | The prefetch lists `wal/` every 5 s and downloads each history file and each segment from the server's oldest needed file (`Latest checkpoint's REDO WAL file`, `pg_controldata`) up to 256 segments past it; each file is written beside its name and renamed. The prefetch, not `archive_cleanup_command`, deletes the segments before that file. (Phase 7.) | A restart replays from the last restartpoint's REDO file: a file deleted before it would stop the start. 256 segments (4 GiB) bound the disk of a standby far behind. `cp` never copies half a file. `pg_archivecleanup` in `archive_cleanup_command` needs the binary's absolute path quoted for a shell, which a relative `restore_command` avoids. |
| E82 | On a standby, `Backups::start` starts neither the archiver nor the scheduler: a thread looks each second for the promotion, then reads the new timeline and starts both. The generated backup plugin does not change. (Phase 7.) | A standby archives nothing and its timeline is the primary's until the promotion. The base backup E40 asks for at a new timeline follows at once. One library change, and no revision of `db-embedded-backup`. |
| E83 | The standby's readiness check answers `standby` from the replica plugin's `start` on; the start's own readiness gate, which runs before `start`, passes it. (Phase 7.) | `serve` runs every check once before it binds, and refuses to start on a failure (E53). A standby that fails the gate would never serve its probes. |
| E84 | `db-promote` runs beside the standby's serving process and connects to its server as the superuser. It watches the store for `archive_timeout` and 10 s: a new WAL file refuses the promotion (the old primary still archives) unless `--force` is typed. It downloads the rest of the store, waits until the replay reached the newest segment and stays there a second, then calls `pg_promote(true, 60)`. (Phase 7; in place of §4.3's "the primary still answers on its replication address", which v2 has.) | A store-fed standby knows no address of the primary; the store is what both see. `archive_timeout` bounds how long a live primary stays quiet. The catch-up means a promotion loses no write the store holds. |
| E85 | The fence stops the database too: `pg_ctl stop -D <dir>/data -m fast`, by its path, after the archiver, the scheduler and the readiness flag. (Phase 7; amends E54.) | Phase 7 makes a second primary likely. A stopped server takes no write that the new primary's chain will never hold; the failed `/readyz` alone leaves a client that bypasses the load balancer writing. |
| E86 | `db-upgrade` stops a server left on `<dir>/data` or `<dir>/data.next` (`pg_ctl stop -m fast`, by those two paths only) before it clears a clone or copy upgrade cut during `pg_upgrade`, and `db-upgrade --resume` does it first. (Phase 6 follow-up.) | `pg_upgrade` starts each cluster through `pg_ctl`, which detaches the server from the command's process group: a SIGKILL of `db-upgrade` leaves it running, and the next run would delete `data.next/` under a live server. A path names that cluster and no other process. |
| E90 | The primary's side of streaming is `EmbeddedConfig::streaming` (`StreamingPrimary`) in `brocanth_db::embedded::replication`, in production mode only, with a fixed `port`. (Phase 8. Numbered from E90: phase 7 adds E78 and up in parallel.) | The listen address, TLS, the hba lines and the role are server start settings, as `WalArchiving` is (E34). A development server is shared by every process on its directory and has no owner to open a port. A standby names the port in `primary`, and `port = 0` picks a new one at each start. |
| E91 | `listen` is one IP address, not a name. `0.0.0.0` and `::` are accepted. `allow` is a list of addresses or networks, and it must not be empty. (Phase 8.) | A name can resolve to more than one address. In a container the address is not known before the start, so the `hostssl replication` lines, not `listen_addresses`, are the limit. With no `allow`, no standby can connect, and the start says so. |
| E92 | The start writes the streaming lines into `pg_hba.conf` between two marker comments, and replaces the block at each start. With streaming on, it refuses any other line that is not `local` or loopback (`include*` too). With streaming off, it removes the block and refuses nothing. (Phase 8; amends §4.2.) | One block that the start owns can change with `allow`, and a removed setting goes back to localhost only. An operator's own network line is refused only when the server listens on the network. Without streaming it listens on localhost, so the line is harmless. |
| E93 | `brocanth_replicator` gets `LOGIN REPLICATION NOSUPERUSER NOCREATEDB NOCREATEROLE NOBYPASSRLS NOINHERIT` and the password at each production start. With streaming off, it loses `LOGIN`. A server in recovery skips both. (Phase 8.) | A changed secret takes effect at the next start, as `app_password` does. A role that cannot log in needs no password rotation. A standby is read-only, and it gets the role and the password from the primary's WAL. |
| E94 | The passfile holds one line, `*:*:replication:brocanth_replicator:<password>`, with `:` and `\` escaped. Every client that reaches the primary gets the password from that file, through `passfile=` in the connection string. (Phase 8.) | Only one role and one primary use the file, so a host and port match adds nothing, and the line stays the same when the primary changes address. `psql` with `replication=true` needs `dbname=replication` to match it (found in the test). |
| E95 | The standby creates its slot: `pg_basebackup --create-slot` at a clone, else `ensure_slot` over the replication protocol (`READ_REPLICATION_SLOT`, then `CREATE_REPLICATION_SLOT … RESERVE_WAL`). An invalidated slot (no restart LSN) is dropped and created again by the standby, never by the primary. (Phase 8; amends §4.2.) | A standby cloned from the store has no slot. Only a live standby asks for its slot again, so a dead standby's slot stays invalidated and holds nothing. If the primary created the slot again, the slot would hold up to the cap again and again. A slot made again holds WAL from that moment, so the standby replays the gap from the store and then streams. |
| E96 | `brocanth_db_replica_lag_bytes{slot}` is the replay lag while the standby streams, else the WAL the slot holds. An invalidated slot has no value. (Phase 8.) | The replay lag is what a failover loses. A disconnected standby is behind by at least what its slot holds. An invalidated slot measures nothing: the standby reads from the store, and `wal_status` shows `lost` in the tab. |
| E97 | The streaming test listens on the host's outbound address (the laptop's network, a container's eth0), not on a loopback address, and makes its CA and certificate with `rcgen` (a dev-dependency). It skips on a host with loopback only. (Phase 8; adds to §8.6.) | A loopback client matches `initdb`'s `host replication all 127.0.0.1/32` line. Only another address shows that the `hostssl` line lets a standby in and that plain text is refused. 127.0.0.2 does not do it: Linux sends to it from 127.0.0.1 (found in `mise run linux`), and macOS does not have it. No key or certificate is checked in. |
| E98 | A streaming standby's first start clones the primary over TLS (`pg_basebackup --create-slot --wal-method=stream`), and falls back to the store's clone (E80) on any failure, with the error in the log. `clone_from_primary_standby` is its own call beside `clone_standby`. (Phase 8; amends §4.2.) | A clone from the primary is current to the second and makes the slot in the same step. The store is the second source of §4.2: a primary that is down at the standby's first start costs lag, not a failed start. `Cloned` names a base backup of the store, which a clone from the primary has none of. |
| E99 | The store's prefetch (E81) keeps running on a streaming standby, and a `SlotKeeper` thread beside it calls `ensure_slot` every 30 s while `standby.signal` exists. A failure is logged once until the next success. (Phase 8.) | `restore_command` stays set (§4.2): Postgres reads the store whenever the stream stops, and needs the files there. 30 s bounds the time a store clone or a lost slot streams from the store only; one replication command each time costs nothing beside it. |
| E100 | `db-promote` on a streaming standby refuses while a TCP connection to `primary` opens within 3 s, before its watch of the store; `--force` skips both. (Phase 8; adds to E84.) | §4.3: a primary that answers on its replication address is alive. The check needs no credential, and a connection that a firewall drops answers nothing, as a dead primary does. |
| E101 | `StreamingPrimary` and `StreamingStandby` reach `db_embedded` through the services at registration (`stream` in `register!`), as `WalArchiving` does (E53); `db-embedded-prod` moves to revision 5 and `db-embedded-replica` to revision 2. (Phase 8.) | `db_embedded` starts the server in its own `configure`: the replica plugin's `configure` is too late for `listen_addresses` and `primary_conninfo`. One mechanism for every setting another module adds to the server. |

## 1. What exists today

### 1.1 In the code

| What | Where | Fit for this design |
|---|---|---|
| `db-backup <file>` | `embedded::backup`: `pg_dump --format=custom` of the application's database, from the running server or one it starts | Logical. Portable across majors. Not point in time. Stays as the cross-major and small-database tool. |
| `db-restore <file>` | `embedded::restore`: restores into a new database in one transaction, then swaps the names | Stays. E14 copies its swap rule. |
| WAL settings | none. `wal_level` is the Postgres default (`replica`), `archive_mode` is off, `max_wal_senders` is 10 | `replica` is enough for archiving, base backups and streaming. No `initdb` change is needed. |
| `pg_hba.conf` | `initdb`'s default with `password` replaced by `scram-sha-256` (`scram_only`). It holds `local replication all` and `host replication all` for `127.0.0.1/32` and `::1/128` | `pg_basebackup` connects over the socket or localhost as the superuser with no edit. |
| Server settings | `-c name=value` on the command line at each start (`ServerSettings::options`, production §11). `OWNED_SETTINGS` lists what a user may not set | E3's settings go the same way. The backup module adds `archive_mode`, `archive_library`, `basic_archive.archive_directory`, `archive_timeout` and `restore_command` to the owned list when it is on. |
| An operator's own archiver | Today `server_settings` may set `archive_mode` and `archive_command` | An operator can run pgBackRest or WAL-G now, if the image holds it. This stays possible without the backup module (§9). |
| Major version check | `check_major` refuses a `data/` of another major, and its `help:` line gives the dump-and-restore steps | E25 changes the `help:` line to name `db-upgrade` (built, §5.9). |
| Install check | `REQUIRED_BINARIES` (`postgres`, `pg_ctl`, `initdb`, `pg_dump`, `pg_restore`) | The modules add `pg_basebackup`, `pg_verifybackup`, `pg_controldata`, `pg_upgrade`, `pg_rewind`. An older copy without them is extracted again. |
| Superuser password | `superuser_password`, `superuser_password_previous`, the single-user recovery (production §8) | E16 reuses the single-user step. |
| Port retry | `start_server` picks again when a picked port is taken (production §12) | Every temporary server here (recover, verify, upgrade) starts with `port = 0` on a Unix socket and gets the retry for free. |
| Archive verification | `verify` checks every archive against `ARCHIVE_SHA256` before extraction, in every mode and from every source | E26 adds one more table for one previous major, under the same rule. |

### 1.2 In the docs

- `PLAN.md` §12 declines backups as a feature. It makes one exception:
  `db-backup` and `db-restore` for `db-embedded-prod`. Shipping a dump to
  a store stays the operator's job. This design asks to widen that
  exception (question 1).
- Production §6 defers replication, PITR and `pg_upgrade`. The object
  storage design gives the store (§9 named stores) and bounded streaming
  puts (§13).
- `framework-gaps.md` R17 (Rails multiple databases, GET to a replica)
  and P30 (PocketBase backups API, cron, `cronMaxKeep`) are the closest
  rows. This design answers P30 for the embedded case. It does not answer
  R17 (E24).

### 1.3 In the archive (checked 2026-12-06)

Listed from the cached `postgresql-18.7.0-aarch64-apple-darwin.tar.gz`
(no download). The Linux archives hold the same tools (§1.4).

- **Binaries:** `pg_basebackup`, `pg_receivewal`, `pg_verifybackup`,
  `pg_combinebackup`, `pg_walsummary`, `pg_archivecleanup`, `pg_rewind`,
  `pg_upgrade`, `pg_controldata`, `pg_checksums`, `pg_waldump`,
  `pg_resetwal`, `pg_createsubscriber`, and the usual clients.
- **Modules:** `basic_archive` (E3), `basebackup_to_shell`,
  `pg_stat_statements`, `auto_explain`, and the rest of contrib.
- **Extensions:** contrib only (`pgcrypto`, `pg_trgm`, `citext`,
  `hstore`, `postgres_fdw`, …). No PostGIS, no pgvector.
- **Libraries:** `libzstd`, `liblz4`, OpenSSL 3, ICU 79. So server-side
  TLS (E20) and `wal_compression = zstd` work.

### 1.4 Phase 0: checked on the real archive (2026-12-07)

Each fact above that came from memory, run against the pinned 18.7.0
archive. The macOS archive came from the cache, checked against its pin
first. The four Linux archives were downloaded to files: each upstream
`.sha256` file was compared with the pin in `embedded_pins.rs`, and each
download was checked with `shasum -a 256 -c` before `tar` listed it. A
wrong hash fails that step. Nothing from a Linux archive ran.

| Fact | Result | Evidence |
|---|---|---|
| `initdb` with `postgresql_embedded`'s arguments turns data checksums on | **Confirmed** | `postgresql_embedded` 0.22 runs `initdb -U postgres --auth=password --pwfile=… -E UTF8`, with no `--no-data-checksums`. `pg_controldata`: `Data page checksum version: 1`. So `pg_rewind` (§4.3) needs no `wal_log_hints` |
| `basic_archive` copies into a local directory | **Confirmed** | `archive_library = basic_archive`, `basic_archive.archive_directory = <dir>`: `pg_stat_archiver` counts 14 archived, 0 failed, and the files appear in the directory with their segment names |
| The size of an idle segment after zstd | **Measured: 1.1 to 1.3 KB** | A segment closed by `pg_switch_wal()` after one row is 16 MiB raw and 1,149 to 1,256 bytes at zstd level 3. The same with recycled segments (a checkpoint after 14 full segments) and with `wal_recycle = off`: Postgres fills the rest of a switched segment with zeros. E33 |
| `pg_basebackup --format=tar --pgdata=- --wal-method=none` writes the manifest into the stdout tar | **Confirmed** | `backup_manifest` is the last member of the stream (manifest version 2). It holds `System-Identifier` and `WAL-Ranges` (timeline, `Start-LSN`, `End-LSN`), the values `backup.json` needs |
| The end of a base backup waits for its WAL | **Found** | With `--wal-method=none` and archiving on, `pg_backup_stop` switches the segment and waits until the archiver has archived it: `NOTICE: all required WAL segments have been archived`. "Archived" means "in the spool" here, so §3.3 step 4 still waits for the store, and needs no `pg_switch_wal()`. A broken spool makes `pg_basebackup` wait without end: phase 2 gives it a timeout |
| `pg_verifybackup` checks a tar backup (Postgres 18) | **Confirmed, with two conditions** | A directory with `backup_manifest` and `base.tar` or `base.tar.zst` verifies (`backup successfully verified`). A changed byte fails it (`checksum mismatch for file "postgresql.conf" in archive "base.tar"`). Conditions: the manifest must sit beside the tar as its own file, and a tar backup needs `--no-parse-wal` (`pg_waldump cannot read tar files`) |
| `pg_upgrade` over a socket with `PGPASSWORD` and `scram-sha-256` | **Confirmed** | `pg_upgrade -b … -B … -d … -D … -s <socket dir> -p … -P … -U postgres` with `PGPASSWORD`: `--check` says `Clusters are compatible`; a wrong password fails the check (`password authentication failed`). It writes its scripts into the working directory, so `db-upgrade` runs it in `<dir>`. Run 18 to 18: one major is on the machine |
| `pg_upgrade --clone` (APFS) and `--swap` | **Confirmed** | Both upgrade, and the rows and `pg_trgm` 1.6 are there. After `--clone` the old cluster starts again with its rows: the rollback by rename of E27 works |
| Statistics survive, `vacuumdb --missing-stats-only` | **Confirmed** | `pg_stats` has the table's rows after the upgrade. `vacuumdb --all --analyze-in-stages --missing-stats-only` exits 0. `pg_upgrade` prints the same command |
| The system identifier after `pg_upgrade` | **Found: the new cluster's** | It is the identifier `initdb` gave the new cluster, not the old one. E10 holds: an upgrade always starts a new chain, even within one major |
| The Linux archives hold the same tools | **Confirmed** | `x86_64` and `aarch64`, glibc and musl: each holds `pg_basebackup`, `pg_verifybackup`, `pg_upgrade`, `pg_rewind`, `pg_combinebackup`, `pg_controldata`, `pg_receivewal`, `pg_archivecleanup`, and `lib/basic_archive.so` and `lib/amcheck.so` |

No fact was wrong. Two notes change the design text: E33 (no
`wal_recycle = off`) and §3.3 step 4 (Postgres already switches the last
segment).

## 2. Goals and non-goals

Goals:

1. **PITR.** A `db-embedded-prod` project with the backup module can
   restore its cluster to any second inside the last `retain_days`, with
   one command.
2. **RPO** of 60 s or less for the loss of the whole volume, while the
   store is reachable. RPO 0 for a process or host crash with the volume
   intact (Postgres's own WAL, as today).
3. **RTO** under 15 minutes for a 10 GB database on a cloud host (§6).
4. **Encrypted at rest** by default, with a key the serving host does not
   need to hold.
5. **Proven backups.** One command restores the latest chain into a
   temporary directory and checks it.
6. **A standby** on a second instance, promoted by hand, with a fence
   against the old primary.
7. **A major upgrade** in place, with a pre-check, a backup first, and a
   rollback for the default mode.
8. **Nothing ships unless asked.** A project without the modules gets no
   new file, setting or dependency.

Non-goals:

- **Automatic failover, consensus, a witness.** E22. Use a managed
  Postgres or Patroni with etcd when the SLA needs them.
- **Multi-primary, logical replication between writers, sharding.**
  Conflict resolution is an application design, not a framework default.
- **Synchronous replication.** With one standby, a down standby blocks
  every commit. It stays a `server_settings` choice for an operator who
  accepts that.
- **Read routing** (R17). E24.
- **A restore from the web.** The backoffice tab shows and starts a base
  backup. A restore stops the application, so it cannot run inside it.
- **Incremental base backups** (`pg_basebackup --incremental`,
  `pg_combinebackup`, Postgres 17+). A later item (§10, phase 9). Daily
  full backups of a PocketBase-sized database are cheap.
- **Backups of an external Postgres** (`db` without an embedded module).
  The operator or the provider owns that server.
- **Windows** (E32).

## 3. Backups and PITR

### 3.1 The flow

```text
           Postgres (local only)                 application process
  ┌─────────────────────────────────┐   ┌───────────────────────────────────┐
  │ WAL segment full or 60 s passed │   │ uploader: for each file, oldest   │
  │ basic_archive: copy + fsync ────┼──▶│ first: zstd → age → put (create-  │
  │   into <dir>/wal-spool/         │   │ only) → delete the spool file     │
  │                                 │   │                                   │
  │ pg_basebackup -Ft -Xnone -D - ──┼──▶│ scheduler: zstd → age → multipart │
  │   (a child of the app)          │   │ put; wait for the WAL range;      │
  │                                 │   │ write backup.json last            │
  └─────────────────────────────────┘   └──────────────┬────────────────────┘
                                                       ▼
                               named store `backups` (disk, S3, GCS, Azure)
```

### 3.2 The store layout

```text
<prefix>/pg18-7441892203011542817/
  base/20261206T020000Z/base.tar.zst.age     one object, the whole cluster
  base/20261206T020000Z/backup.json          written last (E6)
  wal/000000010000000000000041.zst.age
  wal/000000010000000000000042.zst.age
  wal/00000002.history.zst.age
```

`backup.json` holds: the start and stop LSN, the timeline, the start and
stop times, the Postgres version, the system identifier, the plaintext
and ciphertext sizes, the SHA-256 of the ciphertext, and the fingerprint
of each `age` recipient. It is plain JSON, not encrypted: it holds no row
data, and a listing must read it without the identity.

Each WAL object carries its ciphertext SHA-256 as object metadata.
`ObjectPath` (object-storage §2.1) accepts every name above.

### 3.3 Base backups

1. The scheduler checks the chain: no base backup, or the newest is older
   than `base_backup_every`.
2. It runs `pg_basebackup --format=tar --pgdata=- --wal-method=none
   --checkpoint=spread --manifest-checksums=SHA256 --label=brocanth-<id>`
   as the superuser, over the socket or localhost, with the password in
   `PGPASSWORD`. The `backup_manifest` is the last member of the tar
   stream (confirmed, §1.4).
3. The stdout stream goes through zstd and `age`, into
   `Bucket::put` as a stream (`base/<id>/base.tar.zst.age`).
4. It reads the start and stop LSN from the manifest, and waits until the
   uploader has stored every segment in that range (E6). Postgres
   switches the last segment itself and waits until it is in the spool
   before `pg_basebackup` ends (§1.4), so no `pg_switch_wal()` is needed.
5. It writes `backup.json`. Then it runs retention (E12).

At most one base backup runs at a time. A stop (SIGTERM) kills the
child, and the multipart put aborts (object-storage D78). The directory
without `backup.json` is deleted at the next run.

### 3.4 WAL archiving

- **Settings** at each start, on the command line: `archive_mode = on`,
  `archive_library = basic_archive`,
  `basic_archive.archive_directory = <dir>/wal-spool`,
  `archive_timeout = <archive_timeout>`.
- **The uploader** reads the spool every second (E36). It sends the
  oldest file first (by name: a timeline's segments, its `.partial`, then
  the next timeline's `.history`). A put that fails waits with a backoff
  (1 s to 60 s) and tries again; the lag and the spool are still measured
  each second. The spool file goes only after the put returns.
- **The spool can grow** while the store is down. `spool_warn` (default
  2 GB) logs an error. The spool and `pg_wal` share the volume, so the
  operator sizes the volume for one day of WAL.
- **Idle segments.** A segment that `archive_timeout` closes is still
  16 MiB, and about 1.2 KB after zstd: Postgres fills its tail with
  zeros, recycled or not (§1.4, E33). A quiet day is 1,440 segments, about
  2 MB in the store.

### 3.5 Restore to a point in time

```text
my-app db-recover --to "2026-12-06T10:15:00Z" \
    --identity-file /secure/backup.key --db_embedded.dir=/var/lib/my-app
my-app db-recover --latest  --identity-file …    # after the loss of a volume
my-app db-recover --lsn 0/4A000060 --identity-file …
my-app db-backups                                # the chain and the window; no identity needed
```

1. Refuse when a process holds `users.lock` (the application runs). Hold
   `setup.lock` and `users.lock` to the end of step 7 (E48).
2. Read the chain. Choose the newest base backup whose stop time is
   before the target. Refuse a target outside the window, with the window
   in the `help:` line.
3. Download the base backup, check its ciphertext SHA-256 against
   `backup.json`, then decrypt and decompress it into
   `<dir>/data.restore/` (E49). Run `pg_verifybackup --no-parse-wal` on
   the files.
4. Download every WAL segment from the base's start to the end of the
   stored run (E44), and every `.history` file, into `<dir>/restore-wal/`
   (E15). Check each hash.
5. Start Postgres on `data.restore/` with no TCP port, a Unix socket in a
   private directory (E45), `recovery.signal`, and on the command line:
   `restore_command = 'cp "../restore-wal/%f" "%p"'`,
   `recovery_target_time` (or `_lsn`), `recovery_target_timeline =
   latest`, `recovery_target_action = promote`, and archiving into the
   spool (E47). A target past the end of the WAL fails the recovery
   (Postgres 13+ refuses it), and the command reports it.
6. Wait for the promote (E46), stop the server, set the current superuser
   password in single-user mode (E16).
7. Rename `data/` to `data.before-<time>/` (when it exists), and
   `data.restore/` to `data/`. Delete `restore-wal/`. Print the path and
   size of the old directory.
8. The next start sees a new timeline with no base backup, and takes one
   at once (E13).

### 3.6 Encryption

- **Recipients** (`recipients = ["age1…"]`) are public keys. They are not
  secrets, and they may sit in the config file.
- **The identity** (`identity`, a secret: `--db_embedded_backup.identity_file`
  or `_env`) is needed only by `db-recover`, `db-backup-verify` and an
  archive-fed standby. The serving primary does not need it.
- **Several recipients** let two people or a key escrow each restore.
  A key rotation adds a recipient; the old one stays until the retention
  drops the last backup made for it. `backup.json` names the recipients
  of each backup.
- **Refusals at start:** no recipient and no `encryption = "none"`; an
  identity given with a cloud store on the serving primary prints a
  warning (it is allowed, for a self-verifying setup).
- **The store's own encryption** (SSE-S3, CMEK, Azure SSE) is
  complementary. The AGENTS section says to keep it on.

### 3.7 Who runs what

| brocanth runs, in the serving process | The operator runs or owns |
|---|---|
| WAL upload, scheduled base backups, retention, the fence check (E23), status for logs, metrics and the tab | The bucket, its region, its lifecycle and object-lock rules, and its credentials |
| `db-backups`, `db-recover`, `db-backup-verify`, `db-promote`, `db-upgrade` as commands of the same binary | When to run each command, with the application stopped where it says so |
| | The `age` identity, kept off the serving host; the schedule of `db-backup-verify` (a CI job, a cron on another host) |
| | Stopping the old primary before a promote; the DNS or load balancer switch |
| | Alerts on the metrics of §5.5 |

### 3.8 Verification

`db-backup-verify --identity-file … [--backup <id>]` does steps 2 to 6
of §3.5 in a temporary directory, with `--latest` as the target. Then it
connects and runs `SELECT count(*) FROM pg_class` and, for each database,
`amcheck`'s `bt_index_check` on the ten largest indexes. It prints the
restored LSN, the time it took, and the size. It deletes the directory.
It exits non-zero on any failure. A CI schedule runs it daily and
alerts on a failure.

### 3.9 Built: phase 1, WAL archiving (2026-12-07)

What works now, as a library. The module, its plugin file and the
`[db_embedded_backup]` section come in phase 4.

- **The server** (`brocanth-db`, feature `embedded`):
  `EmbeddedConfig::wal_archiving = Some(WalArchiving { timeout })` sets
  `archive_mode`, `archive_library = basic_archive`,
  `basic_archive.archive_directory = <dir>/wal-spool` (made `0700`) and
  `archive_timeout` on the command line at each start. While it is on,
  `server_settings` may not name those four, `archive_command` or
  `restore_command`; a timeout under one second and Windows (E32) are
  refused. Each refusal has a `help:` line. `EmbeddedPostgres::wal_spool`
  and `cluster()` (`cluster_identity`: the system identifier and the
  timeline from `pg_controldata`, run with `LC_ALL=C`) give the archiver
  what it needs. `pg_controldata` joins the binaries a complete install
  must hold.
- **The archiver** (`brocanth-db-backup`): `Archiver::start(bucket,
  config)` runs an `Uploader` on a thread of its own with its own
  runtime, every second. Each file: read, zstd level 3, `age` to the
  recipients (or zstd alone with `encryption = "none"`), a create-only put
  of the bytes at `<prefix>/pg<major>-<system id>/wal/<name>.zst[.age]`
  with `plainsha256` and `sha256` metadata, then the spool file goes. It
  skips `basic_archive`'s `archtemp…` files (and deletes one older than an
  hour) and names a stray file once in the log.
- **Status, not readiness (E18):** `ArchiverStatus` holds the state
  (running, halted, fenced, stopped), the timeline, the archived and
  failure counts, the last file and error, the lag (the age of the
  oldest spool file) and the spool's files and bytes: the values of the
  §8.5 metrics. Nothing reads it for `/readyz`. The log gets one line
  when puts start to fail, one when they work again, and an error each
  minute past `max_archive_lag` or `spool_warn`, each with a `help:` line
  that says the application keeps serving.
- **The fence (E23):** every 30 s the uploader lists
  `wal/<timeline + 1>` in its chain. A higher history file trips it once:
  the uploader stops, the state is `Fenced`, and `ArchiverConfig::on_fence`
  runs. Stopping the database and failing `/readyz` there is the plugin's
  part (phases 4 and 7).
- **Settings:** `BackupSettings::parse` takes the section's text values
  (`store`, `prefix`, `archive_timeout`, `encryption`, `recipients`,
  `max_archive_lag`, `spool_warn`) and refuses each bad one with its key
  and a `help:` line: `age` with no recipient unless `encryption = "none"`
  is typed, a recipient that is not an `age1…` key, a prefix that is not a
  store path. The layering (file, environment, `--db_embedded_backup.<key>`
  flags) is the generated config's, with the module in phase 4.
- **Not yet:** `NamedStore::bucket` (phase 4; the archiver takes any
  `Arc<dyn Bucket>`), the metrics exposition and the tab (phase 5), base
  backups (phase 2, built: §3.10).

Tests. Each pull request: the settings, the codec round trips, the
names and the layout (unit tests); the uploader over `FsBucket` with
synthetic files (`tests/archiver.rs`: order, a failed put that keeps its
file and every later one, an outage with the lag and spool reports and
the drain after, a retry of the same file, other bytes under a stored name,
an object with no hash, the fence, stray files, the thread's start and a
prompt stop); the same scenarios over S3, GCS and Azure in the database
job (`tests/clouds.rs`; the GCS emulator ignores `ifGenerationMatch`, so
its run skips the two that need a refused second put). The
`embedded-postgres` group (`tests/embedded.rs`, `mise run embedded`): a
real production server archives a forced segment, whole and once; the
archiver stops, the server closes another segment and restarts, and a new
archiver sends the waiting file; a setting archiving owns is refused
before anything starts.

A manual run on a laptop (2026-12-07): a production server archiving to
a disk store; a forced switch put the segment in the store once in 1.4 s.
With the store's root unreadable, two more segments waited in the spool,
the lag grew past a 3 s `max_archive_lag` with an error every 5 s, and
`SELECT` through the application's pool kept answering. With the store
back, the backlog drained in 2.7 s, one object per segment.

### 3.10 Built: phase 2, base backups (2026-12-26)

What works now, as a library. The plugin that starts the scheduler, the
`db-backups` command file and the `[db_embedded_backup]` section come in
phase 4 (E43).

- **The server** (`brocanth-db`): `EmbeddedPostgres::superuser_client`
  gives a `SuperuserClient`, whose `command("pg_basebackup")` connects to
  that server as the superuser, the password in `PGPASSWORD` (never on
  the command line). `pg_basebackup` joins the binaries a complete
  install must hold, so an older copy without it is extracted again.
- **One base backup** (`BaseBackup::run`, `brocanth-db-backup`): the
  source (`BaseSource::pg_basebackup`, with the arguments of §3.3 step 2)
  runs as a child. Its stdout goes through zstd and `age` (the archiver's
  `Encryption`) into one create-only streamed put of
  `base/<id>/base.tar.zst[.age]`, in 1 MiB chunks with four in flight.
  The id is the start time in UTC (`20261226T180308Z`). A tar reader on
  the same bytes keeps the `backup_manifest` member and checks each
  header's checksum. The stream ends only after the child exits 0 and the
  manifest is found; otherwise an error goes down the stream, and the put
  stores nothing. 30 minutes with no byte kill the child (E38). Then it
  checks the manifest's system identifier against the chain, waits until
  the store holds each segment from the start LSN's to the one before the
  stop LSN (E42), and writes `backup.json` (create-only) last. A stop kills
  the child and drops the put.
- **`backup.json`** holds the fields of §3.2: the id and label, the tar's
  object name, the Postgres version, the system identifier (as text), the
  timeline, the start and stop LSN, the first and last WAL segment, the
  start and stop times (RFC 3339, UTC), the plaintext and stored sizes,
  the SHA-256 of the stored bytes (E39), `age` or `none`, and the
  fingerprint of each recipient (the first 16 hex digits of the SHA-256 of
  its `age1…` text). It carries `format: 1`.
- **The scheduler** (`BaseBackups::start`): a thread of its own, with
  its own runtime. Every minute it lists the chain; a base backup is due
  when there is none on the server's timeline or a later one, or the
  newest started `base_backup_every` ago or more (`due`, E13, E40). After
  a success, retention runs; after a failure, it waits 15 minutes.
  `BaseBackupStatus` gives the running flag, the newest backup, the last
  duration and error, and the counts: the values of the two base backup
  metrics of §8.5.
- **Retention** (`Retention::plan`, a pure function of one listing, then
  `RetentionPlan::apply`): E12 with the rules of E41. The WAL before the
  start segment of the oldest kept backup goes, `.backup` labels and
  `.partial` files included; every `.history` file stays.
- **`db-backups`** (`db_backups(bucket, prefix)`, E43): every chain under
  the prefix, from one listing, with no identity: each base backup (id,
  timeline, WAL range, times, sizes, recipients), each directory without
  `backup.json`, each `backup.json` that does not read, the WAL count and
  range, and the recovery window from the oldest backup's stop to the end
  of the WAL with no gap. A gap is named, with a `help:` line.
- **Settings:** `base_backup_every` (at least one minute), `retain_days`
  and `retain_min` (at least 1) join `BackupSettings::parse`, each refusal
  with its key and a `help:` line.
- **The WAL segment size** is 16 MiB: the embedded `initdb` passes no
  `--wal-segsize`, so the segment names of a range are computed, not read.
- **Not yet:** the fence check before each base backup (§4.3): the
  archiver's check every 30 s covers the chain, and its `on_fence` stops
  the plugin's tasks in phase 4. The base backup tests over S3, GCS and
  Azure (the streamed put is object-storage's, tested there, §13). The
  `backup_now` call of the tab (phase 5).

Tests. Each pull request: `backup.json`'s times and ids, the manifest
reader, the arguments, the LSN and segment names, the streamed codec, the
`due` rule (empty chain, fresh and old backups, a new timeline, a clock
that went back), the retention planner (the window, the minimum, `0`
days, incomplete directories, the order of deletions, a time that does
not read), and the settings (unit tests). `tests/base.rs` over `FsBucket`
with a synthetic tar from `cat` in place of `pg_basebackup`: the tar
stored whole and decrypted back, `backup.json` only after the last WAL
segment arrives, `encryption = "none"`, a source that fails (its stderr in
the error), no manifest, not a tar, another cluster's manifest, a stall,
WAL that never arrives and the incomplete directory the next retention
deletes, the scheduler taking a due backup and dropping two old ones and
their WAL, the scheduler waiting while the newest is fresh, a prompt stop
during a backup, and the `db-backups` text (an empty store, a gap, an
incomplete directory). The `embedded-postgres` group (`tests/embedded.rs`,
`mise run embedded`), the nightly test of §10: a real production server
archives to a disk store; the scheduler takes the first base backup at
once; `pg_verifybackup --no-parse-wal` accepts its decrypted tar; a second
one follows; retention with `retain_days = 0` and `retain_min = 1` drops
the first and the WAL before the second's start; `db-backups` names the
second only.

Measured on a laptop (2026-12-26), the first base backup of a new cluster
with 1,000 rows: 33 MB of tar, 3.8 MB stored. Its spread checkpoint took
102 s for 1,001 dirty buffers, with no byte on the stream: the quiet time
E38 allows for. The test forces a `CHECKPOINT` first.

### 3.11 Built: phase 3, restore (2026-12-27)

What works now, as library calls. The `db-recover` and `db-backup-verify`
command files and their flags (`--identity-file`, `--resume`,
`--backup`, `--system-identifier`) come with the module in phase 4
(E43).

- **Targets** (`RecoveryTarget::parse`): exactly one of `--to` (RFC 3339
  with a zone, to the microsecond), `--lsn` and `--latest`. A time with
  no zone is refused: it names no instant. Each refusal has a `help:`
  line.
- **The plan** (`plan_restore`, a pure function of one listing): the
  newest base backup that stopped at or before the target (by stop time,
  or by stop LSN), or the one `--backup <id>` names, and the WAL of E44.
  Refused before any download: no complete base backup, a target before
  the window (the window is in the `help:` line), a time in the future,
  an LSN past the end of the archive, `--latest` with a gap (the `help:`
  line gives the `--lsn` of the gap), a base backup whose own WAL is
  missing. `choose_chain` takes the chain the system identifier names,
  else the chain of `data/`, else the only chain of this major.
- **`db-recover`** (`recover(bucket, RecoverConfig)`): §3.5 with E44 to
  E49. On a new volume it installs the binaries first, from the bundled
  or named archive. The password it sets is the one the next start
  connects with (`superuser_password_value`): the given secret, the
  `password` file, or a new generated one when no cluster exists. A
  failure before the swap deletes `data.restore/`, `restore-wal/` and the
  download, so `data/` is as it was. The server log of the last run stays
  in `<dir>/recover.log`. `Recovered::render` prints the base backup, the
  WAL count, the new timeline and checkpoint, and the old directory with
  its size.
- **The swap** (`swap_in`, `resume_swap`, `next_step`): write the marker,
  rename `data/` to `data.before-<time>/` (with `-2` when the name is
  taken), rename `data.restore/` to `data/`, remove the marker; an
  `fsync` of `<dir>` follows each step. `recover_resume` is `db-recover
  --resume`. A state that no swap leaves is refused, and nothing changes.
- **`db-backup-verify`** (`verify_backup(bucket, VerifyConfig)`): E50, in
  a new directory `brocanth-verify-<time>-<pid>/` (mode `0700`) under
  `work_dir`, deleted after a success and after a failure.
  `Verified::render` prints the base backup, the restored checkpoint and
  timeline, the size, the time, and for each database the `pg_class`
  count and the number of indexes `bt_index_check` passed.
- **The server** (`brocanth-db`): `lock_stopped`, `install_binaries`,
  `binary`, `superuser_password_value`, and
  `set_superuser_password_single_user`, which sends the statement on
  stdin, never on a command line, with statement logging off.
  `pg_verifybackup` and `psql` join the binaries a complete install
  holds. A start refuses an unfinished swap (E48).
- **Not yet:** the commands (phase 4); WAL downloads in parallel (one
  object at a time today); an unpack streamed from the store.

Tests. Each pull request: the target parser (each flag, zones, fractions,
each refusal), the planner (before, inside and after the window, an LSN
past the end, a gap for `--latest` and for a time, a missing base range,
a timeline switch, a base backup on a later timeline, a named backup),
the chain choice, the swap's state machine, a crash after each step
finished by `resume_swap`, a state no swap leaves, the start's refusal of
a marker, the identity file, the replay settings, the `pg_controldata`
reader and the socket directory (unit tests). The `embedded-postgres`
group (`tests/embedded.rs`, `mise run embedded`), the nightly test of
§10: a production server archives to a disk store with `age`; a base
backup; a row, a noted time, a row. `db-recover` while the server runs is
refused. A wrong identity and a target past the end fail, and leave
`data/` with nothing beside it. `--latest` onto a new volume restores
both rows. A marker left on that volume refuses the start, and
`--resume` clears it. `--to` the noted time, with a new superuser
password, keeps the first row only, on timeline 2, with
`00000002.history` in the spool; the start with the new password works.
`db-backup-verify` proves the chain and deletes its directory.

Measured on a laptop (2026-12-27): each replay of the test's chain, from
the start of `postgres` to its stop, takes about one second. The whole
test takes about 140 s.

### 3.12 Built: phase 4, the module (2026-12-27)

What works now: `brocanth add db-embedded-backup` in a project with
`db-embedded-prod`, `storage`, `commands` and a named store
(`storage-s3@backups`).

- **The store** (`brocanth-storage`): `NamedStore::bucket` is the bucket
  under a disk, S3, GCS or Azure store, `None` for a store in Postgres or a
  cloud store with no bucket; `stores::bucket` opens it from the settings
  alone, for a command (E55). `storage` moves to revision 2,
  `storage-routes` to 3.
- **The server** (`db-embedded-prod`, revision 3): its plugin reads
  `WalArchiving` from the services before it starts the server, and with
  archiving publishes its `SuperuserClient` (E53).
  `SuperuserClient::dir` gives the spool and the data directory.
- **The library** (`brocanth-db-backup`): `Backups` reads the cluster's
  identity, starts the archiver and then the scheduler, and wires the
  fence: it sets a flag, runs the caller's `on_fence`, and stops the
  scheduler (E54). The crate has `runtime` (default) and `scaffold`
  features: the CLI links the module and no `age`, zstd or Postgres.
- **The module** (`db-embedded-backup`, revision 1, part of `db`, needs
  `db-embedded-prod`, `storage` and `commands`, E52): the plugin file with
  `[db_embedded_backup]` (§8.1; `identity` is a secret with `_file` and
  `_env` only), the `archive_wal` line in `register!`, a readiness check
  that fails only on the fence (E18, E54), and the commands `db-backups`,
  `db-recover` (`--to`, `--lsn`, `--latest`, `--identity-file`,
  `--backup`, `--system-identifier`, `--resume`) and `db-backup-verify`
  (`--identity-file`, `--backup`, `--system-identifier`, `--work-dir`). The
  identity comes from `--identity-file`, else the `identity` secret. Off
  in `development` and `test` (E51). Without a named store the project
  builds and refuses at start (E56). The AGENTS section and
  [`docs/modules/db-embedded-backup.md`](modules/db-embedded-backup.md)
  say where the identity lives, the bucket's lifecycle and object lock,
  and the schedule of `db-backup-verify`.
- **`check --deploy`** (`brocanth-config`): the rules of §8.3 but
  `deploy/backup-identity-on-host`'s standby exception (no replica module
  yet), and the three of E57.
- **Not yet:** the metrics and the backoffice tab (phase 5); the
  database stop of the fence (built in phase 7, E85); a pgBackRest or
  WAL-G switch inside the module (§9 keeps it as `server_settings` without
  the module).

Tests. Each pull request: the module's shapes
(`crates/brocanth-db-backup/tests/scaffold.rs`: a disk store with a config
file, an S3 store from flags, no named store, the manifest rules) against
their goldens and rustfmt; `Backups` over `FsBucket` (`tests/serving.rs`:
the archiver sends, the fence sets the flag, runs the caller's part and
stops the scheduler, a stop during a base backup is prompt); the
`check --deploy` rules (`brocanth-config`, each rule on the configuration
that trips it); the storage and `db-embedded-prod` goldens. `mise run
generated -- brocanth-db-backup` builds both shapes and runs their own
tests: the plugin's environment rule and settings refusals, and
`db-backups` on a disk store.

### 3.13 Built: phase 5, the tab and the metrics (2026-12-27)

What works now: with `admin`, a `backups` tab in the admin and in the
standalone backoffice; with `observability-metrics`, the backup series on
`/metrics`. `db-embedded-backup` moves to revision 2.

- **The monitor** (`brocanth-db-backup`): `Backups::monitor` gives a
  `BackupsMonitor` that outlives the tasks: the archiver's and the
  scheduler's status, the fence, the settings a person reads
  (`BackupFacts`: the schedule, the retention, the recipients'
  fingerprints), a listing of the chain, and `request_base_backup`.
  `BackupsHandle` is the cell the plugin puts on each request context
  (E63).
- **The scheduler**: `BaseBackups::request` (E61), and two more status
  fields, `requested` and `missing_segments` (E59).
  `ChainListing::window` gives the recovery window as data
  (`RecoveryWindow`: from, end, first gap, missing count); `db-backups`
  prints it as before.
- **The tab** (`brocanth_db_backup::admin`, feature `admin`, E58):
  `BackupsData` with `overview`, `chain` (a keyset page, newest first, at
  most 50) and `backup_now`; `BackupsServe` and `RemoteBackups` carry it
  over the wire, and the data side checks `backups.read` and
  `backups.edit` itself (P3). The screen shows the window and its gap,
  the newest base backup and its age, the scheduler, the archiver (last
  segment, lag against `max_archive_lag`, spool, failures, last error),
  the fence, the encryption by fingerprint, a page of the chain (start,
  duration, sizes, LSN range, recipients, incomplete and damaged
  directories), and the restore commands with the application's binary
  name. "Back up now" shows for `edit` only. No restore, delete, key or
  credential crosses (P7).
- **The metrics** (`brocanth_db_backup::metrics`, feature `metrics`,
  E62): `register(metrics, handle)` and `BackupSample`, the seven series
  of `docs/modules/db-embedded-backup.md`. The failure counter adds what
  the archiver counted since the last scrape.
- **The module**: the dependency takes `admin` with `admin` and
  `metrics` with `observability-metrics`; the `AdminPanels` line; the
  plugin provides the handle and registers the series in `after_config`
  (E64). The
  AGENTS section names the two alerts of §8.5.
- **Not yet:** `replicas` and `brocanth_db_replica_lag_bytes` (phase 8).

Tests. Each pull request: `tests/panel.rs` over `FsBucket` with a
synthetic chain (two base backups, segment 4 missing): every call and
answer survives JSON; the page is the same in this process and over
`Loopback`, with the window, the gap and the chain; RBAC on both sides (a
reader sees and has no button, a reader's POST is 403 in the application
and refused by the data side over the wire, nobody else reads, an editor
queues one and a second press while it runs is refused with the reason);
a tab whose backups are off says why; the metrics of the running backups
by name and value. Unit tests: each series' name, type and value, the
counter's increments, the duration words, the id check. The module's
shapes and goldens (the disk shape with `admin` and
`observability-metrics`), and `mise run generated -- brocanth-db-backup`.
`mise run standalone` (E65): a second project in `staging` takes its
first base backup at the start; through the standalone backoffice the tab
is 403 with no session, and for the superuser shows the window, the
archiver and the chain; "Back up now" answers 303 to `?queued=1` and the
second base backup completes; the application's `/metrics` carries the
seven series.

Measured on a laptop (2026-12-27), the standalone backoffice over the
wire: the first base backup of a new cluster took 101 s (the spread
checkpoint), with the tab showing "a base backup runs now" until its
`backup.json`; a second press while it ran answered "Not queued: a base
backup runs now".

## 4. Replication

### 4.1 v1: a standby fed from the store

```text
primary instance                         standby instance
my-app serve                             my-app serve --db_embedded_replica.role=standby
  └─ archives WAL to the store ─────▶       └─ prefetches WAL into <dir>/restore-wal/
                                               Postgres: standby.signal,
                                               restore_command = cp …
```

- **Clone.** The first start of a standby on an empty `dir` restores the
  latest base backup (as `db-recover --latest`, without the promote),
  writes `standby.signal`, and starts Postgres with `hot_standby = on`.
- **Follow.** A prefetch task lists `wal/` and downloads each new segment
  into `restore-wal/`. Postgres in standby mode retries a missing file
  every 5 s (`wal_retrieve_retry_interval`), so a missing file only means
  "not yet". Replayed segments are deleted from `restore-wal/`.
- **Lag** = archive lag + prefetch interval: about 60 s with the
  defaults.
- **Needs the identity** on the standby, to decrypt. The standby holds a
  full copy of the data anyway, so it is as trusted as the primary.
- **Serves nothing** (E24). `/readyz` answers 503 with the reason
  `standby`, so a load balancer sends no traffic. `dbshell` works for
  read-only reports.

### 4.2 v2: streaming

- **The primary** opens one more address:
  `--db_embedded_replica.listen=10.0.0.5` adds it to `listen_addresses`
  on the same port. brocanth writes these `pg_hba.conf` lines at each
  start, and refuses any other non-local line:

  ```text
  hostssl replication brocanth_replicator <allow CIDR> scram-sha-256
  ```

  `ssl = on` with `tls_cert_file` and `tls_key_file` given by the
  operator. No non-local line names a database other than `replication`.
- **The role** `brocanth_replicator` has `LOGIN REPLICATION` only. Its
  password is a secret (`replication_password`, `_file`/`_env`). The
  primary sets it at each start, as for `app_password` (production §10).
- **The standby** clones with `pg_basebackup -C -S <slot>` over TLS
  (`sslmode=verify-full`, `tls_ca_file`), or from the store when the
  primary is not reachable. `primary_conninfo` names a `passfile` in
  `<dir>/replication.pgpass` (mode `0600`), written at each start.
  **Reason:** a password on the command line shows in `ps`. libpq reads a
  passfile. This is the one copy of a secret on the volume this design
  adds; the standby removes it at stop.
- **The slot** `brocanth_<standby name>` keeps the WAL the standby has
  not received. E21 caps it. An invalidated slot sends the standby to the
  store (`restore_command` stays set), and it catches up from there.
- **Lag** under one second on a LAN, asynchronous.

### 4.2.1 Built: phase 8, streaming (2026-12-28)

What works now: `source = "stream"` on a standby of `db-embedded-replica`
(revision 2), `listen` on its primary, in the library
(`brocanth_db::embedded::replication`, feature `embedded`) and the
module:

- **The primary** (`EmbeddedConfig::streaming`, `StreamingPrimary`, E90):
  the start adds `listen` to `listen_addresses` on the fixed `port`, sets
  `ssl = on` with the operator's certificate and key, and sets
  `max_slot_wal_keep_size` (2GB) and `idle_replication_slot_timeout` (1d)
  (E21). It writes the `hostssl replication brocanth_replicator <allow>
  scram-sha-256` lines between two markers in `pg_hba.conf` and refuses
  any other line that is not local (E92). It gives `brocanth_replicator`
  `LOGIN REPLICATION` and nothing else, with the password of the secret,
  at each start, and takes `LOGIN` away when streaming is off (E93).
  `server_settings` may not set what streaming sets. The start refuses a
  development server, `port = 0`, a name for `listen`, an empty or wrong
  `allow`, a missing TLS file, a key that others can read, and a bad cap,
  each with a `help:` line.
- **The standby** (`StreamingStandby`): `conninfo` is `primary_conninfo`,
  with `sslmode=verify-full`, the CA, and the password in
  `<dir>/replication.pgpass` (`write_passfile`, `remove_passfile`, E94).
  `clone_from_primary` takes a base backup over TLS with
  `pg_basebackup --create-slot`, and names a slot that another standby
  holds. `ensure_slot` creates a missing slot, and drops and creates
  again a slot that the primary invalidated (E95).
- **The slots** (`replication_slots`): each `brocanth_*` slot, its
  `wal_status`, why it was invalidated, the WAL it holds, and the
  standby's address and replay lag. `ReplicaSlot::lag_bytes` is the
  value of the series (E96).
- **`check --deploy`**: `deploy/replica-plain`, on the primary (`listen`
  without the two TLS files) and on a streaming standby (no
  `tls_ca_file`).
- **The tab and the series** (`brocanth-db-backup`): `BackupsMonitor`
  reads the slots through a `ReplicaSource`, the server's own
  `SuperuserClient` in a serving process. The `replicas` call
  (`ReplicasView`, `read`) shows each slot, its standby, its state
  (streaming, disconnected, invalidated and why), its WAL status, the WAL
  it holds and the replay lag; it crosses the backoffice wire. A failed
  read is an answer with its `help:` line. `brocanth_db_replica_lag_bytes`
  has one value per slot that measures a lag, read at each scrape (E96);
  a slot that is gone leaves the series.
- **The standby's start** (`EmbeddedConfig::streaming_standby`): on a
  standby (E78), `primary_conninfo` and `primary_slot_name` beside the
  store's `restore_command`, and the passfile, which the stop removes.
  `db-embedded-prod` (revision 5) reads both sides from the services
  (E101).
- **The module** (`db-embedded-replica`, revision 2): the keys of §8.1
  and `name`, with `replication_password` a secret (`_file`, `_env`); the
  `stream` line in `register!`; the clone from the primary with the store
  as fallback (`clone_from_primary_standby`, E98); the `SlotKeeper` beside
  the prefetch (E99); `db-promote` refuses while the primary answers
  (E100); the AGENTS section and
  [`docs/modules/db-embedded-replica.md`](modules/db-embedded-replica.md)
  give both sides' settings. `deploy/replica-settings` (phase 7) accepts
  `stream`.

Tests. Each pull request: the hba block written, replaced and removed; a
network line refused with streaming only; each refusal of a setting; the
role's statements; the passfile's escapes and mode; the connection
string; the slot states and the slot rows (unit tests in `brocanth-db`);
the `deploy/replica-plain` rule (`brocanth-config`); in `tests/panel.rs`,
the `replicas` call and answer through JSON, the two slots of a synthetic
source on the page in this process and over `Loopback`, and the series
with a value for the streaming slot and none for the invalidated one. The
`embedded-postgres` group (`production_streams_to_a_standby_over_tls`,
E97): a CA and a certificate made in the test; a primary that streams on
a second address; a clone over TLS with its slot, and a second clone with
the same name refused; plain text, a wrong CA and the superuser refused
on the streaming address; a raw standby that receives the rows, over TLS,
and whose lag reaches zero; a slot that passes a 48 MB cap while the
standby is stopped, reads `lost` and `wal_removed`, and that
`ensure_slot` makes again; then a missing slot created; with streaming
off, the lines go and the role cannot log in. The nightly test of §8.6
(`brocanth-db-backup`,
`a_streaming_standby_falls_back_to_the_store_when_the_cap_takes_its_slot`):
a primary that archives to the store and streams; a standby cloned from
it over TLS with its slot and no passfile left; the standby streams the
rows (`pg_stat_wal_receiver` reads `streaming`) with its passfile at mode
0600 while it runs; the primary's monitor reads the active slot;
`db-promote` refuses while the primary answers; the standby stopped, the
primary writes past the 48 MB cap and the slot reads `lost`; at the next
start the standby replays the gap from the store, its keeper makes the
slot again, and it streams again. The module's goldens and generated
tests (`stream` makes both sides, `source = "stream"` is a source).

Measured on a laptop (2026-12-28): the library test runs in 17 s (9 s in
the Linux container); the nightly test with the fallback in 22 s.

### 4.3 Failover

```text
# 1. Stop the old primary, or make sure it is gone (the operator's job).
# 2. On the standby:
my-app db-promote --db_embedded.dir=/var/lib/my-app
# 3. Point DNS or the load balancer at the standby instance.
# 4. Rebuild a new standby from the store, on the old host or another.
```

`db-promote` connects to the standby's server and calls `pg_promote()`.
The server takes a new timeline, writes `0000000N.history`, and archives
it. The instance then serves (`/readyz` goes green) and starts its own
base backup (E13). It refuses when the primary still answers on its
replication address, unless `--force` is typed.

**The fence (E23).** Every 30 s, and before each base backup, the
uploader lists `wal/*.history`. A timeline higher than the server's own
means another server took over this chain. The old primary then stops
the uploader, stops Postgres (`pg_ctl stop -m fast`), fails `/readyz`
with `fenced`, and logs the `help:` line: rebuild this instance as a
standby. Writes after the promote and before the fence are lost; the
window is at most 30 s plus the archive lag.

**Rejoin.** v1 re-clones the old primary from the store. `pg_rewind` is
faster for a large cluster, but needs data checksums or `wal_log_hints`
(Postgres 18's `initdb` turns checksums on by default, and
`postgresql_embedded` keeps them: §1.4). It is a later item.

Built (phase 7, E84): the refusal is a watch of the store for
`archive_timeout` and 10 s, not an address; `--force` skips it.

### 4.4 Why no automatic failover

A standby that promotes itself when it cannot see the primary promotes
on a network split too. Then two primaries take writes, and one set is
lost. The fix is a quorum: three voters (Patroni with etcd, or a
consensus library) and a fence that does not depend on the network that
failed. A one-binary deploy has none of that. A managed Postgres has it.
E23 is a cheap guard for the common case (a promoted standby and an old
primary that comes back), not a quorum.

### 4.5 Built: phase 7, the archive-fed standby (2026-12-27)

What works now: `brocanth add db-embedded-replica` in a project with
`db-embedded-backup`, a standby started with `role = "standby"` on an
empty `dir`, and `db-promote`.

- **The server** (`brocanth-db`, `embedded::standby`): `cluster_role`
  reads the disk (E78): no cluster, a standby (`standby.signal`), or a
  primary. A start on a standby adds `restore_command = cp
  "../restore-wal/%f" "%p"` and `recovery_target_timeline = latest`,
  refuses without the primary's passwords (`check_standby_passwords`), and
  checks them by a connection, writing nothing (E79). `running_client`
  gives the superuser client of a server another process runs.
  `stop_cluster` stops the server of one data directory by its path
  (`pg_ctl stop -m fast`, in a process group of its own); `RESTORE_WAL`
  moves here from `brocanth-db-backup`, which re-exports it.
- **The clone** (`clone_standby`, `brocanth-db-backup`): on an empty
  `dir` only, under `setup.lock` and `users.lock`: the newest base backup
  unpacked and checked with `pg_verifybackup`, the WAL to the end of the
  stored run, `standby.signal`, then one rename of `data.restore/` to
  `data/` (E80). A failure deletes what it made; the next start clones
  again.
- **The prefetch** (`Standby`, `prefetch_plan`, `below_floor`): E81, on a
  thread of its own. `StandbyStatus` gives the state (following,
  promoted, stopped), the files fetched, the newest stored segment, the
  floor and the last error. It ends when the server is promoted, and
  calls `on_promote`.
- **`db-promote`** (`promote`, `promote_step`): E84. `promote_step` is a
  pure function of what the command sees (the disk's role, the server,
  the files still missing, the replayed segment and the newest stored
  one, the watch, `--force`, the time), so each state has one next step:
  refuse, fetch, wait, promote, or done. `Promoted::render` prints the old
  and the new timeline, the LSN and what the operator does next.
- **The backups** (`Backups`): on a standby both tasks wait for the
  promotion (E82). Its `BackupsMonitor` says so: the `BackupsHandle` the
  plugin puts on each request answers the tab with why the backups are
  off and what `db-promote` changes, a base backup asked for is refused
  with that reason, and the metrics keep no value until the promotion (a
  backup age of a chain the standby does not write would raise the alert
  of §8.5). The fence stops the database (E85).
- **The module** (`db-embedded-replica`, revision 1, part of `db`, needs
  `db-embedded-backup`): `[db_embedded_replica]` with `role` and `source`
  (`stream` is refused until phase 8), the `clone_on_first_start` line in
  `register!`, a plugin that runs the prefetch on a standby and answers
  `standby` on `/readyz` from its `start` on (E83), and the command
  `db-promote` (`--force`, `--identity-file`). Off in `development` and
  `test`, as the backups are (E51). The AGENTS section and
  [`docs/modules/db-embedded-replica.md`](modules/db-embedded-replica.md)
  give the passwords, the failover steps and the fence.
- **`check --deploy`**: `deploy/backup-identity-on-host` skips a
  standby; `deploy/replica-settings` (error) reports a `role` or a
  `source` the start refuses.
- **`db-upgrade`** (E86): a server a SIGKILL left on `data/` or
  `data.next/` is stopped before the next run clears the cut upgrade, and
  by `--resume`.
- **Not yet**: streaming (phase 8); `pg_rewind` to rejoin (phase 9); the
  `replicas` call of the tab (phase 8); a standby's own plugins that
  write (a job worker fails on its read-only database: the AGENTS text
  says to keep a standby's configuration to `serve`).

Tests. Each pull request: the disk's role, the standby settings, the
password rule and a stop with no server (`brocanth-db` unit tests); the
prefetch plan (the floor, history files, `.partial` and labels never
fetched, the 4 GiB bound), the deletion below the floor, the local
listing, each step of `promote_step` and each refusal's `help:` line
(`brocanth-db-backup` unit tests); the module's shape against its golden,
the manifest rules, and the `check --deploy` rules. `mise run generated --
brocanth-db-backup` builds the shape and runs its tests (the role and
source refusals). The `embedded-postgres` group, the nightly test of §10
(`a_standby_follows_the_store_is_promoted_and_the_old_primary_is_fenced`):
a production primary with given passwords archives to a disk store with
`age` and takes its first base backup; a clone without the passwords is
refused; the clone makes a standby once; the standby starts read-only
with the primary's rows, refuses a write, and opens the application's
pool; its backups wait; the primary writes, and the prefetch brings the
rows to the standby; `db-promote` refuses the primary, then promotes the
standby with `--force` (timeline 2); the prefetch ends, the promoted
server takes a write and archives `00000002.history`; the old primary's
fence trips, sets the readiness flag, stops its scheduler and stops its
database. `brocanth-db`'s group: `a_cut_upgrade_leaves_no_server_running`
starts servers on `data/` and `data.next/` with `pg_ctl`, as `pg_upgrade`
does, and the next `db-upgrade` and `--resume` stop them.

Measured on a laptop (2026-12-27): the whole standby test takes 26 s,
the base backup and the clone included; the standby replays a forced
segment within one prefetch pass and the 5 s Postgres waits between two
asks for a missing file. The cut-upgrade test takes 11 s.

## 5. Major and minor upgrades

### 5.1 The command

```text
# The new binary (Postgres 19) is deployed; the application is stopped.
my-app db-upgrade --db_embedded.dir=/var/lib/my-app            # check, back up, clone or copy
my-app db-upgrade --check                                       # the check alone
my-app db-upgrade --mode=link                                   # explicit: no rollback but a restore
my-app db-upgrade --rollback                                    # back to the old cluster (clone, copy)
my-app db-upgrade --forget-old                                  # delete the old cluster and binaries
my-app db-upgrade --resume                                      # finish a swap a crash cut (E75)
```

With `[db_embedded] upgrade = "on-start"`, `serve` runs the same steps
when it finds an older `PG_VERSION`, and serves after. Without it, the
start refuses as today, and the `help:` line names `db-upgrade`.

### 5.2 The steps

1. **Find the old binaries.** A complete `server/<old major>.*/` on the
   volume (any minor of the old major). Else the archive that
   `--db_embedded.upgrade_archive` names, checked against
   `PREVIOUS_ARCHIVE_SHA256` (E26). Else refuse.
2. **Read the old cluster.** Start it on a socket, read the encoding,
   the locale and the locale provider of `template0`, and the checksum
   state (`pg_controldata`). Stop it cleanly.
3. **Make the new cluster.** `initdb` into `data.next/` with the same
   encoding, locale, provider and checksum state, and the same superuser.
   Apply `scram_only` to its `pg_hba.conf`.
4. **Check.** `pg_upgrade --check` with both binary directories, picked
   ports, the socket directory and `PGPASSWORD`. It reports a missing
   library, an incompatible type, or a prepared transaction. Nothing has
   changed yet.
5. **Back up.** With `db-embedded-backup`: a base backup of the old
   cluster, waited on (E6). Without it: `db-backup` to
   `<dir>/pre-upgrade-<old major>.dump`.
6. **Upgrade.** `pg_upgrade` in the chosen mode (E27). Its logs stay in
   `data.next/pg_upgrade_output.d/` on failure.
7. **Swap.** `data/` becomes `data.pg<old major>/`, `data.next/` becomes
   `data/`.
8. **Finish.** Start the new server. Run `ALTER EXTENSION … UPDATE` in
   each database for each extension whose installed version is not the
   default. Start `vacuumdb --all --analyze-in-stages --missing-stats-only`
   in the background. The backup module starts a new chain (E10).

### 5.3 Modes and rollback

| Mode | When | Disk | Time | Rollback |
|---|---|---|---|---|
| `--clone` (default when possible) | XFS or Btrfs with reflink, APFS | almost none | schema-bound: seconds to a minute | `db-upgrade --rollback`: rename back. Writes on the new cluster are lost |
| `--copy` (default fallback) | any filesystem with free space ≥ 1.1 × `data/` | the size of `data/` | plus size ÷ disk speed (10 GB at 300 MB/s: 35 s) | as clone |
| `--link` (typed) | one filesystem | none | as clone | restore from step 5 only: the old cluster is unsafe once the new one starts |
| `--swap` (typed, Postgres 18+) | one filesystem | none | as clone | restore from step 5 only |

`--rollback` works until `--forget-old`. It refuses after a `--link` or
`--swap` upgrade and names the backup from step 5.

### 5.4 Downtime

The application is down from the stop to the first serve after step 8.
For a typical brocanth database (under 10 GB, a few hundred tables) in
clone or link mode: about 1 to 3 minutes, most of it the backup of step 5
and two server starts. `pg_upgrade` itself is bound by the number of
schema objects, not by the data. Copy mode adds the copy time. The
statistics pass runs after the start and does not block it.

### 5.5 Extensions

The archive ships contrib only, and each major ships its own contrib.
`pg_upgrade --check` fails when a library the old cluster uses is
missing from the new binaries; the `help:` line names it. A project that
adds an extension from elsewhere (not possible with the pinned archive
today) owns its compatibility.

### 5.6 A standby and an upgrade

A standby cannot follow a major upgrade. After `db-upgrade` on the
primary, rebuild each standby from the new chain. Order for a minor
upgrade: the standby first, then the primary (the Postgres rule).

### 5.7 Minor upgrades

Unchanged (production §5): bump `POSTGRES_VERSION` and the pins
together, and the next start extracts the new binaries. New (E30): after
a clean start on the new minor, the start deletes every
`server/<version>/` of the same major but the current and one previous.
A rollback to the previous minor is a deploy of the previous binary.

### 5.8 The supply chain

- `embedded_pins.rs` gains `PREVIOUS_VERSION` and
  `PREVIOUS_ARCHIVE_SHA256`: one release of the previous major, eight
  hashes, with the same "bump together" note and the same rule (take each
  hash from the release's `.sha256` file and confirm it against your own
  download).
- `verify` takes the table to check against. An upgrade archive is
  extracted only after its pin matches.
- The generated Dockerfile does not change. The old binaries are on the
  volume. An image that needs the archive (a volume restored without
  `server/`) adds one `ADD --checksum=sha256:<previous pin>` line by
  hand; the module's page shows it.
- The nightly test downloads the previous archive with its pin checked
  before use (§8.3, E76).

### 5.9 Built: phase 6, major upgrades (2026-12-27)

What works now: `db-upgrade` in a project with `db-embedded-prod` and
`commands` (revision 4), and `upgrade = "on-start"`.

- **The pins** (`embedded_pins.rs`): `PREVIOUS_VERSION = "17.12.0"` and
  `PREVIOUS_ARCHIVE_SHA256`, eight hashes taken from the release's
  `.sha256` files and confirmed against a download of each archive
  (`shasum -a 256 -c`). `verify` takes the pins to check against;
  `fetch_previous_archive` downloads the previous archive for a test or a
  tool, and caches it only once it matches.
- **The library** (`brocanth_db::embedded::upgrade`, E70): `upgrade`
  (`UpgradeOptions { mode, check_only }`), `resume`, `rollback`,
  `forget_old`, each with a `render` of what it did. The steps of §5.2 with
  E71 to E77. Every child (`postgres`, `initdb`, `pg_dump`, `pg_upgrade`,
  `vacuumdb`) runs in a process group of its own and is stopped by the
  group; a server it starts listens on a private socket directory only.
  `pg_upgrade` runs in `<dir>` and its output goes to `<dir>/upgrade.log`;
  a failed check quotes its last lines and the files it wrote under
  `pg_upgrade_output.d`, then deletes `data.next/`.
- **The start**: a cluster of the previous major is refused with a
  `help:` line that names `db-upgrade` and `on-start`; a newer or older
  one keeps the dump steps. With `upgrade = "on-start"` it upgrades in the
  default mode first, under the same locks, and logs the summary. It
  refuses a record in any state but `upgraded`, and `data.next/` without
  `data/` (§7). The first start after an upgrade runs the statistics pass
  (E74).
- **Minor cleanup** (E30): a start that started the server deletes every
  `server/<version>/` of the current major but the current one and the
  newest older one. Another major's binaries stay for the rollback, until
  `--forget-old`.
- **The module** (`db-embedded-prod`, revision 4): `[db_embedded] upgrade`
  (`command` or `on-start`) and `upgrade_archive`, and with `commands`
  `src/commands/db_upgrade.rs` (`--check`, `--mode`, `--rollback`,
  `--forget-old`, `--resume`). The AGENTS section and
  [`docs/modules/db-embedded-prod.md`](modules/db-embedded-prod.md) give
  the steps and the `ADD --checksum` line for an image that needs the
  previous archive.
- **Not yet**: a base backup of the old cluster in step 5 (E72); a
  standby (phase 7) is rebuilt by hand after an upgrade (§5.6). Built in
  phase 7 (E86): the servers a SIGKILL of `pg_upgrade` left running
  (`pg_ctl` calls `setsid`, so they leave the command's group) are stopped
  by the next `db-upgrade` and by `--resume`.

Tests. Each pull request: the modes and the trigger, the `pg_upgrade`
arguments, the clone fallback and the free space rule, the
`pg_controldata` reader, the rename state machine with a crash after each
step and a state no rename leaves, the record and each refusal of a
start, a taken name, the old binaries (the volume's newest minor first, a
missing archive, a wrong pin with nothing extracted), the previous pins
for every target, the pruning of minors, and the refusals of
`check_major` (unit tests in `brocanth-db`); the module's goldens and its
generated tests (`upgrade` parses, a bad value is refused). The
`embedded-postgres` group (`tests/embedded.rs`,
`production_upgrades_a_cluster_of_the_previous_major`, `mise run
embedded`), the nightly test of §8.6: a Postgres 17.12 cluster made with
the old binaries, with rows, `pg_trgm` and the application role; a check
that fails (a `regproc` column) changes nothing; `--check` passes; the
upgrade installs the old binaries from the pinned archive, dumps, clones
(APFS) or copies (ext4), and moves a waiting spool file aside; the new
production server serves the rows and `pg_trgm`, and the statistics pass
ends; a rollback while the server runs is refused; `--rollback` brings
back the old cluster, its spool and its rows on the old binaries; `upgrade
= "on-start"` upgrades at start; a typed link upgrade refuses a rollback
and names the dump; `--forget-old` deletes the old cluster, spool and
binaries and keeps the dump.

Measured on a laptop (2026-12-27): a clone upgrade of the test's cluster
(49 MB, one database) takes 11 s with the archive extraction, 5 s
without; the whole test takes about 40 s.

## 6. RPO and RTO

**RPO**, by event:

| Event | Data lost |
|---|---|
| Process crash, host reboot, volume intact | none: Postgres replays its own WAL |
| Volume lost, store reachable until the loss | up to `archive_timeout` (60 s) plus the upload lag (seconds) |
| Volume lost while the store was down for T | T plus the above |
| Failover to a v1 standby | about the archive lag (60 s) |
| Failover to a v2 streaming standby | under 1 s, asynchronous |
| A bad write (a dropped table) | none: `db-recover --to` a second before it |

**RTO** for `db-recover --latest`, assuming 100 MB/s from the store,
decryption and decompression faster than that, and WAL replay at
30 MB/s on a small host:

| Database | Base download | WAL to replay (up to 1 day, `base_backup_every = 24h`) | Total |
|---|---|---|---|
| 1 GB (zstd: ~300 MB) | 3 s | 0.5 GB: 20 s | under 2 min with the starts |
| 10 GB (~3 GB) | 30 s | 5 GB: 3 min | 5 to 10 min |
| 50 GB (~15 GB) | 150 s | 20 GB: 11 min | 15 to 20 min |

The WAL replay dominates. A shorter `base_backup_every` cuts it. A v1
standby promotes in seconds: its RTO is the DNS or load balancer switch.

## 7. Failure modes

| Event | What happens | What stays |
|---|---|---|
| Store down | Puts retry with backoff. The spool grows. An error each minute past `max_archive_lag` (15 min) and past `spool_warn` | WAL in the spool. RPO grows with the outage |
| Volume full (spool, `pg_wal`) | Postgres stops with `PANIC` | the data on disk. Free space, start again; the spool resumes |
| Crash during a WAL put | The spool file stays. The next start puts it again; create-only and the same plaintext hash give success (E11, E35) | nothing lost |
| Crash between a disk store's object and its metadata | The retry finds an object with no `plainsha256` and writes it again (E37) | nothing lost |
| A stop while the store hangs | The put in flight is dropped; the stop does not wait for a backoff | the spool file, sent at the next start |
| Crash during a base backup | The multipart put is aborted, or the store's lifecycle rule takes it. No `backup.json` | an incomplete `base/<id>/`, deleted at the next run |
| `Exists` with another hash on a WAL put | The uploader stops with an error: two servers write one chain | the first writer's segment. The operator fences one server |
| A higher timeline in the chain | The fence (E23): stop, `/readyz` fails with `fenced` | the data on disk, for a rebuild or an inspection |
| Old primary cut from the network and from the store | Not fenced. It takes writes nobody will see | lost writes after the promote. The reason E22 forbids automatic failover |
| Standby slot past `max_slot_wal_keep_size` | Postgres invalidates the slot. The standby reads from the store | a larger lag until it catches up |
| Standby with no store and an invalid slot | It cannot catch up | a re-clone |
| `db-recover` target after the last WAL | Postgres refuses to promote short of the target. The command fails | `data/` as it was; `data.restore/` deleted |
| `db-recover` with a wrong identity | Decryption fails at the first chunk | `data/` as it was |
| A WAL object hash mismatch during a restore | The command fails and names the segment | `data/` as it was. Use an older target or another chain |
| Restored cluster with an old superuser password | E16 sets the current one in single-user mode | nothing to do |
| `pg_upgrade --check` fails | Nothing changed. The `help:` line quotes the check | `data/` as it was |
| `pg_upgrade` fails after the check | `data/` is intact in clone and copy mode. `data.next/` keeps the logs | the old cluster; the backup of step 5 |
| Crash between the two renames of a swap | The next start finds `data.next/` or `data.restore/` and no `data/`, or a marker (`recover.swap`, `upgrade.json` in `swapping`). It refuses with a `help:` line that names `--resume` | both directories |
| Old binaries missing for an upgrade | Refused, with the archive name and the previous pin in the `help:` line | `data/` as it was |

## 8. Code, config, modules, tests

### 8.1 Modules and config

```
brocanth add storage-s3@backups          # the store (object-storage §9)
brocanth add db-embedded-backup
brocanth add db-embedded-replica         # later; needs db-embedded-backup
```

```toml
[db_embedded]
upgrade = "command"            # or "on-start" (E25)
upgrade_archive = ""           # only when server/<old>/ is gone (E26)

[db_embedded_backup]
store = "backups"              # a named ObjectStore binding
prefix = ""                    # inside the store
archive_timeout = "60s"
base_backup_every = "24h"
retain_days = 7
retain_min = 2
encryption = "age"             # or "none", typed
recipients = ["age1…"]         # public keys: not secrets
# identity: a secret, never a value flag
max_archive_lag = "15m"
spool_warn = "2GB"

[db_embedded_replica]
role = "primary"               # or "standby"
source = "store"               # or "stream" (v2)
name = ""                      # standby, v2: the slot is brocanth_<name>
listen = ""                    # primary, v2: one address for replication
allow = []                     # primary, v2: CIDRs for the hba line
primary = ""                   # standby, v2: host:port
tls_cert_file = ""
tls_key_file = ""
tls_ca_file = ""
max_slot_wal_keep_size = "2GB"
idle_replication_slot_timeout = "1d"
# replication_password: a secret
```

Every key is also `$<APP>_DB_EMBEDDED_BACKUP__<KEY>` and
`--db_embedded_backup.<key>=…` (the layer order of every setting). The
secrets `identity` and `replication_password` have the `_file` and `_env`
flags only, as `superuser_password` has (production §8).

### 8.2 Library and generated code

- The crate `brocanth-db-backup` (E34: `brocanth-storage`, `age` and
  `zstd`, and `brocanth-db` with `embedded`):
  `Archiver`, `BaseBackups`, `Chain` (list, plan a restore, plan
  retention, pure functions over a listing), `recover`, `verify`,
  `promote`. Each blocks on its own runtime, as `backup` and `restore` do.
  `upgrade` is in `brocanth-db` (E70).
- `brocanth-storage`: `NamedStore::bucket`, `Some` for `storage-s3`,
  `storage-gcs`, `storage-azure` (the inner `CloudBucket`) and for
  `storage-fs` (an `FsBucket` on the binding's root), `None` for
  `storage-db`.
- Generated: `src/plugins/db_embedded_backup/mod.rs` starts the archiver
  and the scheduler in `configure`, after `db_embedded` and the storage
  plugin; it stops them in `shutdown` before the server stops. With
  `commands`: `db-backups`, `db-recover`, `db-backup-verify`; with the
  replica module, `db-promote`. `db-upgrade` comes with
  `db-embedded-prod` and `commands`.
- The AGENTS section says: the identity stays off the host; set the
  bucket's lifecycle rule (abort incomplete multipart uploads after one
  day); an object lock shorter than `retain_days`; schedule
  `db-backup-verify`.

### 8.3 `brocanth check --deploy`

| Rule | Level | When |
|---|---|---|
| `deploy/backup-unencrypted` | warning | `encryption = "none"` |
| `deploy/backup-store-local` | warning | the `backups` binding is `storage-fs`: the backups may share the volume they protect |
| `deploy/backup-identity-on-host` | warning | an `identity` is set in a production config without `role = "standby"` (the standby exception built in phase 7) |
| `deploy/backup-no-store` | error | `store` names no named store, or one on `storage-db` (E57) |
| `deploy/backup-recipients` | error | `encryption = "age"` with no recipient: the start refuses it (E57) |
| `deploy/backup-retention` | warning | `retain_days` is shorter than `base_backup_every` (E57) |
| `deploy/replica-plain` | error | `listen` set without `tls_cert_file` and `tls_key_file`, or `source = "stream"` without `tls_ca_file` (phase 8) |
| `deploy/replica-settings` | error | `role` is not `primary` or `standby`, or `source` is not `store` (built in phase 7) |

### 8.4 Backoffice: the `backups` tab

A panel in `brocanth-db-backup` (feature `admin`, E58), with a data
contract `BackupsData` (backoffice §7.6, P1 to P7). Built in phase 5
(§3.13); `replicas` in phase 8 (§4.2.1):

| Call | Level | Shows or does |
|---|---|---|
| `overview` | `read` | the recovery window, the newest base backup and its age, the archiver (last segment, lag, spool size, last error), the fence state |
| `chain` | `read` | a page of base backups: time, duration, sizes, LSN range, recipients' fingerprints |
| `replicas` | `read` | on the primary: each slot, its retained WAL, its standby's replay lag |
| `backup_now` | `edit` | queue one base backup (refused while one runs) |

No restore, no delete, no key and no store credential crosses (P7). A
restore and an upgrade stay commands.

### 8.5 Metrics

With `metrics`: `brocanth_db_archive_lag_seconds`,
`brocanth_db_archive_spool_bytes`, `brocanth_db_archive_failures_total`,
`brocanth_db_base_backup_age_seconds`,
`brocanth_db_base_backup_duration_seconds`,
`brocanth_db_replica_lag_bytes` (per slot), `brocanth_db_fenced` (0 or
1), and `brocanth_db_archive_missing_segments` (E59). Built in phase 5
(§3.13), the replica series in phase 8 (§4.2.1, E96). The AGENTS
section gives two alerts: the archive lag past 15 min, and
the newest base backup older than twice `base_backup_every`.

### 8.6 Tests

**Each pull request** (`mise run test`, no archive, no network):

- `Chain`: the restore planner (target before, inside and after the
  window, a timeline switch, a missing segment), the retention planner,
  the WAL name parser.
- The uploader against `FsBucket` with synthetic spool files: order,
  retry, create-only with the same and another hash, a crash between put
  and delete.
- `age` and zstd round trips, streamed, with the memory bound of
  object-storage §13.8.
- Settings: each refusal and its `help:` line.
- `pg_upgrade` argument builder and mode choice; the swap recovery on
  restart.
- Module goldens (`BROCANTH_BLESS=1 cargo test -p brocanth-cli --bin
  brocanth -- generator_writes`), `docs_check`, `check --deploy` rules.

**Each pull request, database job** (MinIO, fake-gcs-server, Azurite
already run there): the uploader and the chain over each cloud
`Bucket`, with synthetic files. No Postgres server is needed.

**Nightly** (`mise run embedded`, which already downloads the pinned
archive; add the MinIO service to the nightly `embedded` job):

- A real server with archiving into `FsBucket` and MinIO; a base backup;
  rows written before and after a noted time; `db-recover --to` that
  time; the rows match. A target past the end fails and leaves `data/`.
- `kill -9` during a WAL put and during a base backup; the next start
  resumes, and the chain is whole.
- `db-backup-verify` on the chain.
- An archive-fed standby on a second `dir`: it catches up, `db-promote`
  promotes it, and the old primary fences itself.
- v2: a streaming standby over TLS (a test CA made in the test), a slot
  that passes `max_slot_wal_keep_size`, the fallback to the store.
- `db-upgrade` from the previous major: the job downloads
  `PREVIOUS_VERSION`'s archive to a file, checks it against its pin with
  `sha256sum -c` before use, and runs `--check`, copy and link modes
  (the Linux runner's ext4 has no reflink; clone runs on a macOS laptop
  by hand before a merge), `--rollback`, and `ALTER EXTENSION … UPDATE`
  on `pg_trgm`.

**Generated** (scoped runs): one shape `db-embedded-backup` with
`storage-s3@backups` and `commands`, built and tested.

## 9. Build or reuse

| Tool | Licence | What it gives | Why not here |
|---|---|---|---|
| **pgBackRest** | MIT | The reference: parallel, incremental, encryption, S3/GCS/Azure, verify, PITR, standby restore | A C binary per target to pin and bundle, not in the theseus archive; no official musl, macOS or Windows builds; its own config file and repository. It fits a server you run, not one binary |
| **WAL-G** | Apache-2.0 | One Go binary, delta backups, S3/GCS/Azure, libsodium encryption | The same shipping cost; it calls back into the store with its own credentials and config |
| **Barman** | GPL-3.0 | A backup server for many Postgres servers | A separate Python service. The licence is fine for an operator's tool, but nothing to link |
| **Litestream** | Apache-2.0 | SQLite WAL streamed to object storage from beside the app | SQLite only. Its shape (the app ships its own WAL to a bucket, restore is one command) is the model E2 and E3 copy |
| **pg_basebackup, pg_verifybackup, pg_upgrade, pg_rewind, basic_archive** | PostgreSQL | Everything this design runs | Reused: already in the pinned archive |
| **`age` crate** | MIT OR Apache-2.0 | Streaming encryption to X25519 recipients | Reused |
| **`zstd` crate** | MIT (libzstd BSD) | Streaming compression | Reused |
| **`object_store`** (through `Bucket`) | Apache-2.0 | S3, GCS, Azure, multipart | Reused, already linked |

**Recommendation: build the orchestration, reuse every tool.** The Rust
part is a spool uploader, a scheduler, a chain planner and four
commands: about the size of the streaming work (§10). The hard parts
(consistent base backups, WAL replay, `pg_upgrade`) stay in Postgres's
own tools. An operator who outgrows this (several servers, a
compliance-grade backup server) drops the backup module and sets
`archive_command` for pgBackRest or WAL-G through `server_settings`, as
today. The AGENTS section says so.

## 10. Phases

| Phase | Work | Gate | Hours |
|---|---|---|---|
| 0 (**built** 2026-12-07, §1.4) | Spikes on the real archive: the manifest in the stdout tar; `pg_verifybackup` on a decrypted `.tar.zst`; the size of an idle zstd segment with and without `wal_recycle = off`; data checksums after `postgresql_embedded`'s `initdb`; `pg_upgrade` over a socket with `PGPASSWORD` and `scram-sha-256`; the system identifier after `pg_upgrade`; the Linux archives hold the §1.3 binaries | a note per spike in this doc; each answer changes a decision or confirms it | 5-7 |
| 1 (**built** 2026-12-07, §3.9) | Archiver: settings on the command line, owned settings, the spool uploader, the layout, zstd, `age`, create-only with hash, the fence check, status | PR tests on `FsBucket` and the clouds; nightly: a real server archives and a restart resumes | 16-20 |
| 2 (**built** 2026-12-26, §3.10) | Base backups: the streamed `pg_basebackup`, the WAL range wait, `backup.json`, the scheduler, retention, `db-backups` | nightly: a chain with two base backups and retention that drops the first | 12-16 |
| 3 (**built** 2026-12-27, §3.11) | Restore: `db-recover` (time, LSN, latest), the single-user password, the swap and its recovery; `db-backup-verify` | nightly: the PITR row test; a target past the end; a wrong identity | 16-20 |
| 4 (**built** 2026-12-27, §3.12) | Modules: `db-embedded-backup` manifest, settings, secrets, plugin file, commands, `NamedStore::bucket`, `check --deploy` rules, AGENTS text, `docs/modules/db-embedded-backup.md`, goldens | `mise run scaffold`, goldens, `docs_check`, the generated shape builds and its tests pass | 10-14 |
| 5 (**built** 2026-12-27, §3.13) | Backoffice `backups` tab and metrics | panel tests over `Loopback`; the tab in the standalone run (`mise run standalone`) | 8-10 |
| 6 (**built** 2026-12-27, §5.9) | Major upgrade: `PREVIOUS_*` pins, `verify` over a table, `db-upgrade` (check, backup, modes, swap, rollback, forget), `upgrade = "on-start"`, extensions, stats pass; minor cleanup (E30) | nightly: the upgrade test from the previous major with the pinned download; a wrong hash fails the step | 18-24 |
| 7 (**built** 2026-12-27, §4.5) | Archive-fed standby: clone from the store, prefetch, `standby.signal`, `/readyz` reason, `db-promote`, the fence end to end; `db-embedded-replica` module (store source) | nightly: standby catch-up, promote, old primary fenced | 12-16 |
| 8 (**built** 2026-12-28, §4.2.1) | Streaming: the extra listen address, the hba lines, TLS, the role and its secret, the slot and its caps, the passfile, the store fallback; `replicas` in the tab | nightly: TLS standby, slot invalidation and fallback; `deploy/replica-plain` | 16-22 |
| 9 | Later, not in this total: incremental base backups (`pg_combinebackup`), `pg_rewind` rejoin, a standby that takes the base backups, read routing (its own design) | | — |
| 10 | Docs: ADR 18 in `PLAN.md` (amends §12), production §6 marked answered, `docs/modules/db-embedded-prod.md`, this doc to "accepted" with "Built" notes | `docs_check` | 3-4 |
| | Total (phases 0 to 8 and 10) | | 116-153 |

Phases 1 to 5 give PITR and ship first. Phase 6 does not depend on 1 to
5 (it uses `db-backup` when the backup module is absent), so it can run
in parallel. Phase 7 needs 1 to 3. Phase 8 needs 7.

## 11. Options considered

**How WAL leaves the server.**

| Option | For | Against |
|---|---|---|
| **`basic_archive` to a local spool, the app uploads (E3)** | No shell, no credentials in Postgres; durable before "done"; uploads batch and retry in one place | The spool uses the volume; RPO includes the upload lag |
| `archive_command` that runs the app binary per segment | No spool | A process start per 16 MiB; the binary must load its config and secrets in a child of Postgres; a shell |
| `pg_receivewal` as a child, streaming partial segments | Sub-second local RPO | A local copy on the same volume protects nothing; uploading `.partial` files again and again costs requests; a slot to manage |
| The replication protocol in Rust | No child process | A protocol client to write and keep correct, for what `basic_archive` does |

**Where the backups go.**

| Option | For | Against |
|---|---|---|
| **A named binding of `ObjectStore` (E7)** | One copy of the cloud code, secrets, probes; `explain` and `check --deploy` see it | A project needs the `storage` module; `NamedStore` gains a `Bucket` |
| A URL in `[db_embedded_backup]` with its own credentials | No storage module | A second copy of every backend's settings and secrets |
| A local directory only, the operator syncs it | Smallest | The volume loss case is the operator's again; that is today |

**Encryption.**

| Option | For | Against |
|---|---|---|
| **`age` recipients (E8)** | The host holds no decryption key; several recipients; streaming | A key to keep safe off the host; an archive-fed standby needs it |
| A passphrase (`age` scrypt, or AES-GCM from a secret) | One secret | The secret sits on the host; scrypt per WAL segment costs about a second |
| The store's encryption only (SSE) | Nothing to build | A leaked bucket credential reads everything |

**Replication.**

| Option | For | Against |
|---|---|---|
| **Store-fed first, streaming second (E19, E20)** | v1 opens no port and reuses PITR; v2 adds lag under a second with a fallback | v1 lag of about 60 s |
| Streaming only | Lowest lag | A network listener and TLS from day one; a slot to cap; no fallback |
| Logical replication | Per-table, across majors | Not a standby: no DDL, sequences lag, no failover state |

**The upgrade trigger.**

| Option | For | Against |
|---|---|---|
| **A command, with `on-start` opt-in (E25)** | A deliberate step; the opt-in covers a platform with no shell | Two paths to test (they share the steps) |
| Always at start | No step to forget | A routine restart runs the riskiest operation |
| Dump and restore only (today) | Simplest, works across any majors | Downtime grows with the data; needs a second directory |

**The default upgrade mode.**

| Option | For | Against |
|---|---|---|
| **Clone, then copy, link or swap typed (E27)** | The default can always roll back by a rename | Copy needs free space equal to `data/` |
| Link by default | Fast, no space | No rollback but a restore |

## 12. Questions for the owner

Each question has the recommended answer first.

1. **Amend `PLAN.md` §12 for `db-embedded-prod`?** Recommended: yes,
   with ADR 18. The binary ships WAL and base backups to a store the
   operator names. Trade-off: §12 called a backup wrapper "negative
   value". The reason holds for an operator-run Postgres. With an
   embedded one, there is no operator-run server to attach pgBackRest to,
   and "ship the dump yourself" leaves an RPO of a day.
2. **Build on Postgres's tools, or ship pgBackRest or WAL-G?**
   Recommended: build the orchestration, reuse the tools (§9).
   Trade-off: about 120 to 150 hours, and brocanth owns the correctness
   of the chain planner. The other path ships a second binary per target
   with its own config.
3. **Backups through a named store binding?** Recommended: yes,
   `ObjectStore[backups]` (E7). Trade-off: a project needs the `storage`
   module. Its own URL setting would avoid that, and duplicate every
   backend's settings and secrets.
4. **Encryption on by default with `age` recipients?** Recommended: yes,
   and `encryption = "none"` must be typed (E8). Trade-off: a lost
   identity makes every backup unreadable; the AGENTS text and the
   module page say to keep two recipients.
5. **Defaults: `archive_timeout` 60 s, `base_backup_every` 24 h,
   `retain_days` 7, `retain_min` 2?** Recommended: yes. Trade-off: a
   quiet application archives 1,440 segments a day (small after zstd);
   seven days of WAL and base backups fill the store.
6. **The archiver never fails `/readyz`?** Recommended: yes (E18).
   Trade-off: a store outage is silent to a load balancer; it shows in
   logs, metrics and the tab only.
7. **`db-recover` downloads all WAL first?** Recommended: yes (E15).
   Trade-off: local disk for the WAL in range (up to `base_backup_every`
   of WAL). Streaming it as Postgres asks needs a waiting
   `restore_command`, which `cp` cannot be.
8. **Replication v1 fed from the store, streaming as v2?** Recommended:
   yes (E19, E20). Trade-off: v1 lag of about 60 s.
9. **A standby serves no requests in v1?** Recommended: yes (E24).
   Trade-off: the second instance is idle until a failover. Read routing
   needs its own design (which writes a GET makes, sessions, CSRF).
10. **Manual failover only, with the store fence?** Recommended: yes
    (E22, E23). Trade-off: a person must act at failover time; RTO
    includes their response time.
11. **Upgrade by command, with `upgrade = "on-start"` as an opt-in?**
    Recommended: yes (E25). Trade-off: a deploy of a new major on a
    platform with no shell needs the opt-in; without it, the start
    refuses as today.
12. **Clone or copy by default, link and swap only when typed?**
    Recommended: yes (E27). Trade-off: copy mode needs free space equal
    to `data/` on a filesystem without reflink (ext4).
13. **Pin one previous major in `embedded_pins.rs`?** Recommended: yes
    (E26). Trade-off: eight more hashes to bump with each major; they
    are used only when `server/<old>/` is gone.
14. **Unix only in v1?** Recommended: yes (E32). Trade-off: none today,
    as production on Windows is untested.
