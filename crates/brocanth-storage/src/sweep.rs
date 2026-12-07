//! The variants of a whole store: listed, judged against what the routes
//! serve, and dropped on request (`docs/image-variants.md` D121, D147).
//!
//! An address never changes its bytes, and a delete takes the variants
//! (D2), so a variant never goes stale by its source. Three things leave
//! one behind all the same:
//!
//! * a **render revision** bump ([`RENDER_REVISION`]): the old cache names
//!   are never read again;
//! * a **removed preset** or size: no route serves the name any more;
//! * an **object that is gone**: a disk or a bucket can hold the variants
//!   of an object whose delete stopped half-way. Postgres cannot: its
//!   foreign key takes them with the object.
//!
//! [`sweep_variants`] reports them, and with `apply` drops them. The
//! `image-sweep` command of a generated project calls it once per store.
//!
//! [`Storage`] cannot list a store (see its documentation), so the listing
//! is a [`VariantInventory`], which [`Storage::variant_inventory`] hands
//! over: a bucket (a disk through [`FsBucket`]) or a Postgres pool.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use crate::bucket::Bucket;
use crate::error::StorageError;
use crate::fs_bucket::FsBucket;
use crate::key::ObjectKey;
use crate::spec::{VariantSpec, RENDER_REVISION};
use crate::storage::{CachedVariant, Storage};

/// Where the variants of every object of one store are listed from.
#[derive(Clone)]
pub enum VariantInventory {
    /// The variants of a bucket, under `variants/`: an
    /// [`ObjectStorage`](crate::ObjectStorage)'s, or a
    /// [`LocalDisk`](crate::LocalDisk)'s through an [`FsBucket`] on its
    /// root.
    Bucket(Arc<dyn Bucket>),
    /// The `brocanth_object_variants` table of a
    /// [`PgStorage`](crate::PgStorage).
    #[cfg(feature = "postgres")]
    Postgres(sqlx::PgPool),
}

impl std::fmt::Debug for VariantInventory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            VariantInventory::Bucket(_) => "VariantInventory::Bucket",
            #[cfg(feature = "postgres")]
            VariantInventory::Postgres(_) => "VariantInventory::Postgres",
        })
    }
}

/// The variants of one object, as an inventory lists them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObjectVariants {
    /// The object.
    pub key: ObjectKey,
    /// Its variants, by name.
    pub variants: Vec<CachedVariant>,
    /// Whether the object was stored when the listing ran.
    pub stored: bool,
}

impl VariantInventory {
    /// The variants of `bucket`.
    pub fn bucket(bucket: Arc<dyn Bucket>) -> VariantInventory {
        VariantInventory::Bucket(bucket)
    }

    /// The variants of a [`LocalDisk`](crate::LocalDisk) at `root`.
    ///
    /// # Errors
    /// [`StorageError::Backend`] when the root cannot be opened.
    pub fn disk(root: impl AsRef<Path>) -> Result<VariantInventory, StorageError> {
        Ok(VariantInventory::Bucket(Arc::new(FsBucket::open(root)?)))
    }

    /// The variants of a [`PgStorage`](crate::PgStorage) on `pool`.
    #[cfg(feature = "postgres")]
    pub fn postgres(pool: sqlx::PgPool) -> VariantInventory {
        VariantInventory::Postgres(pool)
    }

    /// The objects whose first byte is `shard` and that have a variant,
    /// each with its variants, by address. One shard is in memory at a
    /// time. A bucket lists `objects/<shard>/` too, only when the shard
    /// holds a variant, to tell which objects are gone.
    ///
    /// # Errors
    /// What the backend answered.
    pub async fn shard(&self, shard: u8) -> Result<Vec<ObjectVariants>, StorageError> {
        match self {
            VariantInventory::Bucket(bucket) => {
                let mut by_key: BTreeMap<ObjectKey, Vec<CachedVariant>> = BTreeMap::new();
                for listed in bucket.list(&format!("variants/{shard:02x}/")).await? {
                    // `variants/ab/cd/<hex>/<name>`. A path of another shape
                    // is not a variant of this layout, and stays.
                    let parts: Vec<&str> = listed.path.as_str().split('/').collect();
                    let [_, _, _, hex, name] = parts[..] else {
                        continue;
                    };
                    let Ok(key) = ObjectKey::parse(hex) else {
                        continue;
                    };
                    if key.as_bytes()[0] != shard {
                        continue;
                    }
                    by_key.entry(key).or_default().push(CachedVariant {
                        name: name.to_string(),
                        size: listed.size,
                    });
                }
                if by_key.is_empty() {
                    return Ok(Vec::new());
                }
                let stored: BTreeSet<ObjectKey> = bucket
                    .list(&format!("objects/{shard:02x}/"))
                    .await?
                    .iter()
                    .filter_map(|l| ObjectKey::parse(l.path.as_str().rsplit('/').next()?).ok())
                    .collect();
                Ok(by_key
                    .into_iter()
                    .map(|(key, mut variants)| {
                        variants.sort();
                        ObjectVariants {
                            stored: stored.contains(&key),
                            key,
                            variants,
                        }
                    })
                    .collect())
            }
            #[cfg(feature = "postgres")]
            VariantInventory::Postgres(pool) => {
                let low = vec![shard];
                let rows: Vec<(Vec<u8>, String, i64)> = match shard.checked_add(1) {
                    Some(high) => {
                        sqlx::query_as(
                            "SELECT key, spec, octet_length(content)::BIGINT \
                             FROM brocanth_object_variants WHERE key >= $1 AND key < $2 \
                             ORDER BY key, spec",
                        )
                        .bind(low)
                        .bind(vec![high])
                        .fetch_all(pool)
                        .await
                    }
                    None => {
                        sqlx::query_as(
                            "SELECT key, spec, octet_length(content)::BIGINT \
                             FROM brocanth_object_variants WHERE key >= $1 ORDER BY key, spec",
                        )
                        .bind(low)
                        .fetch_all(pool)
                        .await
                    }
                }
                .map_err(|e| {
                    StorageError::backend(format!("list brocanth_object_variants: {e}"))
                })?;
                let mut out: Vec<ObjectVariants> = Vec::new();
                for (bytes, name, size) in rows {
                    let Ok(bytes) = <[u8; crate::KEY_BYTES]>::try_from(bytes.as_slice()) else {
                        continue;
                    };
                    let key = ObjectKey::from_bytes(bytes);
                    let variant = CachedVariant {
                        name,
                        size: u64::try_from(size).unwrap_or(0),
                    };
                    match out.last_mut() {
                        Some(last) if last.key == key => last.variants.push(variant),
                        // The foreign key: a variant row has its object.
                        _ => out.push(ObjectVariants {
                            key,
                            variants: vec![variant],
                            stored: true,
                        }),
                    }
                }
                Ok(out)
            }
        }
    }
}

/// The cache names the routes serve: what [`sweep_variants`] keeps. Cheap
/// to clone.
///
/// A generated project builds it from `RoutesConfig::served`: each
/// preset's specs, and `thumb_sizes` with no format and in each of
/// `formats`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ServedVariants(Arc<BTreeSet<String>>);

impl ServedVariants {
    /// The cache names of `specs`, at the current render revision.
    pub fn new(specs: impl IntoIterator<Item = VariantSpec>) -> ServedVariants {
        ServedVariants(Arc::new(
            specs.into_iter().map(VariantSpec::cache_name).collect(),
        ))
    }

    /// Whether a route serves the variant named `cache_name`.
    pub fn keeps(&self, cache_name: &str) -> bool {
        self.0.contains(cache_name)
    }

    /// How many cache names.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether no route serves any variant.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// Why a cached variant stays or goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// A route serves it: it stays.
    Served,
    /// Its object is gone.
    Orphaned,
    /// It was rendered by another render revision.
    OldRevision,
    /// No route serves its spec: a removed preset or size.
    NotServed,
}

impl Verdict {
    /// The verdict on the variant `name` of an object that is `stored` or
    /// not, against `served`.
    pub fn of(name: &str, stored: bool, served: &ServedVariants) -> Verdict {
        if !stored {
            Verdict::Orphaned
        } else if !name.starts_with(&format!("r{RENDER_REVISION}_")) {
            Verdict::OldRevision
        } else if served.keeps(name) {
            Verdict::Served
        } else {
            Verdict::NotServed
        }
    }
}

/// What one sweep of one store found, and what it dropped.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SweepReport {
    /// The store.
    pub store: String,
    /// Objects with at least one variant.
    pub objects: u64,
    /// Variants listed.
    pub variants: u64,
    /// Their bytes.
    pub bytes: u64,
    /// Variants of an object that is gone.
    pub orphaned: u64,
    /// Variants of another render revision.
    pub old_revision: u64,
    /// Variants no route serves.
    pub not_served: u64,
    /// The bytes of the three above.
    pub stale_bytes: u64,
    /// Variants dropped (`apply`).
    pub dropped: u64,
}

impl SweepReport {
    /// The variants that would go: orphaned, old revision, not served.
    pub fn stale(&self) -> u64 {
        self.orphaned + self.old_revision + self.not_served
    }
}

impl std::fmt::Display for SweepReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}: {} variants of {} files, {} bytes; {} stale ({} bytes): {} of an old render \
             revision, {} no route serves, {} of a file that is gone",
            self.store,
            self.variants,
            self.objects,
            self.bytes,
            self.stale(),
            self.stale_bytes,
            self.old_revision,
            self.not_served,
            self.orphaned,
        )?;
        if self.dropped > 0 {
            write!(f, "; dropped {}", self.dropped)?;
        }
        Ok(())
    }
}

/// Lists the variants of `store`, shard by shard, and judges each one
/// against `served` ([`Verdict`]). Without `apply` it drops nothing. With
/// `apply` it drops each stale variant through [`Storage::drop_variants`],
/// which lists the object's variants again: a variant written since the
/// listing is judged by the same rule. An object that was gone at the
/// listing is asked for once more before its variants go, so an upload
/// since keeps the variants a route serves.
///
/// # Errors
/// [`StorageError::Unsupported`] when the store has no inventory
/// ([`Storage::variant_inventory`]), or what the backend answered.
pub async fn sweep_variants(
    name: &str,
    store: &dyn Storage,
    served: &ServedVariants,
    apply: bool,
) -> Result<SweepReport, StorageError> {
    let inventory = store.variant_inventory().ok_or(StorageError::Unsupported(
        "this store cannot list its variants",
    ))?;
    let mut report = SweepReport {
        store: name.to_string(),
        ..SweepReport::default()
    };
    let keep = |name: &str| served.keeps(name);
    for shard in 0..=u8::MAX {
        for object in inventory.shard(shard).await? {
            report.objects += 1;
            let mut stale = false;
            for variant in &object.variants {
                report.variants += 1;
                report.bytes += variant.size;
                let verdict = Verdict::of(&variant.name, object.stored, served);
                match verdict {
                    Verdict::Served => continue,
                    Verdict::Orphaned => report.orphaned += 1,
                    Verdict::OldRevision => report.old_revision += 1,
                    Verdict::NotServed => report.not_served += 1,
                }
                report.stale_bytes += variant.size;
                stale = true;
            }
            if !apply || !stale {
                continue;
            }
            report.dropped += if !object.stored && !store.exists(&object.key).await? {
                store.drop_variants(&object.key, &|_| false).await?
            } else {
                store.drop_variants(&object.key, &keep).await?
            };
        }
    }
    Ok(report)
}
