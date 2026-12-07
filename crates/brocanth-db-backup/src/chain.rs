//! The store layout and the WAL file names (E10).
//!
//! ```text
//! <prefix>/pg18-7441892203011542817/
//!   wal/000000010000000000000041.zst.age
//!   wal/00000002.history.zst.age
//! ```

use brocanth_db::embedded::ClusterIdentity;
use brocanth_storage::ObjectPath;

use crate::codec::Encryption;
use crate::error::BackupError;

/// One cluster's place in the store: `<prefix>/pg<major>-<system
/// identifier>`. A restore or `pg_upgrade` makes a new cluster with a new
/// identifier, so two clusters never mix, even on one prefix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chain {
    root: String,
}

impl Chain {
    /// The chain of `identity` under `prefix` (empty, or a store path).
    ///
    /// # Errors
    ///
    /// [`BackupError::Config`] when `prefix` is not a store path.
    pub fn new(prefix: &str, identity: &ClusterIdentity) -> Result<Self, BackupError> {
        let name = format!("pg{}-{}", identity.major, identity.system_identifier);
        let prefix = prefix.trim_matches('/');
        let root = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        ObjectPath::parse(&root).map_err(|e| {
            BackupError::config(
                format!("`prefix` makes the store path {root}: {e}"),
                "set `prefix` under [db_embedded_backup] to segments of `A-Z a-z 0-9 . _ -` \
                 joined by `/`, or leave it empty",
            )
        })?;
        Ok(Self { root })
    }

    /// `<prefix>/pg<major>-<system identifier>`.
    pub fn root(&self) -> &str {
        &self.root
    }

    /// `<root>/wal/`, for a listing.
    pub fn wal_prefix(&self) -> String {
        format!("{}/wal/", self.root)
    }

    /// Where `name` is stored: `<root>/wal/<name><suffix>`.
    pub fn wal_object(&self, name: &WalName, encryption: &Encryption) -> ObjectPath {
        ObjectPath::parse(&format!(
            "{}/wal/{}{}",
            self.root,
            name.as_str(),
            encryption.suffix()
        ))
        .expect("a checked root and a WAL name make a store path")
    }
}

/// What a file in the spool or the `wal/` folder is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum WalKind {
    /// A segment: `000000010000000000000041`, 16 MiB.
    Segment,
    /// The last, unfinished segment of a timeline a promotion left:
    /// `000000010000000000000041.partial`.
    Partial,
    /// A timeline's history: `00000002.history`.
    History,
    /// A base backup's label: `000000010000000000000041.00000028.backup`.
    Backup,
}

/// A WAL file name Postgres archives. The spool's own temporary files
/// (`archtemp…`) and anything else are not one.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WalName {
    text: String,
    timeline: u32,
    kind: WalKind,
}

impl WalName {
    /// The name, when `file` is one Postgres archives.
    pub fn parse(file: &str) -> Option<Self> {
        let hex = |s: &str, len: usize| {
            s.len() == len
                && s.bytes()
                    .all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b))
        };
        let (stem, kind) = if let Some(stem) = file.strip_suffix(".history") {
            (stem, WalKind::History)
        } else if let Some(stem) = file.strip_suffix(".partial") {
            (stem, WalKind::Partial)
        } else if let Some(rest) = file.strip_suffix(".backup") {
            let (stem, offset) = rest.split_once('.')?;
            if !hex(offset, 8) {
                return None;
            }
            (stem, WalKind::Backup)
        } else {
            (file, WalKind::Segment)
        };
        let fine = match kind {
            WalKind::History => hex(stem, 8),
            _ => hex(stem, 24),
        };
        if !fine {
            return None;
        }
        let timeline = u32::from_str_radix(&stem[..8], 16).ok()?;
        if timeline == 0 {
            return None;
        }
        Some(Self {
            text: file.to_string(),
            timeline,
            kind,
        })
    }

    /// The name of a stored object, without its `.zst` or `.zst.age`.
    pub fn from_object(file: &str) -> Option<Self> {
        let stem = file
            .strip_suffix(".zst.age")
            .or_else(|| file.strip_suffix(".zst"))?;
        Self::parse(stem)
    }

    /// The file name.
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// The timeline: the first eight hex digits.
    pub fn timeline(&self) -> u32 {
        self.timeline
    }

    /// Segment, partial, history or backup label.
    pub fn kind(&self) -> WalKind {
        self.kind
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_archived_name_parses_and_others_do_not() {
        let cases = [
            ("000000010000000000000041", Some((1, WalKind::Segment))),
            ("0000000A00000000000000FF", Some((10, WalKind::Segment))),
            (
                "000000010000000000000041.partial",
                Some((1, WalKind::Partial)),
            ),
            ("00000002.history", Some((2, WalKind::History))),
            (
                "000000010000000000000022.00000028.backup",
                Some((1, WalKind::Backup)),
            ),
            ("archtemp.000000010000000000000041.123.456", None),
            ("000000010000000000000041.tmp", None),
            ("00000001000000000000004", None),
            ("0000000100000000000000zz", None),
            ("000000010000000000000041 ", None),
            ("00000000.history", None),
            ("000000000000000000000001", None),
            ("000000010000000000000022.0000028.backup", None),
            ("", None),
        ];
        for (file, expected) in cases {
            let parsed = WalName::parse(file).map(|n| (n.timeline(), n.kind()));
            assert_eq!(parsed, expected, "{file}");
        }
    }

    #[test]
    fn names_sort_in_archive_order() {
        let mut names: Vec<WalName> = [
            "000000020000000000000005",
            "00000002.history",
            "000000010000000000000004.partial",
            "000000010000000000000004",
            "000000010000000000000003",
        ]
        .iter()
        .map(|f| WalName::parse(f).expect("a name"))
        .collect();
        names.sort_by(|a, b| a.as_str().cmp(b.as_str()));
        let order: Vec<&str> = names.iter().map(WalName::as_str).collect();
        assert_eq!(
            order,
            [
                "000000010000000000000003",
                "000000010000000000000004",
                "000000010000000000000004.partial",
                "00000002.history",
                "000000020000000000000005",
            ]
        );
    }

    #[test]
    fn the_layout_names_the_cluster_and_the_encoding() {
        let identity = ClusterIdentity {
            system_identifier: 7_441_892_203_011_542_817,
            timeline: 1,
            major: 18,
        };
        let chain = Chain::new("/prod/app/", &identity).expect("a chain");
        assert_eq!(chain.root(), "prod/app/pg18-7441892203011542817");
        assert_eq!(chain.wal_prefix(), "prod/app/pg18-7441892203011542817/wal/");
        let name = WalName::parse("00000002.history").expect("a name");
        let path = chain.wal_object(&name, &Encryption::None);
        assert_eq!(
            path.as_str(),
            "prod/app/pg18-7441892203011542817/wal/00000002.history.zst"
        );
        assert_eq!(
            WalName::from_object("00000002.history.zst.age"),
            Some(name.clone())
        );
        assert_eq!(WalName::from_object("00000002.history.zst"), Some(name));
        assert_eq!(WalName::from_object("00000002.history"), None);
        assert_eq!(
            Chain::new("", &identity).expect("no prefix").root(),
            "pg18-7441892203011542817"
        );
        assert!(Chain::new("a b", &identity).is_err());
    }
}
