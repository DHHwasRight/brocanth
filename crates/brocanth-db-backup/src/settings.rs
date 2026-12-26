//! The `[db_embedded_backup]` values, parsed and checked.
//!
//! The generated plugin reads the section through the layered config (the
//! file, then `$<APP>_DB_EMBEDDED_BACKUP__<KEY>`, then
//! `--db_embedded_backup.<key>=…`) and hands the values here as text. Each
//! refusal names the key and says what to type.

use std::time::Duration;

use brocanth_db::embedded::WalArchiving;

use crate::codec::Encryption;
use crate::error::BackupError;

/// The settings of `[db_embedded_backup]` phases 1 and 2 read, checked.
#[derive(Debug, Clone)]
pub struct BackupSettings {
    /// The named `ObjectStore` binding: `backups` by default (E7).
    pub store: String,
    /// A folder inside the store: empty, or a path of `A-Z a-z 0-9 . _ -`
    /// segments.
    pub prefix: String,
    /// `archive_timeout` (E4): 60 s by default.
    pub archive_timeout: Duration,
    /// zstd and `age` to [`Self::encryption`]'s recipients, or zstd alone.
    pub encryption: Encryption,
    /// The lag past which the archiver logs an error each minute: 15
    /// minutes by default (E18).
    pub max_archive_lag: Duration,
    /// The spool size past which the archiver logs an error each minute:
    /// 2 GB by default.
    pub spool_warn: u64,
    /// How often a base backup runs (E13): 24 hours by default.
    pub base_backup_every: Duration,
    /// Keep every base backup younger than this many days (E12): 7.
    pub retain_days: u32,
    /// Keep at least this many base backups (E12): 2.
    pub retain_min: usize,
}

impl BackupSettings {
    /// The settings from the section's text values.
    ///
    /// `encryption` is `age` (the default) or `none`, which must be typed.
    /// `recipients` are `age1…` public keys.
    ///
    /// # Errors
    ///
    /// [`BackupError::Config`], with a `help:` line, for an empty store, a
    /// prefix that is not a path, a duration or size that does not parse,
    /// an `archive_timeout` under one second, `age` with no recipient or a
    /// recipient that is not an `age1…` key, or another `encryption`.
    pub fn parse(values: &SettingsText<'_>) -> Result<Self, BackupError> {
        if values.store.trim().is_empty() {
            return Err(BackupError::config(
                "`store` is empty",
                "set `store` under [db_embedded_backup] to the name of an ObjectStore binding, \
                 such as \"backups\" (`brocanth add storage-s3@backups`)",
            ));
        }
        let prefix = values.prefix.trim_matches('/').to_string();
        if !prefix.is_empty() && brocanth_storage::bucket::check_prefix(&prefix).is_err() {
            return Err(BackupError::config(
                format!("`prefix` is \"{}\", not a store path", values.prefix),
                "set `prefix` under [db_embedded_backup] to segments of `A-Z a-z 0-9 . _ -` \
                 joined by `/`, or leave it empty",
            ));
        }
        let archive_timeout = parse_duration("archive_timeout", values.archive_timeout)?;
        if archive_timeout < Duration::from_secs(1) {
            return Err(BackupError::config(
                "`archive_timeout` is under one second",
                "set `archive_timeout` under [db_embedded_backup] to at least \"1s\"; \"60s\" \
                 bounds what a lost volume loses to one minute",
            ));
        }
        let base_backup_every = parse_duration("base_backup_every", values.base_backup_every)?;
        if base_backup_every < Duration::from_secs(60) {
            return Err(BackupError::config(
                "`base_backup_every` is under one minute",
                "set `base_backup_every` under [db_embedded_backup] to at least \"1m\"; a base \
                 backup reads the whole cluster, and \"24h\" is the default",
            ));
        }
        let retain_min = parse_count("retain_min", values.retain_min)?;
        if retain_min == 0 {
            return Err(BackupError::config(
                "`retain_min` is 0: retention could delete every base backup",
                "set `retain_min` under [db_embedded_backup] to 1 or more; 2 keeps a usable chain \
                 when the newest base backup is damaged",
            ));
        }
        Ok(Self {
            store: values.store.trim().to_string(),
            prefix,
            archive_timeout,
            encryption: Encryption::parse(values.encryption, values.recipients)?,
            max_archive_lag: parse_duration("max_archive_lag", values.max_archive_lag)?,
            spool_warn: parse_size("spool_warn", values.spool_warn)?,
            base_backup_every,
            retain_days: parse_count("retain_days", values.retain_days)?,
            retain_min,
        })
    }

    /// What the embedded server needs: `archive_timeout`, for
    /// [`brocanth_db::embedded::EmbeddedConfig::wal_archiving`].
    pub fn wal_archiving(&self) -> WalArchiving {
        WalArchiving {
            timeout: self.archive_timeout,
        }
    }
}

/// The text values of `[db_embedded_backup]`, as the config holds them.
/// [`SettingsText::default`] is the documented default of each key, with no
/// recipient.
#[derive(Debug, Clone, Copy)]
pub struct SettingsText<'a> {
    /// `store`.
    pub store: &'a str,
    /// `prefix`.
    pub prefix: &'a str,
    /// `archive_timeout`, such as `60s`.
    pub archive_timeout: &'a str,
    /// `encryption`: `age` or `none`.
    pub encryption: &'a str,
    /// `recipients`: `age1…` public keys.
    pub recipients: &'a [String],
    /// `max_archive_lag`, such as `15m`.
    pub max_archive_lag: &'a str,
    /// `spool_warn`, such as `2GB`.
    pub spool_warn: &'a str,
    /// `base_backup_every`, such as `24h`.
    pub base_backup_every: &'a str,
    /// `retain_days`, such as `7`.
    pub retain_days: &'a str,
    /// `retain_min`, such as `2`.
    pub retain_min: &'a str,
}

impl Default for SettingsText<'_> {
    fn default() -> Self {
        Self {
            store: "backups",
            prefix: "",
            archive_timeout: "60s",
            encryption: "age",
            recipients: &[],
            max_archive_lag: "15m",
            spool_warn: "2GB",
            base_backup_every: "24h",
            retain_days: "7",
            retain_min: "2",
        }
    }
}

/// A duration such as `60s`, `15m`, `24h`, `7d` or `500ms`: one number and
/// one unit.
///
/// # Errors
///
/// [`BackupError::Config`] naming `key`, for anything else.
pub fn parse_duration(key: &str, text: &str) -> Result<Duration, BackupError> {
    let refused = || {
        BackupError::config(
            format!("`{key}` is \"{text}\", not a duration"),
            format!(
                "set `{key}` under [db_embedded_backup] to a number and a unit: ms, s, m, h or \
                 d, such as \"60s\" or \"15m\""
            ),
        )
    };
    let text = text.trim();
    let split = text
        .find(|c: char| !c.is_ascii_digit())
        .ok_or_else(refused)?;
    let (number, unit) = text.split_at(split);
    let number: u64 = number.parse().map_err(|_| refused())?;
    let seconds = |factor: u64| number.checked_mul(factor).map(Duration::from_secs);
    match unit {
        "ms" => Some(Duration::from_millis(number)),
        "s" => seconds(1),
        "m" => seconds(60),
        "h" => seconds(3600),
        "d" => seconds(86_400),
        _ => None,
    }
    .ok_or_else(refused)
}

/// A whole number such as `7`.
///
/// # Errors
///
/// [`BackupError::Config`] naming `key`, for anything else.
pub fn parse_count<T: std::str::FromStr>(key: &str, text: &str) -> Result<T, BackupError> {
    text.trim().parse().map_err(|_| {
        BackupError::config(
            format!("`{key}` is \"{text}\", not a whole number"),
            format!("set `{key}` under [db_embedded_backup] to a whole number, such as \"7\""),
        )
    })
}

/// A size in bytes such as `2GB`, `512MB`, `64kB` or `1000`: decimal units,
/// as Postgres writes them, with `GiB`, `MiB` and `KiB` for powers of two.
///
/// # Errors
///
/// [`BackupError::Config`] naming `key`, for anything else.
pub fn parse_size(key: &str, text: &str) -> Result<u64, BackupError> {
    let refused = || {
        BackupError::config(
            format!("`{key}` is \"{text}\", not a size"),
            format!(
                "set `{key}` under [db_embedded_backup] to a number and a unit: B, kB, MB, GB, \
                 TB, KiB, MiB or GiB, such as \"2GB\""
            ),
        )
    };
    let text = text.trim();
    let split = text
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(text.len());
    let (number, unit) = text.split_at(split);
    let number: u64 = number.parse().map_err(|_| refused())?;
    let factor: u64 = match unit.trim() {
        "" | "B" => 1,
        "kB" | "KB" => 1_000,
        "MB" => 1_000_000,
        "GB" => 1_000_000_000,
        "TB" => 1_000_000_000_000,
        "KiB" => 1 << 10,
        "MiB" => 1 << 20,
        "GiB" => 1 << 30,
        _ => return Err(refused()),
    };
    number.checked_mul(factor).ok_or_else(refused)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recipient() -> String {
        age::x25519::Identity::generate().to_public().to_string()
    }

    #[test]
    fn the_defaults_with_one_recipient_parse() {
        let recipients = vec![recipient()];
        let settings = BackupSettings::parse(&SettingsText {
            recipients: &recipients,
            ..SettingsText::default()
        })
        .expect("the defaults");
        assert_eq!(settings.store, "backups");
        assert_eq!(settings.prefix, "");
        assert_eq!(settings.archive_timeout, Duration::from_secs(60));
        assert_eq!(settings.max_archive_lag, Duration::from_secs(900));
        assert_eq!(settings.spool_warn, 2_000_000_000);
        assert!(matches!(settings.encryption, Encryption::Age(ref r) if r.len() == 1));
        assert_eq!(settings.wal_archiving().timeout, Duration::from_secs(60));
        assert_eq!(settings.base_backup_every, Duration::from_secs(86_400));
        assert_eq!(settings.retain_days, 7);
        assert_eq!(settings.retain_min, 2);
    }

    #[test]
    fn age_without_a_recipient_is_refused_and_none_must_be_typed() {
        let error = BackupSettings::parse(&SettingsText::default())
            .expect_err("no recipient")
            .to_string();
        assert!(error.contains("no recipient"), "{error}");
        assert!(error.contains("help: "), "{error}");
        assert!(error.contains("encryption = \"none\""), "{error}");
        let none = BackupSettings::parse(&SettingsText {
            encryption: "none",
            ..SettingsText::default()
        })
        .expect("typed none");
        assert!(matches!(none.encryption, Encryption::None));
    }

    #[test]
    fn each_bad_value_is_refused_with_its_key_and_a_help_line() {
        let recipients = vec![recipient()];
        let base = SettingsText {
            recipients: &recipients,
            ..SettingsText::default()
        };
        let bad_key = vec!["age1notakey".to_string()];
        let cases: Vec<(SettingsText<'_>, &str)> = vec![
            (SettingsText { store: " ", ..base }, "`store`"),
            (
                SettingsText {
                    prefix: "a b",
                    ..base
                },
                "`prefix`",
            ),
            (
                SettingsText {
                    prefix: "a/../b",
                    ..base
                },
                "`prefix`",
            ),
            (
                SettingsText {
                    archive_timeout: "soon",
                    ..base
                },
                "`archive_timeout`",
            ),
            (
                SettingsText {
                    archive_timeout: "500ms",
                    ..base
                },
                "under one second",
            ),
            (
                SettingsText {
                    max_archive_lag: "15",
                    ..base
                },
                "`max_archive_lag`",
            ),
            (
                SettingsText {
                    spool_warn: "2 gigs",
                    ..base
                },
                "`spool_warn`",
            ),
            (
                SettingsText {
                    base_backup_every: "daily",
                    ..base
                },
                "`base_backup_every`",
            ),
            (
                SettingsText {
                    base_backup_every: "30s",
                    ..base
                },
                "under one minute",
            ),
            (
                SettingsText {
                    retain_days: "-1",
                    ..base
                },
                "`retain_days`",
            ),
            (
                SettingsText {
                    retain_min: "two",
                    ..base
                },
                "`retain_min`",
            ),
            (
                SettingsText {
                    retain_min: "0",
                    ..base
                },
                "`retain_min` is 0",
            ),
            (
                SettingsText {
                    encryption: "aes",
                    ..base
                },
                "`encryption`",
            ),
            (
                SettingsText {
                    recipients: &bad_key,
                    ..base
                },
                "recipient",
            ),
        ];
        for (values, expected) in cases {
            let error = BackupSettings::parse(&values)
                .expect_err(expected)
                .to_string();
            assert!(error.contains(expected), "{expected}: {error}");
            assert!(error.contains("\nhelp: "), "{expected}: {error}");
        }
    }

    #[test]
    fn a_prefix_loses_its_outer_slashes() {
        let settings = BackupSettings::parse(&SettingsText {
            prefix: "/prod/app/",
            encryption: "none",
            ..SettingsText::default()
        })
        .expect("a prefix");
        assert_eq!(settings.prefix, "prod/app");
    }

    #[test]
    fn durations_and_sizes_parse_in_their_units() {
        assert_eq!(
            parse_duration("k", "500ms").unwrap(),
            Duration::from_millis(500)
        );
        assert_eq!(parse_duration("k", "60s").unwrap(), Duration::from_secs(60));
        assert_eq!(
            parse_duration("k", "15m").unwrap(),
            Duration::from_secs(900)
        );
        assert_eq!(
            parse_duration("k", "24h").unwrap(),
            Duration::from_secs(86_400)
        );
        assert_eq!(
            parse_duration("k", "7d").unwrap(),
            Duration::from_secs(604_800)
        );
        for bad in ["", "s", "60", "1.5h", "-1s", "60 sec"] {
            assert!(parse_duration("k", bad).is_err(), "{bad}");
        }
        assert_eq!(parse_size("k", "2GB").unwrap(), 2_000_000_000);
        assert_eq!(parse_size("k", "512MB").unwrap(), 512_000_000);
        assert_eq!(parse_size("k", "64kB").unwrap(), 64_000);
        assert_eq!(parse_size("k", "1GiB").unwrap(), 1 << 30);
        assert_eq!(parse_size("k", "1000").unwrap(), 1000);
        for bad in ["", "GB", "2 gigs", "1.5GB", "99999999999999999999TB"] {
            assert!(parse_size("k", bad).is_err(), "{bad}");
        }
    }
}
