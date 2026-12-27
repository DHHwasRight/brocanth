//! The store layout and the WAL file names (E10).
//!
//! ```text
//! <prefix>/pg18-7441892203011542817/
//!   base/20261206T020000Z/base.tar.zst.age
//!   base/20261206T020000Z/backup.json
//!   wal/000000010000000000000041.zst.age
//!   wal/00000002.history.zst.age
//! ```

use std::fmt;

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

    /// The system identifier the root's last segment names:
    /// `pg18-7441892203011542817`.
    pub fn system_identifier(&self) -> Option<u64> {
        let name = self.root.rsplit('/').next()?;
        let (major, id) = name.strip_prefix("pg")?.split_once('-')?;
        major.parse::<u32>().ok()?;
        id.parse().ok()
    }

    /// The Postgres major the root's last segment names: 18 for
    /// `pg18-7441892203011542817`.
    pub fn major(&self) -> Option<u32> {
        let name = self.root.rsplit('/').next()?;
        let (major, id) = name.strip_prefix("pg")?.split_once('-')?;
        id.parse::<u64>().ok()?;
        major.parse().ok()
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

    /// The chain at `root`, a store path a listing gave: `db-backups` reads
    /// every chain under a prefix, with no server to name one.
    pub(crate) fn at(root: &str) -> Option<Self> {
        ObjectPath::parse(root).ok()?;
        Some(Self {
            root: root.to_string(),
        })
    }

    /// `<root>/base/`, for a listing.
    pub fn base_prefix(&self) -> String {
        format!("{}/base/", self.root)
    }

    /// `<root>/base/<id>/`: every object of one base backup.
    pub fn base_dir(&self, id: &str) -> String {
        format!("{}/base/{id}/", self.root)
    }

    /// Where a base backup's tar is stored: `<root>/base/<id>/base.tar<suffix>`.
    ///
    /// # Panics
    ///
    /// When `id` is not a store path segment; a [`crate::BackupId`] is one.
    pub fn base_object(&self, id: &str, encryption: &Encryption) -> ObjectPath {
        ObjectPath::parse(&format!(
            "{}/base/{id}/{BASE_TAR}{}",
            self.root,
            encryption.suffix()
        ))
        .expect("a checked root and a backup id make a store path")
    }

    /// Where a base backup's commit marker is stored:
    /// `<root>/base/<id>/backup.json` (E6).
    ///
    /// # Panics
    ///
    /// When `id` is not a store path segment; a [`crate::BackupId`] is one.
    pub fn backup_json(&self, id: &str) -> ObjectPath {
        ObjectPath::parse(&format!("{}/base/{id}/{BACKUP_JSON}", self.root))
            .expect("a checked root and a backup id make a store path")
    }
}

/// The name of a base backup's tar, before its `.zst` or `.zst.age`.
pub const BASE_TAR: &str = "base.tar";

/// The name of a base backup's commit marker: a directory without it is
/// not a backup (E6).
pub const BACKUP_JSON: &str = "backup.json";

/// The size of a WAL segment: `initdb`'s default, which the embedded
/// server keeps (it passes no `--wal-segsize`).
pub const WAL_SEGMENT_SIZE: u64 = 16 << 20;

/// Segments per 4 GiB "log": the middle eight hex digits of a segment's
/// name count these.
const SEGMENTS_PER_LOG: u64 = 0x1_0000_0000 / WAL_SEGMENT_SIZE;

/// A position in the WAL, as Postgres writes it: `0/4A000060`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Lsn(pub u64);

impl Lsn {
    /// `hi/lo` in hex, as `pg_basebackup`'s manifest and
    /// `pg_current_wal_lsn()` write it.
    pub fn parse(text: &str) -> Option<Self> {
        let (hi, lo) = text.trim().split_once('/')?;
        let hex = |s: &str| {
            (!s.is_empty() && s.len() <= 8)
                .then(|| u32::from_str_radix(s, 16).ok())
                .flatten()
        };
        Some(Self((u64::from(hex(hi)?) << 32) | u64::from(hex(lo)?)))
    }

    /// The segment that holds the byte at this position.
    pub fn segment(self) -> u64 {
        self.0 / WAL_SEGMENT_SIZE
    }

    /// The segment that holds the byte before this position: the last one
    /// a backup that stops here needs (Postgres's `XLByteToPrevSeg`).
    pub fn prev_segment(self) -> u64 {
        self.0.saturating_sub(1) / WAL_SEGMENT_SIZE
    }
}

impl fmt::Display for Lsn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:X}/{:X}", self.0 >> 32, self.0 & 0xFFFF_FFFF)
    }
}

/// The file name of segment number `segment` on `timeline`:
/// `000000010000000000000041`.
pub fn segment_name(timeline: u32, segment: u64) -> String {
    format!(
        "{timeline:08X}{:08X}{:08X}",
        segment / SEGMENTS_PER_LOG,
        segment % SEGMENTS_PER_LOG
    )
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

    /// The segment number: the last sixteen hex digits of the name, read
    /// as [`segment_name`] writes them. `None` for a history file, which
    /// names a timeline and no segment.
    pub fn segment(&self) -> Option<u64> {
        if self.kind == WalKind::History {
            return None;
        }
        let log = u64::from_str_radix(&self.text[8..16], 16).ok()?;
        let seg = u64::from_str_radix(&self.text[16..24], 16).ok()?;
        Some(log * SEGMENTS_PER_LOG + seg)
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
        assert_eq!(
            chain.base_prefix(),
            "prod/app/pg18-7441892203011542817/base/"
        );
        assert_eq!(
            chain
                .base_object("20261206T020000Z", &Encryption::None)
                .as_str(),
            "prod/app/pg18-7441892203011542817/base/20261206T020000Z/base.tar.zst"
        );
        assert_eq!(
            chain.backup_json("20261206T020000Z").as_str(),
            "prod/app/pg18-7441892203011542817/base/20261206T020000Z/backup.json"
        );
    }

    #[test]
    fn an_lsn_names_its_segment_both_ways() {
        let lsn = Lsn::parse("0/4A000060").expect("an lsn");
        assert_eq!(lsn.0, 0x4A00_0060);
        assert_eq!(lsn.to_string(), "0/4A000060");
        assert_eq!(segment_name(1, lsn.segment()), "00000001000000000000004A");
        // A stop exactly on a boundary needs the segment before it.
        let boundary = Lsn::parse("0/4B000000").expect("an lsn");
        assert_eq!(boundary.segment(), 0x4B);
        assert_eq!(boundary.prev_segment(), 0x4A);
        // Past 4 GiB the middle digits count.
        let high = Lsn::parse("1/2000028").expect("an lsn");
        assert_eq!(high.to_string(), "1/2000028");
        assert_eq!(segment_name(3, high.segment()), "000000030000000100000002");
        let name = WalName::parse("000000030000000100000002").expect("a name");
        assert_eq!(name.segment(), Some(high.segment()));
        assert_eq!(
            WalName::parse("000000010000000000000004.partial").and_then(|n| n.segment()),
            Some(4)
        );
        assert_eq!(
            WalName::parse("00000002.history").and_then(|n| n.segment()),
            None
        );
        for bad in ["", "0", "/1", "1/", "x/1", "123456789/0", "0/1/2"] {
            assert_eq!(Lsn::parse(bad), None, "{bad}");
        }
    }
}
