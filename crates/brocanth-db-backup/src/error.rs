//! What went wrong, with a `help:` line.

use thiserror::Error;

/// A backup setting that cannot work, or an archiver that cannot start.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum BackupError {
    /// A setting cannot work. Nothing started.
    #[error("db_embedded_backup: {message}\nhelp: {help}")]
    Config {
        /// What is wrong.
        message: String,
        /// What to change.
        help: String,
    },
    /// Compression, encryption or decryption failed.
    #[error("db_embedded_backup: {message}\nhelp: {help}")]
    Codec {
        /// What failed.
        message: String,
        /// What to check.
        help: String,
    },
    /// A file or the store could not be read or written.
    #[error("db_embedded_backup: {message}\nhelp: {help}")]
    Io {
        /// What failed, and the path.
        message: String,
        /// What to check.
        help: String,
    },
    /// A stop ended a base backup: the child is killed, the put dropped, and
    /// no `backup.json` is written.
    #[error(
        "db_embedded_backup: a stop ended the base backup\nhelp: the next start takes one when \
         it is due; retention deletes the directory without backup.json"
    )]
    Stopped,
    /// A server on a restored directory failed, or a check on it did: the
    /// recovery or the verification stops, and `data/` is as it was.
    #[error("db_embedded_backup: {message}{}\nhelp: {help}", indented(.log))]
    Recovery {
        /// What failed.
        message: String,
        /// The last lines the server or the client wrote.
        log: String,
        /// What to do next.
        help: String,
    },
    /// The embedded server refused: its binaries, its locks, its password.
    #[error(transparent)]
    Embedded(#[from] brocanth_db::embedded::EmbeddedError),
}

/// `log` under the message, each line indented; nothing when it is empty.
fn indented(log: &str) -> String {
    log.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| format!("\n  {line}"))
        .collect()
}

impl BackupError {
    pub(crate) fn config(message: impl Into<String>, help: impl Into<String>) -> Self {
        Self::Config {
            message: message.into(),
            help: help.into(),
        }
    }
}
