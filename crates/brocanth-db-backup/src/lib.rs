//! Backups of the embedded Postgres to an object store
//! (`docs/embedded-postgres-operations.md`).
//!
//! Phase 1, WAL archiving:
//!
//! 1. Postgres copies each finished WAL file into `<dir>/wal-spool/` with
//!    `basic_archive` ([`brocanth_db::embedded::WalArchiving`]). It runs no
//!    shell and holds no store credential (E2, E3).
//! 2. The [`Archiver`], a task of the application, sends each file to the
//!    store, oldest first: zstd, then `age` to the recipients
//!    ([`Encryption`]), then a create-only put under
//!    `<prefix>/pg<major>-<system identifier>/wal/` ([`Chain`]). It deletes
//!    the spool file only after the put returns.
//! 3. A put that finds the name taken compares the SHA-256 of the
//!    plaintext: the same is success (a retry after a crash), another stops
//!    the uploader (two servers write one chain, E11).
//! 4. Its [`ArchiverStatus`] carries the lag, the spool size, the failures
//!    and the fence, for logs, metrics and the backoffice. It never fails
//!    `/readyz` (E18).
//!
//! Phase 2, base backups:
//!
//! 5. [`BaseBackups`], a second task, takes a base backup when the chain
//!    has none on the server's timeline, then each `base_backup_every`
//!    (E13): `pg_basebackup` streamed through zstd and `age` into one put,
//!    with no local copy (E5). It waits until the store holds the WAL of
//!    the backup's range, then writes `backup.json` last (E6).
//! 6. [`Retention`] then drops the base backups past `retain_days` beyond
//!    the `retain_min` newest, the WAL before the oldest one kept, and each
//!    directory a failure left without `backup.json` (E12).
//! 7. [`db_backups`] lists every chain under a prefix with its window, with
//!    no identity: the `db-backups` command prints it.
//!
//! Phase 3, restore:
//!
//! 8. [`recover`] restores the cluster to a time, an LSN or the end of the
//!    archive with the application stopped: the base backup unpacked into
//!    `data.restore/`, every WAL file it needs downloaded first (E15), a
//!    replay by Postgres, the current superuser password set in
//!    single-user mode (E16), and a swap for `data/` that a crash cannot
//!    leave half done (E14).
//! 9. [`verify_backup`] proves a chain by a restore into a temporary
//!    directory, `pg_verifybackup`, and checks on the started server (E17).
//!
//! Phase 7, an archive-fed standby:
//!
//! 10. [`clone_standby`] makes a standby on an empty `dir` from the newest
//!     base backup, with `standby.signal`; [`Standby`] downloads each new
//!     WAL file into `restore-wal/`, where the server replays it from.
//! 11. [`promote`] (`db-promote`) watches the store for the old primary,
//!     catches up, and promotes; the old primary's fence then stops its
//!     database too (E23).
//!
//! Map:
//!
//! - [`BackupSettings`]: the `[db_embedded_backup]` values, parsed and
//!   checked, each refusal with a `help:` line.
//! - [`Encryption`]: zstd and `age`, or zstd alone when typed.
//! - [`Chain`], [`WalName`], [`Lsn`]: the store layout, the WAL file names
//!   and positions.
//! - [`Uploader`]: one pass over the spool, and the fence check.
//! - [`Archiver`]: an [`Uploader`] on a thread of its own, every second.
//! - [`BaseBackup`]: one base backup; [`BackupJson`], its commit marker.
//! - [`BaseBackups`]: the scheduler, on a thread of its own; [`due`], its
//!   rule.
//! - [`ChainListing`], [`Retention`]: what a chain holds, and what it
//!   drops.
//! - [`RecoveryTarget`], [`plan_restore`]: where a recovery stops, and the
//!   base backup and WAL it needs.
//! - [`recover`], [`recover_resume`]: `db-recover`; [`swap_in`] and
//!   [`resume_swap`], its swap and the swap's recovery after a crash.
//! - [`verify_backup`]: `db-backup-verify`, a restore that proves a chain.
//! - [`Backups`]: the archiver and the scheduler of a serving process, as
//!   the generated plugin starts them, with the fence wired; on a standby
//!   they wait for the promotion.
//! - [`clone_standby`], [`Standby`], [`prefetch_plan`]: a standby's first
//!   start, its prefetch task, and what one pass downloads.
//! - [`promote`], [`promote_step`]: `db-promote`, and its steps.
//!
//! Unix only (E32): the spool needs `basic_archive`, and the start refuses
//! WAL archiving elsewhere.

/// The `backups` tab of the backoffice (§8.4). Under the `admin` feature.
#[cfg(feature = "admin")]
pub mod admin;
#[cfg(feature = "runtime")]
mod archiver;
#[cfg(feature = "runtime")]
mod base;
#[cfg(feature = "runtime")]
mod chain;
#[cfg(feature = "runtime")]
mod codec;
#[cfg(feature = "runtime")]
mod error;
#[cfg(feature = "runtime")]
mod listing;
/// The backup series on `/metrics` (§8.5). Under the `metrics` feature.
#[cfg(feature = "metrics")]
pub mod metrics;
#[cfg(feature = "runtime")]
mod monitor;
#[cfg(feature = "runtime")]
mod promote;
#[cfg(feature = "runtime")]
mod recover;
#[cfg(feature = "runtime")]
mod retention;
#[cfg(feature = "runtime")]
mod scheduler;
#[cfg(feature = "runtime")]
mod server;
#[cfg(feature = "runtime")]
mod serving;
#[cfg(feature = "runtime")]
mod settings;
#[cfg(feature = "runtime")]
mod standby;
#[cfg(feature = "runtime")]
mod swap;
#[cfg(feature = "runtime")]
mod target;

/// `db-embedded-backup`: the module `brocanth create` and `brocanth add`
/// write into a project. Compiled only under the `scaffold` feature.
#[cfg(feature = "scaffold")]
pub mod scaffold;

#[cfg(feature = "runtime")]
pub use archiver::{
    Archiver, ArchiverConfig, ArchiverState, ArchiverStatus, Log, OnFence, Pass, Uploader,
};
#[cfg(feature = "runtime")]
pub use base::{
    backup_id, format_time, parse_time, pg_basebackup_args, BackupJson, BaseBackup,
    BaseBackupConfig, BaseSource, Manifest, BACKUP_JSON_FORMAT,
};
#[cfg(feature = "runtime")]
pub use chain::{
    segment_name, Chain, Lsn, WalKind, WalName, BACKUP_JSON, BASE_TAR, WAL_SEGMENT_SIZE,
};
#[cfg(feature = "runtime")]
pub use codec::{decode, sha256_hex, Encryption};
#[cfg(feature = "runtime")]
pub use error::BackupError;
#[cfg(feature = "runtime")]
pub use listing::{
    db_backups, list_wal, read_chains, render, ChainListing, RecoveryWindow, StoredWal,
};
#[cfg(feature = "runtime")]
pub use monitor::{BackupFacts, BackupsHandle, BackupsMonitor, BackupsState, ReplicaSource};
#[cfg(feature = "runtime")]
pub use promote::{
    promote, promote_step, Archiving, PromoteConfig, PromoteStep, PromoteView, Promoted, Refusal,
};
#[cfg(feature = "runtime")]
pub use recover::{
    parse_identities, recover, recover_resume, verify_backup, DatabaseCheck, RecoverConfig,
    Recovered, Verified, VerifyConfig, RECOVER_LOG, RESTORE_WAL,
};
#[cfg(feature = "runtime")]
pub use retention::{Retention, RetentionPlan};
#[cfg(feature = "runtime")]
pub use scheduler::{due, BaseBackupStatus, BaseBackups};
#[cfg(feature = "runtime")]
pub use serving::Backups;
#[cfg(feature = "runtime")]
pub use settings::{parse_count, parse_duration, parse_size, BackupSettings, SettingsText};
#[cfg(feature = "runtime")]
pub use standby::{
    below_floor, clone_from_primary_standby, clone_standby, prefetch_plan, CloneConfig, Cloned,
    OnPromote, Standby, StandbyConfig, StandbyState, StandbyStatus, StreamCloned, PREFETCH_AHEAD,
};
#[cfg(feature = "runtime")]
pub use swap::{next_step, resume_swap, swap_in, SwapMarker, SwapState, SwapStep};
#[cfg(feature = "runtime")]
pub use target::{choose_chain, plan_restore, RecoveryTarget, RestorePlan};

/// The object metadata key that holds the SHA-256 of the WAL file before
/// compression and encryption. A retry compares it: encryption is not
/// deterministic, so two puts of one file differ in their ciphertext.
///
/// No `-`: Azure takes a metadata name only as a C# identifier, and
/// refuses `plain-sha256` with `InvalidMetadata`.
#[cfg(feature = "runtime")]
pub const PLAIN_SHA256: &str = "plainsha256";

/// The object metadata key that holds the SHA-256 of the stored bytes: a
/// restore checks it before it decrypts (E10).
#[cfg(feature = "runtime")]
pub const SHA256: &str = "sha256";
