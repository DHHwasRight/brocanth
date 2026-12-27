# `db-embedded-replica`

a standby of the embedded Postgres on a second instance, fed from the backup store and promoted by hand with db-promote

The wizard shows it under the database, in the Data question:
*A standby of the embedded Postgres, promoted by hand*.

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
| Crates | `brocanth-db-backup`, through [`db-embedded-backup`](db-embedded-backup.md) |
| Without it | no standby: a lost primary is restored with `db-recover --latest` |

<!-- generated: capabilities -->
## Capabilities

Generated from the manifest; do not edit. `docs_check` compares it. After a manifest change, run `BROCANTH_BLESS=1 cargo test -p brocanth-cli --bin brocanth -- docs_check`.
An option is set at build time in `src/modules/db_embedded_replica.rs`. A setting is read at run time from these layers, lowest first: the default, the module file, the config file (with a `ConfigSource`), the environment, the flags.

| | |
|---|---|
| Needs | [`db-embedded-backup`](db-embedded-backup.md): the standby replays the WAL that module archives to the store, and clones from its base backups |
| After | [`db-embedded-backup`](db-embedded-backup.md) |
| Provides | none |
| Requires | none |
| Uses | none |
| Adapts to | none |
| Contributes | `AgentsSection` `db-embedded-replica`: how a standby follows the store, and how a failover runs |
| Collects | none |
| Exports | none |
| Hooks | none |
| Options (build time) | none |
| Settings (run time) | `[db_embedded_replica]`: `role`, `source` |
<!-- end generated: capabilities -->

It is the archive-fed standby of
[`db-embedded-prod`](db-embedded-prod.md): a second instance clones the
cluster from the store that [`db-embedded-backup`](db-embedded-backup.md)
fills, replays each WAL file the primary archives, and serves nothing
until `db-promote` makes it the primary. No port opens on the primary.
The decisions and their reasons are in
[Embedded Postgres operations](../embedded-postgres-operations.md) §4 (E19
to E24, E78 to E86).

## Opt in

```
brocanth add db-embedded-replica       # needs db-embedded-backup
```

Deploy the same binary twice. The primary runs as before. The standby
starts on an empty volume with `role = "standby"`, the backup identity,
and the primary's passwords:

```
MY_APP_ENV=production ./my-app serve \
    --db_embedded.dir=/var/lib/my-app \
    --db_embedded_replica.role=standby \
    --db_embedded_backup.identity_file=/secure/backup.key \
    --db_embedded.superuser_password_file=/secure/su-password \
    --db_embedded.app_password_file=/secure/app-password
```

A standby holds a copy of the primary's cluster, so its roles have the
primary's passwords, and it cannot change them: it writes nothing (E79).
Give each as a secret, or copy the primary's generated `<dir>/password`
and `<dir>/app_password` into the standby's `dir` before its first start.
The start refuses a standby without them, with a `help:` line.

## What runs, and where

| | When | What |
|---|---|---|
| Clone | the first start on an empty `dir`, in `register!`, before `db_embedded` starts the server | the newest base backup into `data/`, every WAL file to the end of the stored run into `<dir>/restore-wal/`, and `data/standby.signal` (E80) |
| Server | each start of a standby | Postgres with `standby.signal` and `restore_command = cp "../restore-wal/%f" "%p"`: it replays each file, and serves read-only connections (E78) |
| Prefetch | from the plugin's `start`, every 5 s | lists the chain's `wal/`, downloads each new file into `restore-wal/` (from the oldest file the server still needs, at most 4 GiB ahead), and deletes the files before it (E81) |
| `/readyz` | from the plugin's `start` | 503 with `standby`: a load balancer sends no traffic (E24, E83) |
| Backups | while it is a standby | nothing: the backup plugin waits for the promotion, then archives and takes a base backup of the new timeline (E82) |

The lag is the primary's archive lag and the 5 s of the prefetch: about a
minute with `archive_timeout = "60s"`.

The disk decides what the cluster is: `standby.signal` in its data
directory. `role` decides only what an empty `dir` becomes. A promoted
standby takes writes whatever `role` says; set it back to `primary`.

A standby serves nothing. A plugin that writes at start or in the
background (a job worker) fails on its read-only database: keep a
standby's configuration to what `serve` needs. `dbshell` works for
read-only reports.

## Failover

```
# 1. Stop the old primary, or make sure it is gone.
# 2. On the standby, while it runs:
./my-app db-promote --db_embedded.dir=/var/lib/my-app
# 3. Point DNS or the load balancer at the standby.
# 4. Rebuild a standby on an empty dir (the old host or another).
```

`db-promote` (E84):

1. refuses what is no standby, and a standby whose server does not run;
2. watches the store for `archive_timeout` and 10 s more (70 s with the
   defaults): a new WAL file means the old primary still archives, and it
   refuses. `--force` skips the watch;
3. downloads what the store holds past the standby, and waits until the
   server replayed the newest file: the promotion loses no write the store
   holds;
4. calls `pg_promote()`. The server takes a new timeline and archives its
   history file.

The old primary's archiver reads the new timeline within 30 s: the fence
stops its archiver and base backups, stops its database (`pg_ctl stop -m
fast`, E85), and its `/readyz` fails with `fenced`. Writes it took after
the promotion and before the fence are lost. A primary cut from the store
is not fenced: that is why the failover is by hand (§4.4).

A major upgrade (`db-upgrade`) on the primary starts a new chain: rebuild
each standby after it (§5.6).

## `check --deploy`

| Rule | Level | When |
|---|---|---|
| `deploy/replica-settings` | error | `role` is not `primary` or `standby`, or `source` is not `store`: the start refuses it |
| `deploy/backup-identity-on-host` | warning | not on a standby: `role = "standby"` holds the identity by design |

## Settings

Section `[db_embedded_replica]`. Environment `$<APP>_DB_EMBEDDED_REPLICA__<KEY>`.

| Key | Kind | File value | Flag | Help |
|---|---|---|---|---|
| `role` | text | `"primary"` | `--db_embedded_replica.role` | `primary`, or `standby`: an empty `dir` is cloned from the store, and follows it. |
| `source` | text | `"store"` | `--db_embedded_replica.source` | Where a standby reads the WAL: `store`. Streaming (§4.2) is not built yet. |

## What it writes

Files:

- `src/plugins/db_embedded_replica/mod.rs`: the settings, the clone of a
  standby's first start, and the plugin
- `src/commands/db_promote.rs`

Slots: `PluginsMod`, `AppPlugins` (the registration, and the
`clone_on_first_start` line), `PluginsInstalled`, `ConfigSections` (with
`config`), `CommandsMod`, and `## A standby of the embedded database` in
AGENTS.md.

## Read more

- [Embedded Postgres operations](../embedded-postgres-operations.md): the design, §4 and §4.5
- [`db-embedded-backup`](db-embedded-backup.md): the store it follows
- Source: [`crates/brocanth-db-backup/src/scaffold/replica.rs`](../../crates/brocanth-db-backup/src/scaffold/replica.rs), [`crates/brocanth-db-backup/src/standby.rs`](../../crates/brocanth-db-backup/src/standby.rs), [`crates/brocanth-db-backup/src/promote.rs`](../../crates/brocanth-db-backup/src/promote.rs)
