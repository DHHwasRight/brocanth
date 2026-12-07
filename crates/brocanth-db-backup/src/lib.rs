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
//! Map:
//!
//! - [`BackupSettings`]: the `[db_embedded_backup]` values, parsed and
//!   checked, each refusal with a `help:` line.
//! - [`Encryption`]: zstd and `age`, or zstd alone when typed.
//! - [`Chain`], [`WalName`]: the store layout and the WAL file names.
//! - [`Uploader`]: one pass over the spool, and the fence check.
//! - [`Archiver`]: an [`Uploader`] on a thread of its own, every second.
//!
//! Unix only (E32): the spool needs `basic_archive`, and the start refuses
//! WAL archiving elsewhere.

mod archiver;
mod chain;
mod codec;
mod error;
mod settings;

pub use archiver::{
    Archiver, ArchiverConfig, ArchiverState, ArchiverStatus, Log, OnFence, Pass, Uploader,
};
pub use chain::{Chain, WalKind, WalName};
pub use codec::{decode, sha256_hex, Encryption};
pub use error::BackupError;
pub use settings::{parse_duration, parse_size, BackupSettings, SettingsText};

/// The object metadata key that holds the SHA-256 of the WAL file before
/// compression and encryption. A retry compares it: encryption is not
/// deterministic, so two puts of one file differ in their ciphertext.
///
/// No `-`: Azure takes a metadata name only as a C# identifier, and
/// refuses `plain-sha256` with `InvalidMetadata`.
pub const PLAIN_SHA256: &str = "plainsha256";

/// The object metadata key that holds the SHA-256 of the stored bytes: a
/// restore checks it before it decrypts (E10).
pub const SHA256: &str = "sha256";
