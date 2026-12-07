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
}

impl BackupError {
    pub(crate) fn config(message: impl Into<String>, help: impl Into<String>) -> Self {
        Self::Config {
            message: message.into(),
            help: help.into(),
        }
    }
}
