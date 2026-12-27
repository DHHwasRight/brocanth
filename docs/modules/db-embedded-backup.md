# `db-embedded-backup`

WAL and base backups of the embedded Postgres to a named store, encrypted with age: a restore to any second of the last week.

The wizard shows it under the database, in the Data question:
*Backups of the embedded Postgres, with a restore to a point in time*.

| | |
|---|---|
| Categories | **Enhancer** |
| Wizard question | Data |
| Default | off |
| Presets | none |
| Part of | [`db`](db.md), off until you tick it |
| Conflicts | [`static`](static.md): this module needs a running server |
| Outside the runtime | no |
| Development only | no: `brocanth check --deploy` accepts it |
| Crates | `brocanth-db-backup` |
| Without it | no backups of the embedded database; a lost volume loses everything since the last dump |

<!-- generated: capabilities -->
## Capabilities

Generated from the manifest; do not edit. `docs_check` compares it. After a manifest change, run `BROCANTH_BLESS=1 cargo test -p brocanth-cli --bin brocanth -- docs_check`.
An option is set at build time in `src/modules/db_embedded_backup.rs`. A setting is read at run time from these layers, lowest first: the default, the module file, the config file (with a `ConfigSource`), the environment, the flags.

| | |
|---|---|
| Needs | [`db-embedded-prod`](db-embedded-prod.md): it archives the WAL of the server that module starts; an external Postgres is backed up by its operator; [`storage`](storage.md): the backups go to a named store, such as `storage-s3@backups`, which the storage plugin opens; [`commands`](commands.md): a restore is the command `db-recover`, run with the application stopped: a backup with no way back is no backup |
| After | [`db-embedded-prod`](db-embedded-prod.md), [`storage`](storage.md), [`commands`](commands.md) |
| Provides | none |
| Requires | none |
| Uses | none |
| Adapts to | none |
| Contributes | `AgentsSection` `db-embedded-backup`: where the backups go, who holds the key, and how a restore runs |
| Collects | none |
| Exports | none |
| Hooks | none |
| Options (build time) | none |
| Settings (run time) | `[db_embedded_backup]`: `store`, `prefix`, `archive_timeout`, `base_backup_every`, `retain_days`, `retain_min`, `encryption`, `recipients`, `max_archive_lag`, `spool_warn`, `identity` (secret) |
<!-- end generated: capabilities -->

It is the point-in-time recovery of
[`db-embedded-prod`](db-embedded-prod.md): the binary ships the WAL and
the base backups of its own server to an object store, and one command
restores the cluster to any second inside the window. The decisions and
their reasons are in
[Embedded Postgres operations](../embedded-postgres-operations.md) (E1 to
E57).

## Opt in

```
brocanth add storage-s3@backups        # the store: a named binding
brocanth add db-embedded-backup        # needs db-embedded-prod, storage, commands
age-keygen -o backup.key               # keep this file off the serving host
```

```toml
[db_embedded_backup]
recipients = ["age1…", "age1…"]        # public keys: not secrets; give two

[storage.backups]
bucket = "my-app-backups"
region = "eu-west-1"
```

Without a named store the project still builds: the start and the
commands stop with a `help:` line that names `brocanth add
storage-s3@backups`.

## What runs, and where

| | In the serving process | As a command, the application stopped |
|---|---|---|
| WAL | `basic_archive` copies each finished segment into `<dir>/wal-spool`; the archiver sends it to the store each second, oldest first | |
| Base backups | at the first start, then each `base_backup_every`; retention after each | |
| Listing | | `db-backups` (the application may run) |
| Restore | | `db-recover --to`, `--lsn`, `--latest`, `--resume` |
| Proof | | `db-backup-verify`, where the identity is |

Backups run outside `development` and `test` only. The development
server is shared by every process on its directory, the tests included,
and an archiver in each would race on one spool (E51). To try the module
on a laptop, run in production mode:
`MY_APP_ENV=production cargo run -- serve --db_embedded.dir=$PWD/var/pg`.

At start the plugin checks the settings, finds the store's bucket and
reads the cluster's identity. A bad setting, a store with no bucket, or a
store in Postgres stops the start with a `help:` line.

A store outage never fails `/readyz` (E18): the WAL waits in the spool,
and the log gets an error each minute past `max_archive_lag`. A higher
timeline in the store means another server took this chain over (a
`db-recover` elsewhere, or a promoted standby): the archiver and the base
backups stop, and `/readyz` fails with `fenced` (E23, E54). The
database keeps running until phase 7 of the design wires its stop.

## Restore

```
./my-app db-backups
./my-app db-recover --to 2026-12-06T10:15:00Z --identity-file /secure/backup.key
./my-app db-recover --latest --identity-file /secure/backup.key   # a new volume
./my-app db-backup-verify --identity-file /secure/backup.key
```

- `db-recover` refuses while the application runs. It restores into
  `data.restore/`, downloads every WAL file it needs first, replays them,
  sets the current superuser password, and swaps the directories. The
  old cluster stays as `data.before-<time>/`: delete it once the
  application serves as expected. A crash during the swap leaves a marker
  the start refuses; `db-recover --resume` finishes it.
- `db-backup-verify` restores the newest base backup to the end of the
  archive in a temporary directory, runs `pg_verifybackup`, starts the
  server and checks each database. Schedule it in CI or on another host.
- The identity comes from `--identity-file`, or else from the `identity`
  secret (`--db_embedded_backup.identity_file=PATH` or `_env=VAR`). A chain
  stored with `encryption = "none"` needs none.

## `check --deploy`

| Rule | Level | When |
|---|---|---|
| `deploy/backup-no-store` | error | `store` names no named store, or one on `storage-db` |
| `deploy/backup-recipients` | error | `encryption = "age"` with no `recipients`: the start refuses it |
| `deploy/backup-unencrypted` | warning | `encryption = "none"` |
| `deploy/backup-store-local` | warning | the store is `storage-fs`: the backups may share the volume they protect |
| `deploy/backup-identity-on-host` | warning | `identity` is set in the deployed configuration |
| `deploy/backup-retention` | warning | `retain_days` is shorter than `base_backup_every` |

## Settings

Section `[db_embedded_backup]`. Environment `$<APP>_DB_EMBEDDED_BACKUP__<KEY>`.

| Key | Kind | File value | Flag | Help |
|---|---|---|---|---|
| `store` | text | `"backups"` | `--db_embedded_backup.store` | The named store the backups go to. Not a store in Postgres. |
| `prefix` | text | `""` | `--db_embedded_backup.prefix` | A folder inside the store. Empty: its root. |
| `archive_timeout` | text | `"60s"` | `--db_embedded_backup.archive_timeout` | The longest a quiet server keeps a WAL file before it archives it: what a lost volume loses. |
| `base_backup_every` | text | `"24h"` | `--db_embedded_backup.base_backup_every` | How often a base backup runs. The first runs at the first start. |
| `retain_days` | integer | `7` | `--db_embedded_backup.retain_days` | Keep every base backup younger than this many days, and its WAL: the recovery window. |
| `retain_min` | integer | `2` | `--db_embedded_backup.retain_min` | Keep at least this many base backups, whatever their age. |
| `encryption` | text | `"age"` | `--db_embedded_backup.encryption` | `age`: encrypt to `recipients`. `none` must be typed. |
| `recipients` | list | `[]` | none: file and environment | The `age1…` public keys the backups are encrypted to. |
| `max_archive_lag` | text | `"15m"` | `--db_embedded_backup.max_archive_lag` | Past this lag, the log gets an error each minute. |
| `spool_warn` | text | `"2GB"` | `--db_embedded_backup.spool_warn` | Past this size of waiting WAL, the log gets an error each minute. |
| `identity` | text, secret | `""` | `--db_embedded_backup.identity_file`, `--db_embedded_backup.identity_env` | The `age` identity the restore commands read. Keep it off the serving host. |

## What it writes

Files:

- `src/plugins/db_embedded_backup/mod.rs`: the settings, the plugin, and
  `for_commands`, which the commands call
- `src/commands/db_backups.rs`, `src/commands/db_recover.rs`,
  `src/commands/db_backup_verify.rs`

Slots: `PluginsMod`, `AppPlugins` (the registration, and the
`archive_wal` line that asks `db_embedded` for WAL archiving before any
plugin configures), `PluginsInstalled`, `ConfigSections` (with `config`),
`CommandsMod`, and `## Backups of the embedded database` in AGENTS.md.

## Read more

- [Embedded Postgres operations](../embedded-postgres-operations.md): the design, §3 and §8
- [`db-embedded-prod`](db-embedded-prod.md): the server it backs up
- [`storage`](storage.md#named-stores): named stores and `NamedStore::bucket`
- Source: [`crates/brocanth-db-backup/src/scaffold.rs`](../../crates/brocanth-db-backup/src/scaffold.rs), [`crates/brocanth-db-backup/src/serving.rs`](../../crates/brocanth-db-backup/src/serving.rs)
