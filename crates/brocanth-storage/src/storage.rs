//! The storage contract, which is the whole public surface of this crate.
//!
//! §8 of the plan says a capability is a crate, the core depends on none of
//! them, and a plugin that needs another depends on it in the open. So there is
//! one trait here, [`LocalDisk`] implements it, and everything above — an
//! upload route, a download route, an admin screen — talks to the trait.
//!
//! # Object stores sit below the trait
//!
//! S3 and Google Cloud Storage arrived as the trait promised: nothing above
//! it changed. They implement the raw [`Bucket`](crate::bucket::Bucket)
//! contract, and [`ObjectStorage`](crate::ObjectStorage) turns any bucket
//! into a `Storage`, so the address, dedupe and variant rules below exist
//! once (`docs/object-storage.md`, ADR 13). The trait was shaped for it:
//!
//! * Every method is `&self`, so an implementation holds a client and a pool.
//! * Nothing returns a `Path`, a `File` or anything else only a filesystem
//!   has.
//! * `delete` is idempotent, which a remote store gives for free and a local
//!   one has to be told.
//! * Derived variants are stored through the trait
//!   ([`Storage::put_variant`]), so the cache lives wherever the objects do
//!   rather than on a disk the next instance does not have.
//!
//! # Object safety
//!
//! [`Storage`] is object-safe: no generic method, no `Self` in a return
//! position, and `async_trait` boxes the futures. `Arc<dyn Storage>` is the
//! expected way to hold one, and
//! `variants::derive_variant` takes `&dyn Storage` to prove it — that
//! function is behind the `variants` feature, which is why this paragraph
//! does not link to it.
//!
//! # Streams
//!
//! [`Storage::put_stream`], [`Storage::put_stream_at`] and [`Storage::open`]
//! move an object as a [`ByteStream`], with the rules of `put` and `get`:
//! the sniffed type, the first upload's metadata, dedupe. Each has a default
//! that buffers, so every backend and every test double keeps compiling. A
//! backend that streams overrides them and answers `true` from
//! [`Storage::streams`]. A wrapper forwards all four, or it buffers in
//! silence (`docs/object-storage.md` §13, D71, D72). The buffered methods
//! stay, for small objects. A range read is [`Storage::get_range`], or
//! `open` with a range.
//!
//! # What this trait does not do, and why
//!
//! * **No listing.** An enumeration endpoint over a content-addressed store is
//!   an enumeration endpoint over everything anybody uploaded. The application
//!   lists its own records; this crate does not know which rows exist.
//! * **No copy or rename.** Under content addressing a copy is the same
//!   address and a rename is a metadata edit on a record.
//!
//! [`LocalDisk`]: crate::local::LocalDisk

use async_trait::async_trait;

use std::time::Duration;

/// The largest object a stream may carry, on every backend: 5 GiB
/// (`docs/object-storage.md` D87).
///
/// S3 copies at most 5 GiB in one `CopyObject`, and a streamed put with a
/// content address is published by a copy (D73). One ceiling for every
/// store keeps a swap of store from changing what fits.
/// [`ObjectStorage::with_max_object_bytes`](crate::ObjectStorage::with_max_object_bytes)
/// holds its limit at it, and the upload route refuses a `max_bytes`
/// above it.
pub const MAX_STREAM_BYTES: u64 = 5 * 1024 * 1024 * 1024;

use crate::bucket::{next, once, ByteRange, ByteStream};
use crate::error::StorageError;
use crate::key::ObjectKey;
use crate::meta::{ObjectInfo, ObjectMeta};
use crate::spec::VariantSpec;
use crate::sweep::VariantInventory;

/// What [`Storage::open`] answers: the object's metadata, the bytes the
/// body covers, and the body.
pub struct Opened {
    /// The object. Its size is the whole object's, whatever the range.
    pub meta: ObjectMeta,
    /// The bytes the body covers, as `start..end`: the whole object, or the
    /// range asked for, cut at the end.
    pub range: std::ops::Range<u64>,
    /// The chunks.
    pub body: ByteStream,
}

impl std::fmt::Debug for Opened {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Opened")
            .field("meta", &self.meta)
            .field("range", &self.range)
            .finish_non_exhaustive()
    }
}

/// Reads a whole stream into memory, at most `max_bytes` of it. The chunk
/// that passes the limit stops the read with [`StorageError::TooLarge`],
/// and the rest of the stream is never read.
///
/// # Errors
/// [`StorageError::TooLarge`], or what the stream failed with.
pub async fn collect(mut body: ByteStream, max_bytes: u64) -> Result<Vec<u8>, StorageError> {
    let mut out = Vec::new();
    while let Some(chunk) = next(&mut body).await {
        let chunk = chunk?;
        let size = out.len() as u64 + chunk.len() as u64;
        if size > max_bytes {
            return Err(StorageError::TooLarge {
                size,
                limit: max_bytes,
            });
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

/// Everything the rest of the system needs from storage.
///
/// Implementations must be safe to call concurrently; every method takes
/// `&self` for the same reason a connection pool does.
#[async_trait]
pub trait Storage: Send + Sync + 'static {
    /// Stores the bytes at the address the backend computes for them, and
    /// answers that address.
    ///
    /// # What a second put of the same bytes does
    ///
    /// Nothing, and it answers the same address. That is the whole of dedupe,
    /// and it also makes `put` idempotent under a retry and safe under two
    /// concurrent uploads of one file.
    ///
    /// It also means **the stored metadata belongs to the first upload, not
    /// the latest.** That is deliberate: if the second uploader could rewrite
    /// the media type, then uploading a copy of a file somebody else already
    /// stored would let an attacker change what that person's file is served
    /// as. Stored XSS for the price of a duplicate upload. The filename a
    /// *record* should display belongs on the record.
    ///
    /// # What it believes about [`ObjectInfo`]
    ///
    /// The media type is taken from the content when the content is a
    /// recognisable image, and from `declared_type` only when it is not. A
    /// client that labels a PNG `text/html` is labelling the response it wants
    /// the origin to serve back to the next visitor. Where neither answers,
    /// the type is `application/octet-stream`.
    ///
    /// # Errors
    /// [`StorageError::Backend`] when the backend could not store the bytes.
    async fn put(&self, content: &[u8], about: &ObjectInfo) -> Result<ObjectKey, StorageError>;

    /// Stores the bytes at an address the *caller* chose — in practice
    /// [`ObjectKey::random`], when dedupe is the wrong behaviour.
    ///
    /// Also a no-op when something is already stored there, for the reason
    /// above. Replacing the content under an existing address is not
    /// expressible: `delete` then `put_at`.
    ///
    /// # Errors
    /// [`StorageError::Backend`] when the backend could not store the bytes.
    async fn put_at(
        &self,
        key: &ObjectKey,
        content: &[u8],
        about: &ObjectInfo,
    ) -> Result<(), StorageError>;

    /// Reads an object whole.
    ///
    /// # Errors
    /// [`StorageError::NotFound`] when nothing is stored there.
    async fn get(&self, key: &ObjectKey) -> Result<Vec<u8>, StorageError>;

    /// The size, media type and original filename, without reading the
    /// content.
    ///
    /// This is what a `HEAD` answers and what a `GET` needs before it starts
    /// writing a body.
    ///
    /// # Errors
    /// [`StorageError::NotFound`] when nothing is stored there.
    async fn meta(&self, key: &ObjectKey) -> Result<ObjectMeta, StorageError>;

    /// Whether anything is stored there.
    ///
    /// Treat the answer as privileged. Under plain content addressing this is
    /// an oracle: anybody holding a file can compute its address and learn
    /// whether somebody uploaded it. Keyed addressing
    /// ([`ObjectKey::keyed`]) closes that, and until it is turned on an
    /// unauthenticated route must not expose this.
    ///
    /// # Errors
    /// [`StorageError::Backend`] when the backend could not answer.
    async fn exists(&self, key: &ObjectKey) -> Result<bool, StorageError>;

    /// Removes an object and every variant derived from it.
    ///
    /// **This removes the bytes that every holder of the address shares.**
    /// Content addressing deduplicates, this crate has no database, and
    /// therefore it cannot count references. An application that attaches one
    /// upload to two records either counts them itself or stores with
    /// [`ObjectKey::random`], where the addresses differ and so does the
    /// deletion.
    ///
    /// Idempotent: deleting what is not there succeeds. A delete that is
    /// retried after a timeout must not fail the second time.
    ///
    /// # Errors
    /// [`StorageError::Backend`] when the backend could not remove it.
    async fn delete(&self, key: &ObjectKey) -> Result<(), StorageError>;

    /// Reads a cached derived variant, or `None` if it has not been computed.
    ///
    /// A miss is ordinary control flow, not an error, which is why this one
    /// answers `Option` where [`Storage::get`] answers
    /// [`StorageError::NotFound`].
    ///
    /// Present with the `variants` feature off, and that is on purpose: moving
    /// derived bytes needs no codec, so a build with no image library can
    /// still serve a variant another process computed.
    ///
    /// # Errors
    /// [`StorageError::Backend`] when the backend could not answer.
    async fn get_variant(
        &self,
        key: &ObjectKey,
        spec: VariantSpec,
    ) -> Result<Option<Vec<u8>>, StorageError>;

    /// Caches a derived variant.
    ///
    /// Writing the same variant twice must be safe and must never expose a
    /// half-written one: two requests for an uncached thumbnail arrive
    /// together far more often than not.
    ///
    /// # Errors
    /// [`StorageError::Backend`] when the backend could not store it.
    async fn put_variant(
        &self,
        key: &ObjectKey,
        spec: VariantSpec,
        content: &[u8],
    ) -> Result<(), StorageError>;

    /// Reads the part of an object `range` covers. A range that ends past
    /// the object is cut at its end.
    ///
    /// The default reads the whole object and slices it. A backend that can
    /// read a range on its own overrides it: [`ObjectStorage`] does.
    ///
    /// [`ObjectStorage`]: crate::ObjectStorage
    ///
    /// # Errors
    /// [`StorageError::NotFound`] when nothing is stored there,
    /// [`StorageError::InvalidRange`] when the range starts at or after the
    /// end.
    async fn get_range(&self, key: &ObjectKey, range: ByteRange) -> Result<Vec<u8>, StorageError> {
        range.slice(&self.get(key).await?)
    }

    /// A URL that reads the object for `ttl` with no other credential, or
    /// `None` when this backend cannot sign one. A disk and Postgres cannot;
    /// S3, GCS and Azure can.
    ///
    /// The URL is a bearer credential, like a [`FileToken`]: mint it only
    /// after the policy allowed the read. It reaches the bucket directly, so
    /// the bucket answers it, not the download route. The rule of
    /// [`SignedGet::for_object`] is signed into every URL: a sniffed image
    /// comes back inline as its type, anything else as an attachment of
    /// type `application/octet-stream` (`docs/object-storage.md` D29, D31).
    /// `nosniff` and the sandbox policy cannot travel in a URL; §9.4 of that
    /// document says why the rule covers them.
    ///
    /// [`FileToken`]: crate::FileToken
    /// [`SignedGet::for_object`]: crate::SignedGet::for_object
    ///
    /// # Errors
    /// [`StorageError::NotFound`] when nothing is stored there, and
    /// [`StorageError::Backend`] when the backend can sign and failed to.
    async fn signed_url(
        &self,
        key: &ObjectKey,
        ttl: Duration,
    ) -> Result<Option<String>, StorageError> {
        let _ = (key, ttl);
        Ok(None)
    }

    /// Whether [`Storage::signed_url`] answers a URL, known without a
    /// request. A setting that needs a signed URL reads it at start, so a
    /// disk or Postgres store fails there and not at the first download
    /// (`docs/object-storage.md` D33).
    fn can_sign(&self) -> bool {
        false
    }

    /// Signs one URL for an address nothing is stored at, and answers the
    /// origin it points at: `https://bucket.s3.eu-west-1.amazonaws.com`.
    /// `None` when this backend cannot sign.
    ///
    /// The start check of a redirecting download route calls it: a key
    /// that cannot sign fails there, and the origin is what the
    /// Content-Security-Policy `img-src` must allow (D34).
    ///
    /// # Errors
    /// [`StorageError::Backend`] when the backend can sign and failed to.
    async fn signing_origin(&self) -> Result<Option<String>, StorageError> {
        Ok(None)
    }

    /// Stores a stream at the address its bytes hash to, as
    /// [`Storage::put`] stores bytes: the sniffed type, dedupe, the first
    /// upload's metadata. At most `max_bytes`, and at most the backend's
    /// own limit: past the smaller one, [`StorageError::TooLarge`], and
    /// nothing is stored.
    ///
    /// The type is sniffed from the first 512 bytes (D75).
    ///
    /// The default reads the whole stream into memory, then calls `put`. A
    /// backend that streams overrides it ([`Storage::streams`]).
    ///
    /// # Errors
    /// [`StorageError::TooLarge`], what the stream failed with, or
    /// [`StorageError::Backend`].
    async fn put_stream(
        &self,
        body: ByteStream,
        about: &ObjectInfo,
        max_bytes: u64,
    ) -> Result<ObjectKey, StorageError> {
        let bytes = collect(body, max_bytes).await?;
        self.put(&bytes, about).await
    }

    /// Stores a stream at an address the caller chose, as
    /// [`Storage::put_at`]: a no-op when something is stored there. The
    /// limit is as for [`Storage::put_stream`].
    ///
    /// # Errors
    /// As [`Storage::put_stream`].
    async fn put_stream_at(
        &self,
        key: &ObjectKey,
        body: ByteStream,
        about: &ObjectInfo,
        max_bytes: u64,
    ) -> Result<(), StorageError> {
        let bytes = collect(body, max_bytes).await?;
        self.put_at(key, &bytes, about).await
    }

    /// Opens an object, or the part of it `range` covers, as a stream.
    ///
    /// The default reads the whole object (or the range) into memory and
    /// answers it as one chunk. A backend that streams overrides it and
    /// reads one chunk at a time.
    ///
    /// # Errors
    /// [`StorageError::NotFound`] when nothing is stored there,
    /// [`StorageError::InvalidRange`] when the range starts at or after the
    /// end.
    async fn open(
        &self,
        key: &ObjectKey,
        range: Option<ByteRange>,
    ) -> Result<Opened, StorageError> {
        let meta = self.meta(key).await?;
        let (range, bytes) = match range {
            Some(r) => (r.within(meta.size)?, self.get_range(key, r).await?),
            None => (0..meta.size, self.get(key).await?),
        };
        Ok(Opened {
            meta,
            range,
            body: once(bytes.into()),
        })
    }

    /// Whether [`Storage::put_stream`], [`Storage::put_stream_at`] and
    /// [`Storage::open`] hold a bounded amount in memory, whatever the size
    /// of the object. `false`, the default, means they buffer it whole.
    fn streams(&self) -> bool {
        false
    }

    /// The cached variants of one object: each one's cache name
    /// ([`VariantSpec::cache_name`]) and size, sorted by name. Derived data
    /// only: it never lists objects. An object with no variant, or no
    /// object, answers an empty list (`docs/image-variants.md` D121).
    ///
    /// # Errors
    /// [`StorageError::Unsupported`] from a store that cannot list them
    /// (the default), [`StorageError::Backend`].
    async fn variants(&self, key: &ObjectKey) -> Result<Vec<CachedVariant>, StorageError> {
        let _ = key;
        Err(StorageError::Unsupported("this store cannot list variants"))
    }

    /// Drops each cached variant of one object whose cache name `keep`
    /// refuses, and answers how many it dropped. The object stays. A
    /// variant asked for again renders again.
    ///
    /// # Errors
    /// [`StorageError::Unsupported`] from a store that cannot drop them
    /// (the default), [`StorageError::Backend`].
    async fn drop_variants(
        &self,
        key: &ObjectKey,
        keep: &(dyn for<'n> Fn(&'n str) -> bool + Sync),
    ) -> Result<u64, StorageError> {
        let _ = (key, keep);
        Err(StorageError::Unsupported("this store cannot drop variants"))
    }

    /// Where the variants of every object of this store are listed from:
    /// what `image-sweep` reads (`docs/image-variants.md` D147). `None`, the
    /// default, for a store that cannot list them.
    ///
    /// Server code only. No route lists a store: the inventory names every
    /// object that has a variant.
    fn variant_inventory(&self) -> Option<VariantInventory> {
        None
    }
}

/// One cached variant of an object, as [`Storage::variants`] lists it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[cfg_attr(feature = "admin", derive(serde::Serialize, serde::Deserialize))]
pub struct CachedVariant {
    /// Its cache name: `r2_300x200t_q70.jpeg` ([`VariantSpec::cache_name`]).
    pub name: String,
    /// Its size in bytes.
    pub size: u64,
}

#[async_trait]
impl<T: Storage + ?Sized> Storage for std::sync::Arc<T> {
    async fn put(&self, content: &[u8], about: &ObjectInfo) -> Result<ObjectKey, StorageError> {
        (**self).put(content, about).await
    }

    async fn put_at(
        &self,
        key: &ObjectKey,
        content: &[u8],
        about: &ObjectInfo,
    ) -> Result<(), StorageError> {
        (**self).put_at(key, content, about).await
    }

    async fn get(&self, key: &ObjectKey) -> Result<Vec<u8>, StorageError> {
        (**self).get(key).await
    }

    async fn meta(&self, key: &ObjectKey) -> Result<ObjectMeta, StorageError> {
        (**self).meta(key).await
    }

    async fn exists(&self, key: &ObjectKey) -> Result<bool, StorageError> {
        (**self).exists(key).await
    }

    async fn delete(&self, key: &ObjectKey) -> Result<(), StorageError> {
        (**self).delete(key).await
    }

    async fn get_variant(
        &self,
        key: &ObjectKey,
        spec: VariantSpec,
    ) -> Result<Option<Vec<u8>>, StorageError> {
        (**self).get_variant(key, spec).await
    }

    async fn put_variant(
        &self,
        key: &ObjectKey,
        spec: VariantSpec,
        content: &[u8],
    ) -> Result<(), StorageError> {
        (**self).put_variant(key, spec, content).await
    }

    async fn get_range(&self, key: &ObjectKey, range: ByteRange) -> Result<Vec<u8>, StorageError> {
        (**self).get_range(key, range).await
    }

    async fn signed_url(
        &self,
        key: &ObjectKey,
        ttl: Duration,
    ) -> Result<Option<String>, StorageError> {
        (**self).signed_url(key, ttl).await
    }

    fn can_sign(&self) -> bool {
        (**self).can_sign()
    }

    async fn signing_origin(&self) -> Result<Option<String>, StorageError> {
        (**self).signing_origin().await
    }

    async fn put_stream(
        &self,
        body: ByteStream,
        about: &ObjectInfo,
        max_bytes: u64,
    ) -> Result<ObjectKey, StorageError> {
        (**self).put_stream(body, about, max_bytes).await
    }

    async fn put_stream_at(
        &self,
        key: &ObjectKey,
        body: ByteStream,
        about: &ObjectInfo,
        max_bytes: u64,
    ) -> Result<(), StorageError> {
        (**self).put_stream_at(key, body, about, max_bytes).await
    }

    async fn open(
        &self,
        key: &ObjectKey,
        range: Option<ByteRange>,
    ) -> Result<Opened, StorageError> {
        (**self).open(key, range).await
    }

    fn streams(&self) -> bool {
        (**self).streams()
    }

    async fn variants(&self, key: &ObjectKey) -> Result<Vec<CachedVariant>, StorageError> {
        (**self).variants(key).await
    }

    async fn drop_variants(
        &self,
        key: &ObjectKey,
        keep: &(dyn for<'n> Fn(&'n str) -> bool + Sync),
    ) -> Result<u64, StorageError> {
        (**self).drop_variants(key, keep).await
    }

    fn variant_inventory(&self) -> Option<VariantInventory> {
        (**self).variant_inventory()
    }
}
