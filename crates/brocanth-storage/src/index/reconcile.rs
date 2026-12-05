//! The reconcile: the rows of one store against its objects, one shard at a
//! time (`docs/object-storage.md` D42).

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

use brocanth_db::sqlx::{self, PgPool};

use crate::bucket::Bucket;
use crate::error::StorageError;
use crate::fs_bucket::FsBucket;
use crate::index::{failed, key_of, shard_range, FileIndex};
use crate::key::ObjectKey;
use crate::objects::{sweep_staging, STAGING_STALE};
use crate::storage::Storage;

/// Where the objects of one store are listed from: what the store holds,
/// whatever wrote it.
///
/// Three sources, one per kind of store (§10.5). A [`Bucket`] lists for
/// [`ObjectStorage`](crate::ObjectStorage) (S3, GCS, a disk through
/// [`FsBucket`]). A [`LocalDisk`](crate::LocalDisk) root lists through an
/// `FsBucket` on the same root: the two read each other's files (§2.3). A
/// [`PgStorage`](crate::PgStorage) lists its own table, `brocanth_objects`.
#[derive(Clone)]
pub enum Inventory {
    /// The objects of a bucket, under `objects/`.
    Bucket(Arc<dyn Bucket>),
    /// The `brocanth_objects` table of a `PgStorage`.
    Postgres(PgPool),
}

impl std::fmt::Debug for Inventory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Inventory::Bucket(_) => "Inventory::Bucket",
            Inventory::Postgres(_) => "Inventory::Postgres",
        })
    }
}

impl Inventory {
    /// The objects of `bucket`: an [`ObjectStorage`](crate::ObjectStorage)'s,
    /// through [`ObjectStorage::bucket`](crate::ObjectStorage::bucket).
    pub fn bucket(bucket: Arc<dyn Bucket>) -> Inventory {
        Inventory::Bucket(bucket)
    }

    /// The objects of a [`LocalDisk`](crate::LocalDisk) at `root`.
    ///
    /// # Errors
    /// [`StorageError::Backend`] when the root cannot be opened.
    pub fn disk(root: impl AsRef<Path>) -> Result<Inventory, StorageError> {
        Ok(Inventory::Bucket(Arc::new(FsBucket::open(root)?)))
    }

    /// The objects of a [`PgStorage`](crate::PgStorage) on `pool`.
    pub fn postgres(pool: PgPool) -> Inventory {
        Inventory::Postgres(pool)
    }

    /// The addresses of the objects whose first byte is `shard`. One shard
    /// is in memory at a time, since [`Bucket::list`] answers a `Vec`.
    ///
    /// # Errors
    /// What the backend answered.
    pub async fn shard(&self, shard: u8) -> Result<BTreeSet<ObjectKey>, StorageError> {
        match self {
            Inventory::Bucket(bucket) => {
                let listed = bucket.list(&format!("objects/{shard:02x}/")).await?;
                // `objects/ab/cd/<hex>`: the last segment is the address. A
                // path of another shape is not an object of this layout.
                Ok(listed
                    .iter()
                    .filter_map(|l| {
                        let hex = l.path.as_str().rsplit('/').next()?;
                        ObjectKey::parse(hex).ok()
                    })
                    .filter(|key| key.as_bytes()[0] == shard)
                    .collect())
            }
            Inventory::Postgres(pool) => {
                let (low, high) = shard_range(shard);
                let rows: Vec<Vec<u8>> = match high {
                    Some(high) => {
                        sqlx::query_scalar(
                            "SELECT key FROM brocanth_objects WHERE key >= $1 AND key < $2",
                        )
                        .bind(low)
                        .bind(high)
                        .fetch_all(pool)
                        .await
                    }
                    None => {
                        sqlx::query_scalar("SELECT key FROM brocanth_objects WHERE key >= $1")
                            .bind(low)
                            .fetch_all(pool)
                            .await
                    }
                }
                .map_err(failed("list brocanth_objects"))?;
                Ok(rows.iter().filter_map(|bytes| key_of(bytes)).collect())
            }
        }
    }
}

/// What a run does beyond the report.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mode {
    /// Add a row for each object with no row: `backfilled = true`, owner
    /// `NULL` (`--apply`, D43). Delete the staging objects older than a
    /// day (D78).
    pub apply: bool,
    /// Delete each row with no object (`--prune`).
    pub prune: bool,
}

/// What one run of one store found, and what it did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// The store.
    pub store: String,
    /// Objects listed.
    pub objects: u64,
    /// Rows read.
    pub rows: u64,
    /// Objects with no row.
    pub unrecorded: u64,
    /// Rows with no object.
    pub dangling: u64,
    /// Rows added (`--apply`).
    pub added: u64,
    /// Rows deleted (`--prune`).
    pub pruned: u64,
    /// Staging objects under `incoming/` older than a day: what a process
    /// that stopped mid-upload left (D78).
    pub stale_staging: u64,
    /// Of those, the ones deleted (`--apply`).
    pub staging_deleted: u64,
}

impl std::fmt::Display for Report {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}: {} objects, {} rows; {} objects with no row, {} rows with no object",
            self.store, self.objects, self.rows, self.unrecorded, self.dangling
        )?;
        if self.added > 0 || self.pruned > 0 {
            write!(f, "; added {}, pruned {}", self.added, self.pruned)?;
        }
        if self.stale_staging > 0 {
            write!(
                f,
                "; {} staging uploads older than a day, {} deleted",
                self.stale_staging, self.staging_deleted
            )?;
        }
        Ok(())
    }
}

/// Compares the rows of `name` in `index` with the objects `inventory`
/// lists, shard by shard (`objects/00/` to `objects/ff/`), and repairs
/// what `mode` asks. Without a flag it writes nothing.
///
/// Each shard reads the rows first, then the objects: an upload between the
/// two shows as an object with no row, which `--apply` records with `DO
/// NOTHING`, never as a row to prune. `--prune` also asks `store` once
/// more before it deletes a row, so a row of an object stored since the
/// listing stays. `--apply` reads each object's `meta` from `store`: one
/// `head` per object on a cloud, which is why the report comes first.
///
/// A bucket's staging prefix is swept too: the staging objects older than
/// a day are reported, and with `--apply` deleted ([`sweep_staging`],
/// D78).
///
/// [`sweep_staging`]: crate::objects::sweep_staging
///
/// # Errors
/// What the index or the backend answered.
pub async fn reconcile(
    index: &FileIndex,
    name: &str,
    inventory: &Inventory,
    store: &dyn Storage,
    mode: Mode,
) -> Result<Report, StorageError> {
    let mut report = Report {
        store: name.to_string(),
        ..Report::default()
    };
    if let Inventory::Bucket(bucket) = inventory {
        let swept = sweep_staging(bucket.as_ref(), STAGING_STALE, mode.apply).await?;
        report.stale_staging = swept.stale;
        report.staging_deleted = swept.deleted;
    }
    for shard in 0..=u8::MAX {
        let rows = index.addresses(name, shard).await?;
        let objects = inventory.shard(shard).await?;
        report.rows += rows.len() as u64;
        report.objects += objects.len() as u64;
        for key in objects.difference(&rows) {
            report.unrecorded += 1;
            if !mode.apply {
                continue;
            }
            let meta = match store.meta(key).await {
                Ok(meta) => meta,
                // Deleted since the listing: nothing to record.
                Err(StorageError::NotFound) => continue,
                Err(e) => return Err(e),
            };
            if index.record(name, &meta, None, true).await? {
                report.added += 1;
            }
        }
        for key in rows.difference(&objects) {
            report.dangling += 1;
            if mode.prune && !store.exists(key).await? && index.forget(name, key).await? {
                report.pruned += 1;
            }
        }
    }
    Ok(report)
}
