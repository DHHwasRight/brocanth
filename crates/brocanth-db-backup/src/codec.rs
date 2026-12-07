//! zstd, then `age` (E8, E9).
//!
//! A WAL file is at most 16 MiB, so it is encoded in memory: the plaintext,
//! the compressed bytes and the ciphertext of one file at a time. The
//! streamed form for base backups is phase 2.

use std::io::{Read, Write};

use sha2::{Digest, Sha256};

use crate::error::BackupError;

/// The zstd level (E9): fast, and an idle 16 MiB segment shrinks to about
/// 1.2 KB (`docs/embedded-postgres-operations.md` §1.4).
const ZSTD_LEVEL: i32 = 3;

/// How the archiver encodes each file before the put.
#[derive(Clone)]
pub enum Encryption {
    /// zstd, then `age` to every recipient: any one identity decrypts.
    Age(Vec<age::x25519::Recipient>),
    /// zstd alone. Only when `encryption = "none"` is typed.
    None,
}

impl std::fmt::Debug for Encryption {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Age(recipients) => f
                .debug_tuple("Age")
                .field(
                    &recipients
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>(),
                )
                .finish(),
            Self::None => f.write_str("None"),
        }
    }
}

impl Encryption {
    /// `encryption` and `recipients` as the settings hold them.
    ///
    /// # Errors
    ///
    /// [`BackupError::Config`] for `age` with no recipient, a recipient
    /// that is not an `age1…` X25519 key, or a mode other than `age` and
    /// `none`.
    pub fn parse(mode: &str, recipients: &[String]) -> Result<Self, BackupError> {
        match mode.trim() {
            "age" | "" => {}
            "none" => return Ok(Self::None),
            other => {
                return Err(BackupError::config(
                    format!("`encryption` is \"{other}\""),
                    "set `encryption` under [db_embedded_backup] to \"age\" (with `recipients`) \
                     or to \"none\"",
                ))
            }
        }
        if recipients.iter().all(|r| r.trim().is_empty()) {
            return Err(BackupError::config(
                "encryption is `age`, and there is no recipient",
                "set `recipients` under [db_embedded_backup] to one or more `age1…` public keys \
                 (`age-keygen -y key.txt` prints one; keep the key off this host), or type \
                 encryption = \"none\" to store the WAL unencrypted",
            ));
        }
        let mut parsed = Vec::new();
        for (index, text) in recipients.iter().enumerate() {
            let text = text.trim();
            if text.is_empty() {
                continue;
            }
            let recipient = text.parse::<age::x25519::Recipient>().map_err(|_| {
                BackupError::config(
                    format!(
                        "recipient {} is not an `age1…` X25519 public key",
                        index + 1
                    ),
                    "give each entry of `recipients` as the public key `age-keygen` prints \
                     (`age1…`); an SSH key or a passphrase is not one",
                )
            })?;
            parsed.push(recipient);
        }
        Ok(Self::Age(parsed))
    }

    /// The suffix of a stored object's name: `.zst.age` or `.zst`.
    pub fn suffix(&self) -> &'static str {
        match self {
            Self::Age(_) => ".zst.age",
            Self::None => ".zst",
        }
    }

    /// `plain` compressed, then encrypted.
    ///
    /// # Errors
    ///
    /// [`BackupError::Codec`] when zstd or `age` fails.
    pub fn encode(&self, plain: &[u8]) -> Result<Vec<u8>, BackupError> {
        let compressed = zstd::stream::encode_all(plain, ZSTD_LEVEL).map_err(codec("compress"))?;
        let Self::Age(recipients) = self else {
            return Ok(compressed);
        };
        let encryptor =
            age::Encryptor::with_recipients(recipients.iter().map(|r| r as &dyn age::Recipient))
                .map_err(|e| BackupError::Codec {
                    message: format!("age could not encrypt: {e}"),
                    help: "check `recipients` under [db_embedded_backup]".to_string(),
                })?;
        let mut out = Vec::with_capacity(compressed.len() + 256);
        let mut writer = encryptor.wrap_output(&mut out).map_err(codec("encrypt"))?;
        writer.write_all(&compressed).map_err(codec("encrypt"))?;
        writer.finish().map_err(codec("encrypt"))?;
        Ok(out)
    }
}

/// The plaintext of a stored object: decrypted with the first identity
/// that opens it when the name ends `.age`, then decompressed.
///
/// # Errors
///
/// [`BackupError::Codec`] when no identity opens it, the bytes are not an
/// `age` file or a zstd frame, or they were cut short.
pub fn decode(
    stored: &[u8],
    encrypted: bool,
    identities: &[age::x25519::Identity],
) -> Result<Vec<u8>, BackupError> {
    let compressed = if encrypted {
        let decryptor = age::Decryptor::new_buffered(stored).map_err(|e| BackupError::Codec {
            message: format!("not an age file: {e}"),
            help: "the object is damaged, or it is not one the archiver wrote".to_string(),
        })?;
        let mut reader = decryptor
            .decrypt(identities.iter().map(|i| i as &dyn age::Identity))
            .map_err(|e| BackupError::Codec {
                message: format!("age could not decrypt: {e}"),
                help: "give the identity (the private key) of one of the recipients the backup \
                       was made for"
                    .to_string(),
            })?;
        let mut out = Vec::new();
        reader.read_to_end(&mut out).map_err(codec("decrypt"))?;
        out
    } else {
        stored.to_vec()
    };
    zstd::stream::decode_all(compressed.as_slice()).map_err(codec("decompress"))
}

/// The lower-case hex SHA-256 of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn codec(action: &'static str) -> impl Fn(std::io::Error) -> BackupError {
    move |e| BackupError::Codec {
        message: format!("could not {action}: {e}"),
        help: "the object is damaged or cut short; another copy or an older target restores"
            .to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn segment() -> Vec<u8> {
        // A switched segment: a little WAL, then zeros to 16 MiB.
        let mut bytes = vec![0u8; 16 << 20];
        for (i, b) in bytes.iter_mut().take(8192).enumerate() {
            *b = (i * 31 % 251) as u8;
        }
        bytes
    }

    #[test]
    fn age_round_trips_with_any_recipient_and_refuses_another_identity() {
        let (one, two) = (
            age::x25519::Identity::generate(),
            age::x25519::Identity::generate(),
        );
        let encryption = Encryption::Age(vec![one.to_public(), two.to_public()]);
        let plain = segment();
        let stored = encryption.encode(&plain).expect("encode");
        assert!(stored.len() < 64 * 1024, "{} bytes", stored.len());
        assert!(stored.starts_with(b"age-encryption.org/v1"));
        assert_eq!(encryption.suffix(), ".zst.age");
        for identity in [&one, &two] {
            let back = decode(&stored, true, std::slice::from_ref(identity)).expect("decode");
            assert_eq!(back, plain);
        }
        let stranger = age::x25519::Identity::generate();
        let error = decode(&stored, true, &[stranger]).expect_err("a stranger");
        assert!(error.to_string().contains("help: "), "{error}");
        // Not deterministic: a retry compares the plaintext's hash.
        assert_ne!(stored, encryption.encode(&plain).expect("again"));
    }

    #[test]
    fn none_is_zstd_alone() {
        let plain = segment();
        let stored = Encryption::None.encode(&plain).expect("encode");
        assert_eq!(Encryption::None.suffix(), ".zst");
        assert_eq!(decode(&stored, false, &[]).expect("decode"), plain);
        assert_eq!(stored, Encryption::None.encode(&plain).expect("again"));
    }

    #[test]
    fn a_cut_object_fails_to_decode() {
        let identity = age::x25519::Identity::generate();
        let encryption = Encryption::Age(vec![identity.to_public()]);
        let stored = encryption.encode(b"a WAL file").expect("encode");
        let cut = &stored[..stored.len() - 5];
        assert!(decode(cut, true, &[identity]).is_err());
    }
}
