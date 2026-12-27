//! What the store holds: one chain read from one listing, every chain
//! under a prefix, and the `db-backups` report (§3.5, §8.2).
//!
//! A reader needs no identity: `backup.json` is plain JSON, and the names
//! say the rest.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::Arc;

use brocanth_storage::bucket::Listed;
use brocanth_storage::{Bucket, ObjectPath, StorageError};

use crate::base::{on_own_runtime, BackupJson};
use crate::chain::{Chain, WalKind, WalName, BACKUP_JSON};
use crate::error::BackupError;

/// One WAL object of a chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredWal {
    /// Its name, without `.zst` or `.zst.age`.
    pub name: WalName,
    /// Where it is.
    pub path: ObjectPath,
    /// Its stored size.
    pub size: u64,
}

/// A chain's recovery window: what `db-recover --to` can reach.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryWindow {
    /// The oldest complete base backup, by id: the window starts at its
    /// stop.
    pub oldest: String,
    /// Its stop time, RFC 3339 in UTC: the window's start.
    pub from: String,
    /// The last WAL segment of the run with no gap from its start: the
    /// window's end. `None` when the store holds not even the first.
    pub end: Option<String>,
    /// The first segment missing after that run, when a later segment or a
    /// base backup's range needs it: a restore from the oldest base backup
    /// stops before it.
    pub gap: Option<String>,
    /// How many segments are missing from the oldest base backup's start to
    /// the newest segment held or the newest base backup's stop. Zero for a
    /// whole chain.
    pub missing: u64,
}

/// One chain as the store holds it.
#[derive(Debug, Clone)]
pub struct ChainListing {
    /// The chain.
    pub chain: Chain,
    /// The base backups with a `backup.json`, oldest first.
    pub backups: Vec<BackupJson>,
    /// The ids of the `base/<id>/` directories with no `backup.json`: a
    /// base backup that runs now, one a failure or a crash cut short, or one
    /// retention drops while this listing reads.
    pub incomplete: Vec<String>,
    /// The ids whose `backup.json` does not read, with the reason.
    /// Retention keeps them, for a person to look at.
    pub damaged: Vec<(String, String)>,
    /// Every object under `base/`, by id.
    pub base_objects: BTreeMap<String, Vec<ObjectPath>>,
    /// The WAL objects, in archive order.
    pub wal: Vec<StoredWal>,
}

impl ChainListing {
    /// Lists `chain` once and reads each `backup.json`.
    ///
    /// # Errors
    ///
    /// [`BackupError::Io`] when the store cannot be listed or a
    /// `backup.json` cannot be read.
    pub async fn read(bucket: &dyn Bucket, chain: &Chain) -> Result<Self, BackupError> {
        let prefix = format!("{}/", chain.root());
        let listed = bucket
            .list(&prefix)
            .await
            .map_err(|e| listing_failed(&prefix, &e))?;
        Self::from_listed(bucket, chain.clone(), listed).await
    }

    async fn from_listed(
        bucket: &dyn Bucket,
        chain: Chain,
        listed: Vec<Listed>,
    ) -> Result<Self, BackupError> {
        let root = format!("{}/", chain.root());
        let mut base_objects: BTreeMap<String, Vec<ObjectPath>> = BTreeMap::new();
        let mut wal = Vec::new();
        for item in listed {
            let Some(rest) = item.path.as_str().strip_prefix(&root) else {
                continue;
            };
            if let Some(rest) = rest.strip_prefix("base/") {
                if let Some((id, _file)) = rest.split_once('/') {
                    base_objects
                        .entry(id.to_string())
                        .or_default()
                        .push(item.path);
                }
            } else if let Some(file) = rest.strip_prefix("wal/") {
                if let Some(name) = WalName::from_object(file) {
                    wal.push(StoredWal {
                        name,
                        path: item.path,
                        size: item.size,
                    });
                }
            }
        }
        wal.sort_by(|a, b| a.name.as_str().cmp(b.name.as_str()));
        let (mut backups, mut incomplete, mut damaged) = (Vec::new(), Vec::new(), Vec::new());
        for (id, objects) in &base_objects {
            let marker = chain.backup_json(id);
            if !objects.contains(&marker) {
                incomplete.push(id.clone());
                continue;
            }
            let bytes = match bucket.get(&marker, None).await {
                Ok(got) => got.bytes().await,
                // Retention deleted it after the list: it deletes a
                // backup's `backup.json` first, so the directory is now
                // incomplete.
                Err(StorageError::NotFound) => {
                    incomplete.push(id.clone());
                    continue;
                }
                Err(e) => Err(e),
            }
            .map_err(|e| BackupError::Io {
                message: format!("could not read {marker}: {e}"),
                help: "check the store and its credentials".to_string(),
            })?;
            match serde_json::from_slice::<BackupJson>(&bytes) {
                Ok(json) => backups.push(json),
                Err(e) => damaged.push((id.clone(), format!("{BACKUP_JSON}: {e}"))),
            }
        }
        backups.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(Self {
            chain,
            backups,
            incomplete,
            damaged,
            base_objects,
            wal,
        })
    }

    /// The newest base backup on `timeline` or a later one.
    pub fn newest(&self, timeline: u32) -> Option<&BackupJson> {
        self.backups.iter().rev().find(|b| b.timeline >= timeline)
    }

    /// The recovery window (§3.5): from the stop of the oldest complete
    /// base backup to the end of the WAL that follows it with no gap.
    /// `None` when no base backup is complete, or the oldest has no start
    /// LSN that reads.
    pub fn window(&self) -> Option<RecoveryWindow> {
        let oldest = self.backups.first()?;
        let start = oldest.start_segment()?;
        let held: std::collections::BTreeSet<u64> = self
            .wal
            .iter()
            .filter(|w| w.name.kind() == WalKind::Segment)
            .filter_map(|w| w.name.segment())
            .collect();
        let mut segment = start;
        let mut last = None;
        while held.contains(&segment) {
            last = Some(segment);
            segment += 1;
        }
        let newest_stop = self
            .backups
            .iter()
            .filter_map(|b| crate::Lsn::parse(&b.stop_lsn).map(crate::Lsn::prev_segment))
            .max()
            .unwrap_or(0);
        let gapped = held.range(segment..).next().is_some() || last.is_none_or(|l| l < newest_stop);
        let gap = gapped.then(|| crate::chain::segment_name(oldest.timeline, segment));
        // Every segment from the oldest start to the newest one a restore
        // could reach: the newest held, or the newest base backup's stop.
        let upper = held.last().copied().unwrap_or(0).max(newest_stop);
        let missing = if upper >= start {
            let have = held.range(start..=upper).count() as u64;
            (upper - start + 1).saturating_sub(have)
        } else {
            0
        };
        let end = last.and_then(|l| {
            self.wal
                .iter()
                .find(|w| w.name.kind() == WalKind::Segment && w.name.segment() == Some(l))
                .map(|w| w.name.as_str().to_string())
        });
        Some(RecoveryWindow {
            oldest: oldest.id.clone(),
            from: oldest.stop_time.clone(),
            end,
            gap,
            missing,
        })
    }
}

/// Every chain under `prefix` (empty, or a store path), from one listing:
/// the directories named `pg<major>-<system identifier>`.
///
/// # Errors
///
/// [`BackupError::Io`] when the store cannot be listed or a `backup.json`
/// cannot be read.
pub async fn read_chains(
    bucket: &dyn Bucket,
    prefix: &str,
) -> Result<Vec<ChainListing>, BackupError> {
    let prefix = prefix.trim_matches('/');
    let start = if prefix.is_empty() {
        String::new()
    } else {
        format!("{prefix}/")
    };
    let listed = bucket
        .list(&start)
        .await
        .map_err(|e| listing_failed(&start, &e))?;
    let mut by_root: BTreeMap<String, Vec<Listed>> = BTreeMap::new();
    for item in listed {
        let Some(rest) = item.path.as_str().strip_prefix(&start) else {
            continue;
        };
        let mut parts = rest.splitn(3, '/');
        let (Some(name), Some(kind)) = (parts.next(), parts.next()) else {
            continue;
        };
        if !matches!(kind, "base" | "wal") {
            continue;
        }
        let root = format!("{start}{name}");
        if Chain::at(&root)
            .and_then(|c| c.system_identifier())
            .is_none()
        {
            continue;
        }
        by_root.entry(root).or_default().push(item);
    }
    let mut chains = Vec::new();
    for (root, items) in by_root {
        let chain = Chain::at(&root).expect("checked above");
        chains.push(ChainListing::from_listed(bucket, chain, items).await?);
    }
    Ok(chains)
}

/// `db-backups`: every chain under `prefix`, its base backups and its
/// recovery window, as the command prints them. No identity is needed.
/// It runs on a runtime of its own.
///
/// # Errors
///
/// [`BackupError::Io`] when the store cannot be listed or read.
pub fn db_backups(bucket: Arc<dyn Bucket>, prefix: &str) -> Result<String, BackupError> {
    let prefix = prefix.to_string();
    on_own_runtime(move |runtime| {
        let chains = runtime.block_on(read_chains(&*bucket, &prefix))?;
        Ok(render(&chains, &prefix))
    })
}

/// The `db-backups` text for `chains`.
pub fn render(chains: &[ChainListing], prefix: &str) -> String {
    let mut out = String::new();
    let place = if prefix.trim_matches('/').is_empty() {
        "the store's root".to_string()
    } else {
        format!("\"{}\"", prefix.trim_matches('/'))
    };
    if chains.is_empty() {
        let _ = writeln!(
            out,
            "db-backups: no backup chain under {place}\nhelp: the application archives WAL and \
             takes a base backup once it runs with the db-embedded-backup module; check `store` \
             and `prefix` under [db_embedded_backup]"
        );
        return out;
    }
    let _ = writeln!(out, "db-backups: {} chain(s) under {place}", chains.len());
    for listing in chains {
        let _ = writeln!(out, "\nchain {}", listing.chain.root());
        if listing.backups.is_empty() {
            let _ = writeln!(out, "  base backups: none complete");
        } else {
            let _ = writeln!(out, "  base backups, oldest first:");
        }
        for b in &listing.backups {
            let keys = match b.encryption.as_str() {
                "none" => "unencrypted".to_string(),
                _ => format!("age to {}", b.recipients.join(", ")),
            };
            let _ = writeln!(
                out,
                "    {}  timeline {}  WAL {} to {}  {} to {}  {} -> {} stored  {keys}",
                b.id,
                b.timeline,
                b.start_wal,
                b.stop_wal,
                b.start_time,
                b.stop_time,
                bytes(b.plain_bytes),
                bytes(b.stored_bytes),
            );
        }
        for id in &listing.incomplete {
            let _ = writeln!(
                out,
                "  incomplete: {id} has no {BACKUP_JSON}: a base backup that runs now, or one cut \
                 short; retention deletes it after the next base backup"
            );
        }
        for (id, why) in &listing.damaged {
            let _ = writeln!(out, "  damaged: {id}: {why}; retention keeps it");
        }
        let segments: Vec<&StoredWal> = listing
            .wal
            .iter()
            .filter(|w| w.name.kind() == WalKind::Segment)
            .collect();
        let histories = listing
            .wal
            .iter()
            .filter(|w| w.name.kind() == WalKind::History)
            .count();
        let total: u64 = listing.wal.iter().map(|w| w.size).sum();
        match (segments.first(), segments.last()) {
            (Some(first), Some(last)) => {
                let _ = writeln!(
                    out,
                    "  WAL: {} segments ({} stored), {} to {}, {histories} history file(s)",
                    segments.len(),
                    bytes(total),
                    first.name.as_str(),
                    last.name.as_str()
                );
            }
            _ => {
                let _ = writeln!(out, "  WAL: none stored");
            }
        }
        let _ = writeln!(out, "  {}", window(listing));
    }
    out
}

/// The recovery window: from the stop of the oldest complete base backup
/// to the end of the WAL that follows it with no gap.
fn window(listing: &ChainListing) -> String {
    let Some(oldest) = listing.backups.first() else {
        return "recovery window: none, no base backup is complete\nhelp: the application takes \
                one at its start when the chain has none (E13)"
            .to_string();
    };
    let Some(window) = listing.window() else {
        return format!("recovery window: unknown, {} has no start LSN", oldest.id);
    };
    let gap = window.gap.as_ref().map_or_else(String::new, |gap| {
        format!(
            "\n  gap: {gap} is missing: a restore from {} stops before it\n  help: a restore from \
             a later base backup reaches past the gap",
            window.oldest
        )
    });
    let end = window.end.as_deref().unwrap_or("no segment");
    format!(
        "recovery window: from {} to the end of {end}{gap}",
        window.from
    )
}

/// A size for a person: `5.3 MB`.
pub(crate) fn bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "kB", "MB", "GB", "TB"];
    let mut value = n as f64;
    let mut unit = 0;
    while value >= 1000.0 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{n} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// The WAL objects of `chain`, in archive order, from one listing of its
/// `wal/` folder: what a standby's prefetch reads each pass, without the
/// base backups.
///
/// # Errors
///
/// [`BackupError::Io`] when the store cannot be listed.
pub async fn list_wal(bucket: &dyn Bucket, chain: &Chain) -> Result<Vec<StoredWal>, BackupError> {
    let prefix = chain.wal_prefix();
    let listed = bucket
        .list(&prefix)
        .await
        .map_err(|e| listing_failed(&prefix, &e))?;
    let mut wal: Vec<StoredWal> = listed
        .into_iter()
        .filter_map(|item| {
            let file = item.path.as_str().strip_prefix(&prefix)?;
            let name = WalName::from_object(file)?;
            Some(StoredWal {
                name,
                path: item.path,
                size: item.size,
            })
        })
        .collect();
    wal.sort_by(|a, b| a.name.as_str().cmp(b.name.as_str()));
    Ok(wal)
}

fn listing_failed(prefix: &str, e: &brocanth_storage::StorageError) -> BackupError {
    BackupError::Io {
        message: format!("could not list {prefix:?} in the store: {e}"),
        help: "check the store and its credentials (`brocanth explain` names the binding)"
            .to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::bytes;

    #[test]
    fn sizes_read_in_decimal_units() {
        assert_eq!(bytes(999), "999 B");
        assert_eq!(bytes(5_300_000), "5.3 MB");
        assert_eq!(bytes(2_000_000_000), "2.0 GB");
    }
}
