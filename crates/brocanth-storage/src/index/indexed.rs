//! [`Indexed`]: a [`Storage`] that writes the files index beside each write.

use std::time::Duration;

use async_trait::async_trait;

use crate::bucket::{ByteRange, ByteStream};
use crate::error::StorageError;
use crate::index::FileIndex;
use crate::key::ObjectKey;
use crate::meta::{ObjectInfo, ObjectMeta};
use crate::spec::VariantSpec;
use crate::storage::{CachedVariant, Opened, Storage};
use crate::sweep::VariantInventory;

/// A store whose writes also write the files index (`docs/object-storage.md`
/// D39). The generated plugin wraps each store, default and named, with its
/// store name, so the routes, the tokens, the thumbnails and application
/// code keep `Arc<dyn Storage>` and every write passes one place.
///
/// * `put` and `put_at` store the object, read its `meta`, then record a
///   row with what the object holds: the size, the sniffed type, the first
///   upload's filename, and [`ObjectInfo::owner`]. A second put of the same
///   bytes keeps the first row, as the store keeps the first metadata.
/// * `delete` deletes the object and its variants, then the row.
/// * Variants have no row: a variant is derived and dies with its object.
/// * Reads pass through: the download route never reads the index (D38).
///
/// A failed index write fails the call with [`StorageError::Backend`] and
/// a `help:` line (D41). The object stays: an upload the tab cannot see is
/// a silent gap for moderation, and the reconcile adds the row later.
#[derive(Clone, Debug)]
pub struct Indexed<S> {
    inner: S,
    store: String,
    index: FileIndex,
}

impl<S: Storage> Indexed<S> {
    /// `inner`, with its writes recorded in `index` under the store name
    /// `store`: `default` for the default store
    /// ([`DEFAULT_STORE`](crate::index::DEFAULT_STORE)), else the named
    /// store's name.
    pub fn new(inner: S, store: impl Into<String>, index: FileIndex) -> Self {
        Indexed {
            inner,
            store: store.into(),
            index,
        }
    }

    /// The store below.
    pub fn inner(&self) -> &S {
        &self.inner
    }

    /// The store name its rows carry.
    pub fn store(&self) -> &str {
        &self.store
    }

    /// The index it writes.
    pub fn index(&self) -> &FileIndex {
        &self.index
    }

    async fn record(&self, key: &ObjectKey, about: &ObjectInfo) -> Result<(), StorageError> {
        let unrecorded = |e: StorageError| {
            StorageError::backend(format!(
                "the file is stored, and the files index did not record it: {e}\n\
                 help: once the database answers, run `cargo run -- storage-reconcile --store {} \
                 --apply` to add its row",
                self.store
            ))
        };
        let meta = self.inner.meta(key).await.map_err(unrecorded)?;
        self.index
            .record(&self.store, &meta, about.owner.as_deref(), false)
            .await
            .map(drop)
            .map_err(unrecorded)
    }
}

#[async_trait]
impl<S: Storage> Storage for Indexed<S> {
    async fn put(&self, content: &[u8], about: &ObjectInfo) -> Result<ObjectKey, StorageError> {
        let key = self.inner.put(content, about).await?;
        self.record(&key, about).await?;
        Ok(key)
    }

    async fn put_at(
        &self,
        key: &ObjectKey,
        content: &[u8],
        about: &ObjectInfo,
    ) -> Result<(), StorageError> {
        self.inner.put_at(key, content, about).await?;
        self.record(key, about).await
    }

    async fn get(&self, key: &ObjectKey) -> Result<Vec<u8>, StorageError> {
        self.inner.get(key).await
    }

    async fn meta(&self, key: &ObjectKey) -> Result<ObjectMeta, StorageError> {
        self.inner.meta(key).await
    }

    async fn exists(&self, key: &ObjectKey) -> Result<bool, StorageError> {
        self.inner.exists(key).await
    }

    /// The object and its variants first, then the row. A row whose delete
    /// fails stays: a second delete (idempotent) or `--prune` takes it.
    async fn delete(&self, key: &ObjectKey) -> Result<(), StorageError> {
        self.inner.delete(key).await?;
        self.index
            .forget(&self.store, key)
            .await
            .map(drop)
            .map_err(|e| {
                StorageError::backend(format!(
                    "the file is deleted, and its row in the files index stays: {e}\n\
                     help: delete it again, or run `cargo run -- storage-reconcile --store {} \
                     --prune`",
                    self.store
                ))
            })
    }

    async fn get_variant(
        &self,
        key: &ObjectKey,
        spec: VariantSpec,
    ) -> Result<Option<Vec<u8>>, StorageError> {
        self.inner.get_variant(key, spec).await
    }

    async fn put_variant(
        &self,
        key: &ObjectKey,
        spec: VariantSpec,
        content: &[u8],
    ) -> Result<(), StorageError> {
        self.inner.put_variant(key, spec, content).await
    }

    async fn get_range(&self, key: &ObjectKey, range: ByteRange) -> Result<Vec<u8>, StorageError> {
        self.inner.get_range(key, range).await
    }

    async fn signed_url(
        &self,
        key: &ObjectKey,
        ttl: Duration,
    ) -> Result<Option<String>, StorageError> {
        self.inner.signed_url(key, ttl).await
    }

    fn can_sign(&self) -> bool {
        self.inner.can_sign()
    }

    async fn signing_origin(&self) -> Result<Option<String>, StorageError> {
        self.inner.signing_origin().await
    }

    /// The object, then its row, as `put` (D86): the row is written from
    /// `meta` once the stream has ended.
    async fn put_stream(
        &self,
        body: ByteStream,
        about: &ObjectInfo,
        max_bytes: u64,
    ) -> Result<ObjectKey, StorageError> {
        let key = self.inner.put_stream(body, about, max_bytes).await?;
        self.record(&key, about).await?;
        Ok(key)
    }

    async fn put_stream_at(
        &self,
        key: &ObjectKey,
        body: ByteStream,
        about: &ObjectInfo,
        max_bytes: u64,
    ) -> Result<(), StorageError> {
        self.inner
            .put_stream_at(key, body, about, max_bytes)
            .await?;
        self.record(key, about).await
    }

    async fn open(
        &self,
        key: &ObjectKey,
        range: Option<ByteRange>,
    ) -> Result<Opened, StorageError> {
        self.inner.open(key, range).await
    }

    fn streams(&self) -> bool {
        self.inner.streams()
    }

    /// Variants have no row, so these go to the store alone.
    async fn variants(&self, key: &ObjectKey) -> Result<Vec<CachedVariant>, StorageError> {
        self.inner.variants(key).await
    }

    async fn drop_variants(
        &self,
        key: &ObjectKey,
        keep: &(dyn for<'n> Fn(&'n str) -> bool + Sync),
    ) -> Result<u64, StorageError> {
        self.inner.drop_variants(key, keep).await
    }

    fn variant_inventory(&self) -> Option<VariantInventory> {
        self.inner.variant_inventory()
    }
}
