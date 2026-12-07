//! [`Storage`] over any [`Bucket`]: the content-addressed rules, once.
//!
//! A cloud backend implements [`Bucket`], which knows nothing about
//! addresses, sniffing or variants. [`ObjectStorage`] adds them, with
//! [`LocalDisk`](crate::LocalDisk)'s layout:
//!
//! ```text
//! objects/ab/cd/<hex>             the bytes; media type and filename as metadata
//! variants/ab/cd/<hex>/<cache name>  a derived image (`VariantSpec::cache_name`)
//! ```
//!
//! * **The address.** SHA-256, or HMAC-SHA256 under the deployment's
//!   [`HashKey`], exactly as `LocalDisk` computes it.
//! * **The first upload owns the metadata.** A put that finds the object
//!   there does nothing, and the write itself is create-only
//!   ([`PutOptions::create_only`]), so two instances storing one file at once
//!   cannot let the second rewrite the first's media type.
//! * **The media type comes from the bytes**, through
//!   [`ContentType::resolve`], as on every backend.
//! * **A delete takes the variants first**, listed under the object's
//!   prefix: a thumbnail of a deleted document is still the document. A
//!   variant written while the delete ran is taken back, as `LocalDisk` and
//!   the Postgres foreign key do.
//! * **A size limit**, [`DEFAULT_MAX_OBJECT_BYTES`] unless set, checked
//!   before a byte leaves the process.
//! * **A non-image is an attachment wherever it is read.** A put of
//!   anything that is not a sniffed image stores `Content-Disposition:
//!   attachment` on the object, and every signed URL carries the rule of
//!   [`SignedGet::for_object`] (`docs/object-storage.md` D29, D31). Objects
//!   stored before keep no stored disposition; the signed override still
//!   covers them.
//!
//! * **A stream stays a stream** (`docs/object-storage.md` D73 to D75).
//!   [`Storage::put_stream`] holds the first 512 bytes to fix the type,
//!   then streams the rest to `incoming/<seconds>-<random>` while it
//!   hashes it, copies that create-only to the address, and deletes the
//!   staging object. [`Storage::put_stream_at`] streams straight to its
//!   address. [`Storage::open`] is one `get`.
//!
//! The filename is stored as the metadata entry `filename`. On a disk that
//! is the `filename:` line `LocalDisk` writes, so the two read each other's
//! objects.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;

use crate::bucket::{
    next, Body, Bucket, ByteRange, ByteStream, ObjectHead, ObjectPath, PutOptions, SignedGet,
    SignedMethod,
};
use crate::error::StorageError;
use crate::key::{HashKey, Hasher, ObjectKey};
use crate::local::temp_name;
use crate::meta::{attachment, ContentType, Filename, ObjectInfo, ObjectMeta, SNIFF_BYTES};
use crate::spec::VariantSpec;
use crate::storage::{CachedVariant, Opened, Storage};
use crate::sweep::VariantInventory;

/// The largest object a new [`ObjectStorage`] stores: sixty-four mebibytes.
///
/// `put` and `get` hand the whole object over as a slice, so this is memory
/// at both ends of every concurrent request. Raise it with
/// [`ObjectStorage::with_max_object_bytes`] for objects that go through
/// [`Storage::put_stream`] and [`Storage::open`], which hold a bounded
/// amount whatever the size.
pub const DEFAULT_MAX_OBJECT_BYTES: u64 = 64 * 1024 * 1024;

/// The metadata key that holds the original name.
pub(crate) const FILENAME: &str = "filename";

/// [`Storage`] on a [`Bucket`]. Cheap to clone: a clone is the same store.
#[derive(Clone)]
pub struct ObjectStorage {
    bucket: Arc<dyn Bucket>,
    hash_key: Option<HashKey>,
    max_object_bytes: u64,
}

impl ObjectStorage {
    /// A store on `bucket`, with plain SHA-256 addresses and the default
    /// limit.
    pub fn new(bucket: Arc<dyn Bucket>) -> Self {
        Self {
            bucket,
            hash_key: None,
            max_object_bytes: DEFAULT_MAX_OBJECT_BYTES,
        }
    }

    /// Addresses objects with HMAC-SHA256 under `key`, as
    /// [`LocalDisk::with_hash_key`](crate::LocalDisk::with_hash_key) does.
    #[must_use]
    pub fn with_hash_key(mut self, key: HashKey) -> Self {
        self.hash_key = Some(key);
        self
    }

    /// Stores objects of at most `limit` bytes, and never more than
    /// [`MAX_STREAM_BYTES`](crate::MAX_STREAM_BYTES), 5 GiB: a larger limit
    /// is held at it (D87). A stream with a content address is published
    /// by a copy, and S3 copies at most 5 GiB.
    #[must_use]
    pub fn with_max_object_bytes(mut self, limit: u64) -> Self {
        self.max_object_bytes = limit.min(crate::storage::MAX_STREAM_BYTES);
        self
    }

    /// The bucket below.
    pub fn bucket(&self) -> &Arc<dyn Bucket> {
        &self.bucket
    }

    /// The address these bytes get in this store, without storing them.
    pub fn address_of(&self, content: &[u8]) -> ObjectKey {
        match &self.hash_key {
            Some(key) => ObjectKey::keyed(key, content),
            None => ObjectKey::of(content),
        }
    }

    /// The start-time check of the bucket below. See [`Bucket::probe`].
    ///
    /// # Errors
    /// What the bucket answered, with a `help:` line.
    pub async fn probe(&self) -> Result<(), StorageError> {
        self.bucket.probe().await
    }
}

/// `objects/ab/cd/<hex>`.
pub(crate) fn object_path(key: &ObjectKey) -> ObjectPath {
    let hex = key.to_hex();
    ObjectPath::parse(&format!("objects/{}/{}/{hex}", &hex[0..2], &hex[2..4]))
        .expect("hex is a valid path")
}

/// `variants/ab/cd/<hex>/`, the prefix of every variant of one object.
fn variant_prefix(key: &ObjectKey) -> String {
    let hex = key.to_hex();
    format!("variants/{}/{}/{hex}/", &hex[0..2], &hex[2..4])
}

fn variant_path(key: &ObjectKey, spec: VariantSpec) -> ObjectPath {
    ObjectPath::parse(&format!("{}{}", variant_prefix(key), spec.cache_name()))
        .expect("hex and a variant spec are a valid path")
}

/// Where a streamed put with a content address goes first:
/// `incoming/<unix seconds>-<random hex>`. The time gives a sweep the age
/// with no change to [`Listed`](crate::bucket::Listed) (D78).
pub const STAGING_PREFIX: &str = "incoming/";

fn staging_path() -> Result<ObjectPath, StorageError> {
    ObjectPath::parse(&format!("{STAGING_PREFIX}{}-{}", unix_now(), temp_name()?))
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// How old a staging object must be before a sweep takes it: one day
/// (D78). A put in flight is far younger: an upload takes at most
/// `[storage_routes] upload_timeout`, one hour by default.
pub const STAGING_STALE: Duration = Duration::from_secs(24 * 3600);

/// What [`sweep_staging`] found, and what it deleted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StagingSweep {
    /// Staging objects older than the age asked.
    pub stale: u64,
    /// Of those, the ones deleted.
    pub deleted: u64,
}

/// The staging objects under [`STAGING_PREFIX`] older than `older_than`,
/// by the time in their name, and with `delete`, deleted (D78).
///
/// A staging object stays only when a process stopped between the upload
/// and the publish, or between the publish and the delete: every failure
/// the process sees deletes its own. So an old one has no owner. A name
/// with no time in it is not this crate's, and stays. `storage-reconcile`
/// calls it; the bucket's own lifecycle rule is the other backstop, and
/// the only one for parts of an upload that never completed.
///
/// # Errors
/// What the bucket answered to the listing. A delete that fails is not
/// counted, and the sweep goes on.
pub async fn sweep_staging(
    bucket: &dyn Bucket,
    older_than: Duration,
    delete: bool,
) -> Result<StagingSweep, StorageError> {
    let now = unix_now();
    let mut sweep = StagingSweep::default();
    for listed in bucket.list(STAGING_PREFIX).await? {
        let Some(name) = listed.path.as_str().strip_prefix(STAGING_PREFIX) else {
            continue;
        };
        let Some(at) = name
            .split_once('-')
            .and_then(|(secs, _)| secs.parse::<u64>().ok())
        else {
            continue;
        };
        if now.saturating_sub(at) < older_than.as_secs() {
            continue;
        }
        sweep.stale += 1;
        if delete && bucket.delete(&listed.path).await.is_ok() {
            sweep.deleted += 1;
        }
    }
    Ok(sweep)
}

impl ObjectStorage {
    async fn delete_variants(&self, key: &ObjectKey) -> Result<(), StorageError> {
        for listed in self.bucket.list(&variant_prefix(key)).await? {
            self.bucket.delete(&listed.path).await?;
        }
        Ok(())
    }

    /// What `put` stores beside the bytes, from the first bytes: the type
    /// they sniff as, the filename, the disposition (D31, D75).
    fn put_options(&self, head: &[u8], about: &ObjectInfo, max_bytes: u64) -> PutOptions {
        let content_type = ContentType::resolve(head, about.declared_type.as_ref());
        let mut options = PutOptions::new()
            .with_content_type(content_type.as_str())
            .with_max_bytes(max_bytes);
        if let Some(name) = &about.filename {
            options = options.with_metadata(FILENAME, name.as_str());
        }
        if !content_type.is_safe_to_inline() {
            options = options.with_content_disposition(attachment(about.filename.as_ref()));
        }
        options
    }

    /// Copies a staged upload to its address, create-only, unless the
    /// address holds it already. `Exists` is success: the first upload won,
    /// and its bytes are these bytes.
    async fn promote(&self, staging: &ObjectPath, key: &ObjectKey) -> Result<(), StorageError> {
        let path = object_path(key);
        match self.bucket.head(&path).await {
            Ok(_) => return Ok(()),
            Err(StorageError::NotFound) => {}
            Err(e) => return Err(e),
        }
        match self.bucket.copy(staging, &path, true).await {
            Ok(()) | Err(StorageError::Exists) => Ok(()),
            Err(e) => Err(e),
        }
    }
}

fn meta_of(key: &ObjectKey, head: &ObjectHead) -> ObjectMeta {
    ObjectMeta {
        key: *key,
        size: head.size,
        content_type: head
            .content_type
            .as_deref()
            .and_then(ContentType::parse)
            .unwrap_or_else(ContentType::octet_stream),
        filename: head
            .metadata
            .get(FILENAME)
            .and_then(|name| Filename::sanitise(name)),
    }
}

/// Reads the first `want` bytes of a stream, or all of it when it is
/// shorter, and answers them with the rest of the stream. Counts against
/// `limit` as it reads.
async fn peek(
    mut body: ByteStream,
    want: usize,
    limit: u64,
) -> Result<(Bytes, ByteStream), StorageError> {
    let mut head = Vec::new();
    while head.len() < want {
        match next(&mut body).await {
            None => break,
            Some(chunk) => {
                let chunk = chunk?;
                let size = head.len() as u64 + chunk.len() as u64;
                if size > limit {
                    return Err(StorageError::TooLarge { size, limit });
                }
                head.extend_from_slice(&chunk);
            }
        }
    }
    Ok((Bytes::from(head), body))
}

/// The peeked bytes, then the rest, each chunk fed to the hasher (when
/// there is one) on its way to the bucket.
struct Hashing {
    head: Option<Bytes>,
    rest: ByteStream,
    hasher: Option<Arc<Mutex<Hasher>>>,
}

impl futures_core::Stream for Hashing {
    type Item = Result<Bytes, StorageError>;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        let chunk = match self.head.take() {
            Some(head) => Some(Ok(head)),
            None => match self.rest.as_mut().poll_next(cx) {
                std::task::Poll::Pending => return std::task::Poll::Pending,
                std::task::Poll::Ready(chunk) => chunk,
            },
        };
        if let (Some(Ok(bytes)), Some(hasher)) = (&chunk, &self.hasher) {
            hasher
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .update(bytes);
        }
        std::task::Poll::Ready(chunk)
    }
}

/// The peeked bytes, then the rest, fed to `hasher` when there is one.
fn rejoin(head: Bytes, rest: ByteStream, hasher: Option<Arc<Mutex<Hasher>>>) -> ByteStream {
    Box::pin(Hashing {
        head: Some(head),
        rest,
        hasher,
    })
}

/// Deletes a staging object when it drops armed: a put whose future was
/// dropped between the upload and the promote leaves nothing in
/// `incoming/` (D78). Spawned on the current runtime; with none, the
/// sweep takes it.
struct Staged {
    bucket: Arc<dyn Bucket>,
    path: Option<ObjectPath>,
}

impl Staged {
    /// Deletes it now, and disarms the guard.
    async fn delete(mut self) -> Result<(), StorageError> {
        match self.path.take() {
            Some(path) => self.bucket.delete(&path).await,
            None => Ok(()),
        }
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        let Some(path) = self.path.take() else {
            return;
        };
        #[cfg(feature = "runtime")]
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let bucket = self.bucket.clone();
            runtime.spawn(async move {
                let _ = bucket.delete(&path).await;
            });
        }
        #[cfg(not(feature = "runtime"))]
        let _ = path;
    }
}

#[async_trait]
impl Storage for ObjectStorage {
    async fn put(&self, content: &[u8], about: &ObjectInfo) -> Result<ObjectKey, StorageError> {
        let key = self.address_of(content);
        self.put_at(&key, content, about).await?;
        Ok(key)
    }

    async fn put_at(
        &self,
        key: &ObjectKey,
        content: &[u8],
        about: &ObjectInfo,
    ) -> Result<(), StorageError> {
        let size = content.len() as u64;
        if size > self.max_object_bytes {
            return Err(StorageError::TooLarge {
                size,
                limit: self.max_object_bytes,
            });
        }
        let path = object_path(key);
        // Already there: same address, same bytes, and the first upload's
        // metadata. A `head` is cheaper than sending the bytes to be refused.
        match self.bucket.head(&path).await {
            Ok(_) => return Ok(()),
            Err(StorageError::NotFound) => {}
            Err(e) => return Err(e),
        }
        // D31: any URL that reaches the object, signed with overrides or
        // not, saves it rather than renders it.
        let options = self
            .put_options(content, about, self.max_object_bytes)
            .create_only();
        match self.bucket.put(&path, content.into(), options).await {
            Ok(_) | Err(StorageError::Exists) => Ok(()),
            Err(e) => Err(e),
        }
    }

    async fn get(&self, key: &ObjectKey) -> Result<Vec<u8>, StorageError> {
        self.bucket
            .get(&object_path(key), None)
            .await?
            .bytes()
            .await
    }

    async fn get_range(&self, key: &ObjectKey, range: ByteRange) -> Result<Vec<u8>, StorageError> {
        self.bucket
            .get(&object_path(key), Some(range))
            .await?
            .bytes()
            .await
    }

    async fn meta(&self, key: &ObjectKey) -> Result<ObjectMeta, StorageError> {
        let head = self.bucket.head(&object_path(key)).await?;
        Ok(meta_of(key, &head))
    }

    async fn exists(&self, key: &ObjectKey) -> Result<bool, StorageError> {
        match self.bucket.head(&object_path(key)).await {
            Ok(_) => Ok(true),
            Err(StorageError::NotFound) => Ok(false),
            Err(e) => Err(e),
        }
    }

    async fn delete(&self, key: &ObjectKey) -> Result<(), StorageError> {
        // Variants first; see the module documentation.
        self.delete_variants(key).await?;
        self.bucket.delete(&object_path(key)).await
    }

    async fn get_variant(
        &self,
        key: &ObjectKey,
        spec: VariantSpec,
    ) -> Result<Option<Vec<u8>>, StorageError> {
        match self.bucket.get(&variant_path(key, spec), None).await {
            Ok(object) => Ok(Some(object.bytes().await?)),
            Err(StorageError::NotFound) => Ok(None),
            Err(e) => Err(e),
        }
    }

    async fn put_variant(
        &self,
        key: &ObjectKey,
        spec: VariantSpec,
        content: &[u8],
    ) -> Result<(), StorageError> {
        // A variant of an object that is gone is the object again.
        if !self.exists(key).await? {
            return Err(StorageError::NotFound);
        }
        let options = match ContentType::sniff(content) {
            Some(ct) => PutOptions::new().with_content_type(ct.as_str()),
            None => PutOptions::new(),
        };
        self.bucket
            .put(&variant_path(key, spec), content.into(), options)
            .await?;
        // A delete that ran during the write removed the variants before
        // this one landed. Look again, and take it back.
        if !self.exists(key).await? {
            self.delete_variants(key).await?;
            return Err(StorageError::NotFound);
        }
        Ok(())
    }

    /// One listing of `variants/ab/cd/<hex>/`, which gives each size.
    async fn variants(&self, key: &ObjectKey) -> Result<Vec<CachedVariant>, StorageError> {
        let prefix = variant_prefix(key);
        let mut out: Vec<CachedVariant> = self
            .bucket
            .list(&prefix)
            .await?
            .into_iter()
            .filter_map(|listed| {
                let name = listed.path.as_str().strip_prefix(&prefix)?;
                // A deeper path is not a variant of this layout.
                (!name.contains('/')).then(|| CachedVariant {
                    name: name.to_string(),
                    size: listed.size,
                })
            })
            .collect();
        out.sort();
        Ok(out)
    }

    async fn drop_variants(
        &self,
        key: &ObjectKey,
        keep: &(dyn for<'n> Fn(&'n str) -> bool + Sync),
    ) -> Result<u64, StorageError> {
        let prefix = variant_prefix(key);
        let mut dropped = 0;
        for variant in self.variants(key).await? {
            if keep(&variant.name) {
                continue;
            }
            let path = ObjectPath::parse(&format!("{prefix}{}", variant.name))?;
            self.bucket.delete(&path).await?;
            dropped += 1;
        }
        Ok(dropped)
    }

    fn variant_inventory(&self) -> Option<VariantInventory> {
        Some(VariantInventory::bucket(Arc::clone(&self.bucket)))
    }

    async fn signed_url(
        &self,
        key: &ObjectKey,
        ttl: Duration,
    ) -> Result<Option<String>, StorageError> {
        if !self.bucket.can_sign() {
            return Ok(None);
        }
        // The rule needs the type and the name: one `head`. The type is
        // the one `put` sniffed and stored.
        let meta = self.meta(key).await?;
        let overrides = SignedGet::for_object(&meta.content_type, meta.filename.as_ref());
        self.bucket
            .signed_url(SignedMethod::Get, &object_path(key), ttl, &overrides)
            .await
    }

    fn can_sign(&self) -> bool {
        self.bucket.can_sign()
    }

    /// Staging, then a copy (D73): the stream goes up to
    /// `incoming/<seconds>-<random>` while it is hashed, then is copied
    /// create-only to its address and the staging object deleted. The
    /// type is fixed from the first 512 bytes before the first request
    /// (D75).
    async fn put_stream(
        &self,
        body: ByteStream,
        about: &ObjectInfo,
        max_bytes: u64,
    ) -> Result<ObjectKey, StorageError> {
        let limit = max_bytes.min(self.max_object_bytes);
        let (head, rest) = peek(body, SNIFF_BYTES, limit).await?;
        let options = self.put_options(&head, about, limit);
        let hasher = Arc::new(Mutex::new(Hasher::new(self.hash_key.as_ref())));
        let staging = staging_path()?;
        let stream = rejoin(head, rest, Some(hasher.clone()));
        // A failed put leaves nothing at the staging path: the bucket
        // removes its temporary file or aborts its upload.
        self.bucket
            .put(&staging, Body::Stream(stream), options)
            .await?;
        let staged = Staged {
            bucket: self.bucket.clone(),
            path: Some(staging.clone()),
        };
        let key = hasher
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .finish();
        let promoted = self.promote(&staging, &key).await;
        let deleted = staged.delete().await;
        promoted?;
        // The object is published. A staging object the delete missed is
        // the sweep's (`storage-reconcile`).
        let _ = deleted;
        Ok(key)
    }

    /// Straight to `objects/<key>`, create-only: the caller named the
    /// address, so nothing is staged. A no-op when the address is taken,
    /// before a byte is read.
    async fn put_stream_at(
        &self,
        key: &ObjectKey,
        body: ByteStream,
        about: &ObjectInfo,
        max_bytes: u64,
    ) -> Result<(), StorageError> {
        let path = object_path(key);
        match self.bucket.head(&path).await {
            Ok(_) => return Ok(()),
            Err(StorageError::NotFound) => {}
            Err(e) => return Err(e),
        }
        let limit = max_bytes.min(self.max_object_bytes);
        let (head, rest) = peek(body, SNIFF_BYTES, limit).await?;
        let options = self.put_options(&head, about, limit).create_only();
        match self
            .bucket
            .put(&path, Body::Stream(rejoin(head, rest, None)), options)
            .await
        {
            Ok(_) | Err(StorageError::Exists) => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// One `get`: the head and the body in one request on a cloud.
    async fn open(
        &self,
        key: &ObjectKey,
        range: Option<ByteRange>,
    ) -> Result<Opened, StorageError> {
        let got = self.bucket.get(&object_path(key), range).await?;
        Ok(Opened {
            meta: meta_of(key, &got.head),
            range: got.range,
            body: got.body,
        })
    }

    fn streams(&self) -> bool {
        true
    }

    async fn signing_origin(&self) -> Result<Option<String>, StorageError> {
        // An address nothing is stored at: signing needs no object. The
        // attachment overrides go in, so a signer that cannot sign them
        // fails here and not at the first download.
        let probe = object_path(&ObjectKey::of(b"brocanth.signing-probe"));
        let overrides = SignedGet::for_object(&ContentType::octet_stream(), None);
        let url = self
            .bucket
            .signed_url(
                SignedMethod::Get,
                &probe,
                Duration::from_secs(60),
                &overrides,
            )
            .await?;
        Ok(url.as_deref().and_then(origin_of))
    }
}

/// `scheme://host[:port]` of a URL, or `None` when it is not one.
pub(crate) fn origin_of(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    // A signed URL holds no user, but an origin never does.
    let host = authority.rsplit('@').next()?;
    (!scheme.is_empty() && !host.is_empty()).then(|| {
        format!(
            "{}://{}",
            scheme.to_ascii_lowercase(),
            host.to_ascii_lowercase()
        )
    })
}

#[cfg(test)]
mod tests {
    use super::origin_of;

    /// One ceiling on every store (D87): a larger limit is held at 5 GiB.
    #[test]
    fn the_object_limit_is_held_at_5_gib() {
        let dir = tempfile::tempdir().unwrap();
        let bucket = std::sync::Arc::new(crate::FsBucket::open(dir.path()).unwrap());
        let store = super::ObjectStorage::new(bucket);
        let held = store.clone().with_max_object_bytes(u64::MAX);
        assert_eq!(held.max_object_bytes, crate::MAX_STREAM_BYTES);
        let lower = store.with_max_object_bytes(1024);
        assert_eq!(lower.max_object_bytes, 1024);
    }

    #[test]
    fn the_origin_is_the_scheme_and_the_authority() {
        assert_eq!(
            origin_of("https://b.s3.eu-west-1.amazonaws.com/objects/ab?X-Amz-Signature=1")
                .as_deref(),
            Some("https://b.s3.eu-west-1.amazonaws.com")
        );
        assert_eq!(
            origin_of("http://LOCALHOST:9000/bucket/objects/ab").as_deref(),
            Some("http://localhost:9000")
        );
        assert_eq!(origin_of("not a url"), None);
        assert_eq!(origin_of("https:///path"), None);
    }
}
