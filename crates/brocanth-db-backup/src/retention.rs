//! Retention (E12): which base backups and WAL a chain drops.
//!
//! - Keep every base backup that stopped less than `retain_days` ago, and
//!   at least the `retain_min` newest, whatever their age.
//! - Delete the WAL before the start of the oldest base backup kept: no
//!   restore can use it. Keep every `.history` file.
//! - Delete each directory with no `backup.json`, but the one a base
//!   backup writes now.
//!
//! The plan is a pure function of one listing; [`RetentionPlan::apply`]
//! deletes. A dropped backup loses its `backup.json` first: a crash in the
//! middle leaves an incomplete directory, never a marker without its tar.

use std::time::{Duration, SystemTime};

use brocanth_storage::{Bucket, ObjectPath};

use crate::chain::WalKind;
use crate::error::BackupError;
use crate::listing::ChainListing;

/// `retain_days` and `retain_min`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Retention {
    /// Keep every base backup younger than this many days: 7.
    pub days: u32,
    /// Keep at least this many base backups: 2. At least one.
    pub min: usize,
}

impl Default for Retention {
    fn default() -> Self {
        Self { days: 7, min: 2 }
    }
}

/// What retention deletes from one chain, in order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RetentionPlan {
    /// The ids of the base backups dropped.
    pub backups: Vec<String>,
    /// The ids of the directories with no `backup.json` that go.
    pub incomplete: Vec<String>,
    /// The WAL objects before the oldest kept base backup.
    pub wal: Vec<ObjectPath>,
    /// Every object to delete, in the order [`Self::apply`] deletes them:
    /// each dropped `backup.json` first, then the rest of each directory,
    /// then the WAL.
    pub objects: Vec<ObjectPath>,
}

impl Retention {
    /// What `listing` drops at `now`. `writing` is the id of a base backup
    /// that runs now: its directory has no `backup.json` yet, and stays.
    pub fn plan(
        &self,
        listing: &ChainListing,
        now: SystemTime,
        writing: Option<&str>,
    ) -> RetentionPlan {
        let window = Duration::from_secs(u64::from(self.days) * 86_400);
        // Newest first.
        let mut backups: Vec<_> = listing.backups.iter().collect();
        backups.sort_by(|a, b| b.id.cmp(&a.id));
        let (mut kept, mut dropped) = (Vec::new(), Vec::new());
        for (rank, backup) in backups.into_iter().enumerate() {
            // A time that does not read, or one in the future, is young:
            // retention never deletes what it cannot date.
            let young = backup
                .stopped()
                .is_none_or(|t| now.duration_since(t).map_or(true, |age| age < window));
            if rank < self.min.max(1) || young {
                kept.push(backup);
            } else {
                dropped.push(backup);
            }
        }
        let mut plan = RetentionPlan::default();
        for backup in &dropped {
            plan.backups.push(backup.id.clone());
            let marker = listing.chain.backup_json(&backup.id);
            plan.objects.push(marker.clone());
            if let Some(objects) = listing.base_objects.get(&backup.id) {
                plan.objects
                    .extend(objects.iter().filter(|o| **o != marker).cloned());
            }
        }
        for id in &listing.incomplete {
            if Some(id.as_str()) == writing {
                continue;
            }
            plan.incomplete.push(id.clone());
            if let Some(objects) = listing.base_objects.get(id) {
                plan.objects.extend(objects.iter().cloned());
            }
        }
        // No complete backup kept: no WAL is known to be useless.
        let floor = kept.iter().filter_map(|b| b.start_segment()).min();
        if let Some(floor) = floor {
            for wal in &listing.wal {
                let before = wal.name.kind() != WalKind::History
                    && wal.name.segment().is_some_and(|s| s < floor);
                if before {
                    plan.wal.push(wal.path.clone());
                }
            }
        }
        plan.objects.extend(plan.wal.iter().cloned());
        plan
    }
}

impl RetentionPlan {
    /// Whether it deletes nothing.
    pub fn is_empty(&self) -> bool {
        self.objects.is_empty()
    }

    /// Deletes [`Self::objects`] in order. Stops at the first failure: the
    /// next run plans again from what is left.
    ///
    /// # Errors
    ///
    /// [`BackupError::Io`] when the store refuses a deletion.
    pub async fn apply(&self, bucket: &dyn Bucket) -> Result<(), BackupError> {
        for object in &self.objects {
            bucket.delete(object).await.map_err(|e| BackupError::Io {
                message: format!("retention could not delete {object}: {e}"),
                help: "check the store's credentials allow a delete; the next base backup \
                       tries again"
                    .to_string(),
            })?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use brocanth_db::embedded::ClusterIdentity;

    use super::*;
    use crate::base::{format_time, BackupJson};
    use crate::chain::{segment_name, Chain, WalName};
    use crate::listing::StoredWal;
    use crate::Encryption;

    const DAY: u64 = 86_400;

    fn now() -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(1_796_522_400)
    }

    fn chain() -> Chain {
        Chain::new(
            "",
            &ClusterIdentity {
                system_identifier: 42,
                timeline: 1,
                major: 18,
            },
        )
        .expect("a chain")
    }

    /// A backup that stopped `days_ago`, from segment `start`.
    fn backup(id: &str, days_ago: u64, start: u64) -> BackupJson {
        let at = format_time(now() - Duration::from_secs(days_ago * DAY));
        BackupJson {
            format: 1,
            id: id.to_string(),
            label: format!("brocanth-{id}"),
            object: "base.tar.zst".to_string(),
            postgres_version: "18.7.0".to_string(),
            system_identifier: "42".to_string(),
            timeline: 1,
            start_lsn: format!("0/{:X}", start * crate::WAL_SEGMENT_SIZE + 0x28),
            stop_lsn: format!("0/{:X}", start * crate::WAL_SEGMENT_SIZE + 0x100),
            start_wal: segment_name(1, start),
            stop_wal: segment_name(1, start),
            start_time: at.clone(),
            stop_time: at,
            plain_bytes: 1,
            stored_bytes: 1,
            sha256: String::new(),
            encryption: "none".to_string(),
            recipients: Vec::new(),
        }
    }

    /// A listing with `backups`, `incomplete` directories, and the WAL
    /// segments 1 to 10 on timeline 1, a `.backup` label at 3 and the
    /// history file of timeline 2.
    fn listing(backups: Vec<BackupJson>, incomplete: &[&str]) -> ChainListing {
        let chain = chain();
        let mut base_objects = BTreeMap::new();
        for b in &backups {
            base_objects.insert(
                b.id.clone(),
                vec![
                    chain.base_object(&b.id, &Encryption::None),
                    chain.backup_json(&b.id),
                ],
            );
        }
        for id in incomplete {
            base_objects.insert(
                (*id).to_string(),
                vec![chain.base_object(id, &Encryption::None)],
            );
        }
        let mut names: Vec<String> = (1..=10).map(|s| segment_name(1, s)).collect();
        names.push(format!("{}.00000028.backup", segment_name(1, 3)));
        names.push("00000002.history".to_string());
        names.sort();
        let wal = names
            .iter()
            .map(|n| {
                let name = WalName::parse(n).expect("a name");
                StoredWal {
                    path: chain.wal_object(&name, &Encryption::None),
                    name,
                    size: 1,
                }
            })
            .collect();
        ChainListing {
            chain,
            backups,
            incomplete: incomplete.iter().map(|s| (*s).to_string()).collect(),
            damaged: Vec::new(),
            base_objects,
            wal,
        }
    }

    fn wal_names(plan: &RetentionPlan) -> Vec<String> {
        plan.wal
            .iter()
            .map(|p| p.as_str().rsplit('/').next().unwrap().to_string())
            .collect()
    }

    #[test]
    fn backups_past_the_window_go_beyond_the_minimum_and_their_wal_with_them() {
        let listing = listing(
            vec![
                backup("a", 20, 2),
                backup("b", 10, 4),
                backup("c", 3, 6),
                backup("d", 1, 8),
            ],
            &[],
        );
        let plan = Retention { days: 7, min: 2 }.plan(&listing, now(), None);
        assert_eq!(plan.backups, ["b", "a"]);
        // Segments 1 to 5 and the label at 3 go; the history file stays.
        assert_eq!(
            wal_names(&plan),
            [
                "000000010000000000000001.zst",
                "000000010000000000000002.zst",
                "000000010000000000000003.zst",
                "000000010000000000000003.00000028.backup.zst",
                "000000010000000000000004.zst",
                "000000010000000000000005.zst",
            ]
        );
        // Each dropped backup.json goes before its tar, and the WAL last.
        let objects: Vec<&str> = plan.objects.iter().map(ObjectPath::as_str).collect();
        assert_eq!(objects[0], "pg18-42/base/b/backup.json");
        assert_eq!(objects[1], "pg18-42/base/b/base.tar.zst");
        assert_eq!(objects[2], "pg18-42/base/a/backup.json");
        assert_eq!(objects[3], "pg18-42/base/a/base.tar.zst");
        assert_eq!(objects.len(), 4 + 6);
    }

    #[test]
    fn the_minimum_keeps_old_backups_after_a_long_outage() {
        let listing = listing(vec![backup("a", 30, 2), backup("b", 20, 4)], &[]);
        let plan = Retention { days: 7, min: 2 }.plan(&listing, now(), None);
        assert!(plan.backups.is_empty());
        assert_eq!(wal_names(&plan), ["000000010000000000000001.zst"]);
        let plan = Retention { days: 7, min: 1 }.plan(&listing, now(), None);
        assert_eq!(plan.backups, ["a"]);
        // A minimum of 0 is read as 1: never every backup.
        let plan = Retention { days: 0, min: 0 }.plan(&listing, now(), None);
        assert_eq!(plan.backups, ["a"]);
    }

    #[test]
    fn days_zero_keeps_the_minimum_only() {
        let listing = listing(vec![backup("a", 0, 2), backup("b", 0, 4)], &[]);
        let plan = Retention { days: 0, min: 1 }.plan(&listing, now(), None);
        assert_eq!(plan.backups, ["a"]);
        // Segments 1 to 3 and the label at 3.
        assert_eq!(wal_names(&plan).len(), 4);
    }

    #[test]
    fn incomplete_directories_go_but_the_one_being_written() {
        let listing = listing(vec![backup("b", 1, 4)], &["a", "c"]);
        let plan = Retention::default().plan(&listing, now(), Some("c"));
        assert_eq!(plan.incomplete, ["a"]);
        assert!(plan
            .objects
            .iter()
            .any(|o| o.as_str() == "pg18-42/base/a/base.tar.zst"));
        assert!(!plan.objects.iter().any(|o| o.as_str().contains("/c/")));
    }

    #[test]
    fn with_no_complete_backup_no_wal_goes() {
        let listing = listing(Vec::new(), &["a"]);
        let plan = Retention::default().plan(&listing, now(), None);
        assert!(plan.wal.is_empty());
        assert_eq!(plan.incomplete, ["a"]);
    }

    #[test]
    fn a_time_that_does_not_read_or_lies_ahead_is_kept() {
        let mut odd = backup("a", 30, 2);
        odd.stop_time = "soon".to_string();
        let mut ahead = backup("b", 0, 4);
        ahead.stop_time = format_time(now() + Duration::from_secs(DAY));
        let listing = listing(vec![odd, ahead, backup("c", 0, 6)], &[]);
        let plan = Retention { days: 1, min: 1 }.plan(&listing, now(), None);
        assert!(plan.backups.is_empty());
    }
}
