//! The one shipped backend: a directory on a disk.
//!
//! # Layout
//!
//! ```text
//! <root>/objects/ab/cd/abcd…               the bytes
//! <root>/objects/ab/cd/abcd….meta          media type and original filename
//! <root>/variants/ab/cd/abcd…/r2_300x200t  a derived image (`VariantSpec::cache_name`)
//! <root>/tmp/<random>                      never served, see below
//! ```
//!
//! Two levels of two hex characters, because a hundred thousand objects in one
//! directory is a directory a human cannot `ls` and some filesystems cannot
//! index. Two levels give 65 536 buckets, which is enough for several million
//! objects at a few dozen entries each.
//!
//! Every path component above is drawn from `0-9a-f` or from
//! [`VariantSpec`]'s canonical spelling. Nothing a client sent appears in any
//! of them. That is the whole traversal defence and it is structural: see
//! [`crate::key`].
//!
//! # Every write is atomic
//!
//! Write to `<root>/tmp/<random>`, `fsync`, then `rename` onto the final path.
//! `rename` within a filesystem is atomic, so a reader sees the whole object
//! or no object, never a prefix — which matters most for a variant, where two
//! requests for an uncached thumbnail routinely arrive together and would
//! otherwise both write the same file while a third reads it. The `fsync` is
//! for the crash case: `rename` makes the name visible, it does not make the
//! content durable, and a power cut between the two leaves a zero-length file
//! under a content address, which is the one corruption content addressing
//! cannot self-heal from.
//!
//! The temporary directory is inside the root so the rename never crosses a
//! filesystem, and it is never served because nothing reachable through
//! [`Storage`] builds a path into it.
//!
//! # Permissions
//!
//! On Unix the root is `0700` and every file `0600`. A protected file is only
//! as protected as the directory it sits in, and the default umask on a shared
//! host leaves uploads world-readable.
//!
//! # Streams
//!
//! [`Storage::put_stream`] writes each chunk to `tmp/` while it hashes it,
//! then renames the file onto its address, as `put` does. A put that fails
//! or whose future is dropped removes its temporary file. A process that
//! stops mid-write cannot, so [`LocalDisk::open`] removes the files in
//! `tmp/` older than a day.
//! [`Storage::open`] reads 64 KiB at a time (`docs/object-storage.md`
//! D73, D77, D78).
//!
//! # Blocking
//!
//! These are `std::fs` calls, with an `fsync` on every write. The `_blocking`
//! methods are the real implementation. The [`Storage`] impl runs them on
//! Tokio's blocking pool (`spawn_blocking`) when it is called inside a Tokio
//! runtime, so no caller can block a reactor thread by forgetting to, and
//! calls them in place outside one. A CLI, a migration and a test use the
//! synchronous methods directly and need no runtime at all.
//!
//! # Not source
//!
//! [`LocalDisk::open`] writes a `.gitignore` that holds `*` into the root
//! when it has none, so the uploads are never committed, wherever the root
//! is.

use std::fs;
use std::future::Future;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use async_trait::async_trait;
use bytes::Bytes;
use futures_core::Stream;

use crate::bucket::{next, ByteRange, ByteStream};
use crate::error::StorageError;
use crate::key::{HashKey, Hasher, ObjectKey};
use crate::meta::{ContentType, Filename, ObjectInfo, ObjectMeta, SNIFF_BYTES};
use crate::spec::VariantSpec;
use crate::storage::{CachedVariant, Opened, Storage};
use crate::sweep::VariantInventory;

const OBJECTS: &str = "objects";
const VARIANTS: &str = "variants";
const TMP: &str = "tmp";
const META_SUFFIX: &str = ".meta";

/// Objects in a directory tree. Cheap to clone: a clone is the same store.
#[derive(Clone)]
pub struct LocalDisk {
    root: PathBuf,
    hash_key: Option<HashKey>,
}

impl LocalDisk {
    /// Opens, and creates if needed, a store rooted at `root`.
    ///
    /// Addresses are plain SHA-256 content addresses. For user uploads prefer
    /// [`LocalDisk::with_hash_key`], which closes the existence oracle
    /// described in [`crate::key`].
    ///
    /// # Errors
    /// [`StorageError::Backend`] when the directories cannot be created or the
    /// root cannot be resolved.
    pub fn open(root: impl AsRef<Path>) -> Result<Self, StorageError> {
        let root = root.as_ref();
        fs::create_dir_all(root).map_err(|e| StorageError::io("create the storage root", e))?;
        // Canonicalised once, here, so the stored root carries no `..`, no
        // symlink and no relative prefix. Every later path is this one plus
        // hex, and a process that changes its working directory does not move
        // the store out from under itself.
        let root =
            fs::canonicalize(root).map_err(|e| StorageError::io("resolve the storage root", e))?;
        restrict(&root)?;
        // The uploads are not source, wherever the root is. A rule in the
        // repository's own `.gitignore` would name a path the config can
        // move, so the rule lives in the root and moves with it.
        let ignore = root.join(".gitignore");
        if !ignore.exists() {
            let mut file = fs::File::create(&ignore)
                .map_err(|e| StorageError::io("write the storage root's .gitignore", e))?;
            restrict_file(&file)?;
            file.write_all(b"# Uploads, written by brocanth-storage. Not source.\n*\n")
                .map_err(|e| StorageError::io("write the storage root's .gitignore", e))?;
        }
        for sub in [OBJECTS, VARIANTS, TMP] {
            let dir = root.join(sub);
            fs::create_dir_all(&dir)
                .map_err(|e| StorageError::io("create a storage directory", e))?;
            restrict(&dir)?;
        }
        sweep_tmp(&root, TMP_STALE);
        Ok(Self {
            root,
            hash_key: None,
        })
    }

    /// Addresses objects with HMAC-SHA256 under `key` instead of a plain
    /// hash.
    ///
    /// Dedupe is unchanged. What changes is that an attacker holding a copy of
    /// a file can no longer compute the address it is stored at, so neither a
    /// guessed URL nor [`Storage::exists`] tells them whether somebody
    /// uploaded it.
    #[must_use]
    pub fn with_hash_key(mut self, key: HashKey) -> Self {
        self.hash_key = Some(key);
        self
    }

    /// The resolved root.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The address these bytes get in this store, without storing them.
    pub fn address_of(&self, content: &[u8]) -> ObjectKey {
        match &self.hash_key {
            Some(key) => ObjectKey::keyed(key, content),
            None => ObjectKey::of(content),
        }
    }

    // -- the synchronous implementation ------------------------------------

    /// [`Storage::put`], synchronously.
    ///
    /// # Errors
    /// See [`Storage::put`].
    pub fn put_blocking(
        &self,
        content: &[u8],
        about: &ObjectInfo,
    ) -> Result<ObjectKey, StorageError> {
        let key = self.address_of(content);
        self.put_at_blocking(&key, content, about)?;
        Ok(key)
    }

    /// [`Storage::put_at`], synchronously.
    ///
    /// # Errors
    /// See [`Storage::put_at`].
    pub fn put_at_blocking(
        &self,
        key: &ObjectKey,
        content: &[u8],
        about: &ObjectInfo,
    ) -> Result<(), StorageError> {
        let path = self.object_path(key);
        let meta = self.meta_path(key);
        let content_type = ContentType::resolve(content, about.declared_type.as_ref());
        let sidecar = sidecar(&content_type, about.filename.as_ref());
        // Already there: same address, same bytes. Returning here is what
        // makes a second upload free, and it is also what stops the second
        // uploader rewriting the first one's media type. A sidecar that a
        // failed put never wrote is written now, so a retry repairs it.
        if path.exists() {
            if !meta.exists() {
                self.write_atomic(&meta, sidecar.as_bytes())?;
            }
            return Ok(());
        }
        self.write_atomic(&path, content)?;
        self.write_atomic(&meta, sidecar.as_bytes())?;
        Ok(())
    }

    /// [`Storage::get`], synchronously.
    ///
    /// # Errors
    /// See [`Storage::get`].
    pub fn get_blocking(&self, key: &ObjectKey) -> Result<Vec<u8>, StorageError> {
        fs::read(self.object_path(key)).map_err(|e| StorageError::io("read an object", e))
    }

    /// [`Storage::meta`], synchronously.
    ///
    /// # Errors
    /// See [`Storage::meta`].
    pub fn meta_blocking(&self, key: &ObjectKey) -> Result<ObjectMeta, StorageError> {
        let size = fs::metadata(self.object_path(key))
            .map_err(|e| StorageError::io("read an object's size", e))?
            .len();
        // A missing or unreadable sidecar is not a missing object: the bytes
        // are what matter and `application/octet-stream` is always a safe
        // answer.
        let (content_type, filename) = match fs::read_to_string(self.meta_path(key)) {
            Ok(text) => parse_sidecar(&text),
            Err(_) => (ContentType::octet_stream(), None),
        };
        Ok(ObjectMeta {
            key: *key,
            size,
            content_type,
            filename,
        })
    }

    /// [`Storage::exists`], synchronously.
    ///
    /// # Errors
    /// See [`Storage::exists`].
    pub fn exists_blocking(&self, key: &ObjectKey) -> Result<bool, StorageError> {
        self.object_path(key)
            .try_exists()
            .map_err(|e| StorageError::io("look for an object", e))
    }

    /// [`Storage::delete`], synchronously.
    ///
    /// # Errors
    /// See [`Storage::delete`].
    pub fn delete_blocking(&self, key: &ObjectKey) -> Result<(), StorageError> {
        // Variants first. The other order leaves derived images of an object
        // that is gone, which is a disclosure: a thumbnail of a deleted
        // document is still the document.
        remove_dir_if_present(&self.variant_dir(key), "remove an object's variants")?;
        remove_if_present(&self.meta_path(key), "remove an object's metadata")?;
        remove_if_present(&self.object_path(key), "remove an object")
    }

    /// [`Storage::get_variant`], synchronously.
    ///
    /// # Errors
    /// See [`Storage::get_variant`].
    pub fn get_variant_blocking(
        &self,
        key: &ObjectKey,
        spec: VariantSpec,
    ) -> Result<Option<Vec<u8>>, StorageError> {
        match fs::read(self.variant_path(key, spec)) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(StorageError::io("read a variant", e)),
        }
    }

    /// [`Storage::put_variant`], synchronously.
    ///
    /// # Errors
    /// See [`Storage::put_variant`].
    pub fn put_variant_blocking(
        &self,
        key: &ObjectKey,
        spec: VariantSpec,
        content: &[u8],
    ) -> Result<(), StorageError> {
        // A variant of an object that is gone is the object again: refuse it,
        // as the Postgres backend's foreign key does.
        if !self.object_path(key).exists() {
            return Err(StorageError::NotFound);
        }
        let path = self.variant_path(key, spec);
        self.write_atomic(&path, content)?;
        // A delete that ran during the write removed the variants before
        // this one landed. Look again, and take it back.
        if !self.object_path(key).exists() {
            remove_dir_if_present(&self.variant_dir(key), "remove an object's variants")?;
            return Err(StorageError::NotFound);
        }
        Ok(())
    }

    /// [`Storage::variants`], synchronously.
    ///
    /// # Errors
    /// See [`Storage::variants`].
    pub fn variants_blocking(&self, key: &ObjectKey) -> Result<Vec<CachedVariant>, StorageError> {
        let entries = match fs::read_dir(self.variant_dir(key)) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(StorageError::io("list an object's variants", e)),
        };
        let mut out = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|e| StorageError::io("list an object's variants", e))?;
            let meta = entry
                .metadata()
                .map_err(|e| StorageError::io("list an object's variants", e))?;
            // A name this store did not write (not UTF-8) is not a variant,
            // nor is the sidecar an `FsBucket` writes beside one (§2.3).
            if let (true, Ok(name)) = (meta.is_file(), entry.file_name().into_string()) {
                if name.ends_with(META_SUFFIX) {
                    continue;
                }
                out.push(CachedVariant {
                    name,
                    size: meta.len(),
                });
            }
        }
        out.sort();
        Ok(out)
    }

    /// [`Storage::drop_variants`], synchronously.
    ///
    /// # Errors
    /// See [`Storage::drop_variants`].
    pub fn drop_variants_blocking(
        &self,
        key: &ObjectKey,
        keep: &dyn Fn(&str) -> bool,
    ) -> Result<u64, StorageError> {
        let dir = self.variant_dir(key);
        let mut dropped = 0;
        for variant in self.variants_blocking(key)? {
            if keep(&variant.name) {
                continue;
            }
            remove_if_present(&dir.join(&variant.name), "remove a variant")?;
            let sidecar = format!("{}{META_SUFFIX}", variant.name);
            remove_if_present(&dir.join(sidecar), "remove a variant's metadata")?;
            dropped += 1;
        }
        // An empty directory is no variant: take it too. A variant written
        // since keeps it, and the call fails harmlessly.
        let _ = fs::remove_dir(&dir);
        Ok(dropped)
    }

    // -- paths, built from nothing a client supplied -----------------------

    fn object_path(&self, key: &ObjectKey) -> PathBuf {
        let hex = key.to_hex();
        self.root
            .join(OBJECTS)
            .join(&hex[0..2])
            .join(&hex[2..4])
            .join(&hex)
    }

    fn meta_path(&self, key: &ObjectKey) -> PathBuf {
        let mut path = self.object_path(key).into_os_string();
        path.push(META_SUFFIX);
        PathBuf::from(path)
    }

    fn variant_dir(&self, key: &ObjectKey) -> PathBuf {
        let hex = key.to_hex();
        self.root
            .join(VARIANTS)
            .join(&hex[0..2])
            .join(&hex[2..4])
            .join(&hex)
    }

    fn variant_path(&self, key: &ObjectKey, spec: VariantSpec) -> PathBuf {
        self.variant_dir(key).join(spec.cache_name())
    }

    /// [`Storage::put_stream`] (`key` is `None`) and
    /// [`Storage::put_stream_at`]: the chunks go to `tmp/` on the blocking
    /// pool while they are hashed, then the file is renamed onto its
    /// address, sidecar after, as `put` does. A put that fails or is
    /// dropped leaves no file in `tmp/` ([`TempFile`]).
    async fn put_streaming(
        &self,
        key: Option<ObjectKey>,
        mut body: ByteStream,
        about: &ObjectInfo,
        max_bytes: u64,
    ) -> Result<ObjectKey, StorageError> {
        // One ceiling on every backend (D87).
        let max_bytes = max_bytes.min(crate::storage::MAX_STREAM_BYTES);
        if let Some(key) = key {
            // A no-op when something is there, before a byte is read.
            if self.exists(&key).await? {
                return Ok(key);
            }
        }
        let tmp = TempFile::under(&self.root)?;
        let path = tmp.path().to_path_buf();
        let mut file = offload(move || {
            let file = fs::File::create(&path)
                .map_err(|e| StorageError::io("create a temporary file", e))?;
            restrict_file(&file)?;
            Ok(file)
        })
        .await?;
        let mut hasher = key.is_none().then(|| Hasher::new(self.hash_key.as_ref()));
        let mut head = Vec::new();
        let mut size = 0u64;
        while let Some(chunk) = next(&mut body).await {
            let chunk = chunk?;
            size += chunk.len() as u64;
            if size > max_bytes {
                return Err(StorageError::TooLarge {
                    size,
                    limit: max_bytes,
                });
            }
            if head.len() < SNIFF_BYTES {
                let take = (SNIFF_BYTES - head.len()).min(chunk.len());
                head.extend_from_slice(&chunk[..take]);
            }
            if let Some(hasher) = hasher.as_mut() {
                hasher.update(&chunk);
            }
            file = offload(move || {
                file.write_all(&chunk)
                    .map_err(|e| StorageError::io("write a temporary file", e))?;
                Ok(file)
            })
            .await?;
        }
        let key = match (key, hasher) {
            (Some(key), _) => key,
            (None, Some(hasher)) => hasher.finish(),
            (None, None) => unreachable!("a hasher exists when no key was given"),
        };
        let content_type = ContentType::resolve(&head, about.declared_type.as_ref());
        let side = sidecar(&content_type, about.filename.as_ref());
        let this = self.clone();
        let from = tmp.path().to_path_buf();
        offload(move || {
            // The sync before the rename, as `write_atomic` does.
            file.sync_all()
                .map_err(|e| StorageError::io("flush a temporary file", e))?;
            drop(file);
            let dest = this.object_path(&key);
            let meta = this.meta_path(&key);
            // Already there: the first upload keeps its metadata, as `put`.
            if dest.exists() {
                if !meta.exists() {
                    this.write_atomic(&meta, side.as_bytes())?;
                }
                return Ok(());
            }
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| StorageError::io("create an object directory", e))?;
                restrict(parent)?;
            }
            fs::rename(&from, &dest).map_err(|e| StorageError::io("publish an object", e))?;
            this.write_atomic(&meta, side.as_bytes())
        })
        .await?;
        drop(tmp);
        Ok(key)
    }

    fn write_atomic(&self, dest: &Path, content: &[u8]) -> Result<(), StorageError> {
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| StorageError::io("create an object directory", e))?;
            restrict(parent)?;
        }
        let tmp = self.root.join(TMP).join(temp_name()?);
        let result = (|| -> Result<(), StorageError> {
            let mut file = fs::File::create(&tmp)
                .map_err(|e| StorageError::io("create a temporary file", e))?;
            restrict_file(&file)?;
            file.write_all(content)
                .map_err(|e| StorageError::io("write a temporary file", e))?;
            // See the module documentation: the rename publishes the name, the
            // sync publishes the bytes, and only this order survives a crash.
            file.sync_all()
                .map_err(|e| StorageError::io("flush a temporary file", e))?;
            drop(file);
            fs::rename(&tmp, dest).map_err(|e| StorageError::io("publish an object", e))
        })();
        if result.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        result
    }
}

#[async_trait]
impl Storage for LocalDisk {
    async fn put(&self, content: &[u8], about: &ObjectInfo) -> Result<ObjectKey, StorageError> {
        let (this, content, about) = (self.clone(), Arc::from(content), about.clone());
        offload(move || this.put_blocking(&content, &about)).await
    }

    async fn put_at(
        &self,
        key: &ObjectKey,
        content: &[u8],
        about: &ObjectInfo,
    ) -> Result<(), StorageError> {
        let (this, key, content, about) = (self.clone(), *key, Arc::from(content), about.clone());
        offload(move || this.put_at_blocking(&key, &content, &about)).await
    }

    async fn get(&self, key: &ObjectKey) -> Result<Vec<u8>, StorageError> {
        let (this, key) = (self.clone(), *key);
        offload(move || this.get_blocking(&key)).await
    }

    async fn meta(&self, key: &ObjectKey) -> Result<ObjectMeta, StorageError> {
        let (this, key) = (self.clone(), *key);
        offload(move || this.meta_blocking(&key)).await
    }

    async fn exists(&self, key: &ObjectKey) -> Result<bool, StorageError> {
        let (this, key) = (self.clone(), *key);
        offload(move || this.exists_blocking(&key)).await
    }

    async fn delete(&self, key: &ObjectKey) -> Result<(), StorageError> {
        let (this, key) = (self.clone(), *key);
        offload(move || this.delete_blocking(&key)).await
    }

    async fn get_variant(
        &self,
        key: &ObjectKey,
        spec: VariantSpec,
    ) -> Result<Option<Vec<u8>>, StorageError> {
        let (this, key) = (self.clone(), *key);
        offload(move || this.get_variant_blocking(&key, spec)).await
    }

    async fn put_variant(
        &self,
        key: &ObjectKey,
        spec: VariantSpec,
        content: &[u8],
    ) -> Result<(), StorageError> {
        let (this, key, content) = (self.clone(), *key, Arc::<[u8]>::from(content));
        offload(move || this.put_variant_blocking(&key, spec, &content)).await
    }

    async fn variants(&self, key: &ObjectKey) -> Result<Vec<CachedVariant>, StorageError> {
        let (this, key) = (self.clone(), *key);
        offload(move || this.variants_blocking(&key)).await
    }

    async fn drop_variants(
        &self,
        key: &ObjectKey,
        keep: &(dyn for<'n> Fn(&'n str) -> bool + Sync),
    ) -> Result<u64, StorageError> {
        // `keep` is borrowed, so the blocking task gets the names to drop.
        let listed = Storage::variants(self, key).await?;
        let gone: std::collections::HashSet<String> = listed
            .into_iter()
            .filter(|v| !keep(&v.name))
            .map(|v| v.name)
            .collect();
        let (this, key) = (self.clone(), *key);
        offload(move || this.drop_variants_blocking(&key, &|name| !gone.contains(name))).await
    }

    /// The root, listed through an [`FsBucket`](crate::FsBucket): the two
    /// read each other's files.
    fn variant_inventory(&self) -> Option<VariantInventory> {
        VariantInventory::disk(&self.root).ok()
    }

    async fn put_stream(
        &self,
        body: ByteStream,
        about: &ObjectInfo,
        max_bytes: u64,
    ) -> Result<ObjectKey, StorageError> {
        self.put_streaming(None, body, about, max_bytes).await
    }

    async fn put_stream_at(
        &self,
        key: &ObjectKey,
        body: ByteStream,
        about: &ObjectInfo,
        max_bytes: u64,
    ) -> Result<(), StorageError> {
        self.put_streaming(Some(*key), body, about, max_bytes)
            .await
            .map(drop)
    }

    /// The file, opened and read in chunks of 64 KiB (D77).
    async fn open(
        &self,
        key: &ObjectKey,
        range: Option<ByteRange>,
    ) -> Result<Opened, StorageError> {
        let (this, key) = (self.clone(), *key);
        offload(move || {
            let meta = this.meta_blocking(&key)?;
            let range = match range {
                Some(r) => r.within(meta.size)?,
                None => 0..meta.size,
            };
            let mut file = fs::File::open(this.object_path(&key))
                .map_err(|e| StorageError::io("read an object", e))?;
            file.seek(SeekFrom::Start(range.start))
                .map_err(|e| StorageError::io("read an object", e))?;
            Ok(Opened {
                meta,
                body: file_chunks(file, range.end - range.start),
                range,
            })
        })
        .await
    }

    fn streams(&self) -> bool {
        true
    }
}

/// Runs blocking work on Tokio's blocking pool inside a Tokio runtime, and
/// in place outside one. See the module documentation on blocking.
///
/// Without the `runtime` feature the work always runs in place: only a build
/// that links no Tokio, such as the CLI's, turns it off.
#[cfg(not(feature = "runtime"))]
pub(crate) async fn offload<T, F>(work: F) -> Result<T, StorageError>
where
    F: FnOnce() -> Result<T, StorageError> + Send + 'static,
    T: Send + 'static,
{
    work()
}

/// Runs blocking work on Tokio's blocking pool inside a Tokio runtime, and
/// in place outside one. See the module documentation on blocking.
#[cfg(feature = "runtime")]
pub(crate) async fn offload<T, F>(work: F) -> Result<T, StorageError>
where
    F: FnOnce() -> Result<T, StorageError> + Send + 'static,
    T: Send + 'static,
{
    match tokio::runtime::Handle::try_current() {
        Ok(runtime) => runtime.spawn_blocking(work).await.map_err(|e| {
            StorageError::backend(format!(
                "a blocking storage task did not finish: {e}\n\
                 help: this is a panic in the store or a runtime shutting down; see the log above"
            ))
        })?,
        Err(_) => work(),
    }
}

/// The sidecar. A two-line text file, not JSON, because adding a JSON parser
/// to a storage plugin to hold two strings is the kind of dependency §8 is
/// about. Both values are already free of control characters by construction,
/// so a line is a safe frame.
fn sidecar(content_type: &ContentType, filename: Option<&Filename>) -> String {
    let mut out = format!("brocanth-storage/1\ncontent-type: {content_type}\n");
    if let Some(name) = filename {
        out.push_str(&format!("filename: {name}\n"));
    }
    out
}

fn parse_sidecar(text: &str) -> (ContentType, Option<Filename>) {
    let mut content_type = None;
    let mut filename = None;
    for line in text.lines() {
        if let Some(value) = line.strip_prefix("content-type: ") {
            content_type = ContentType::parse(value);
        } else if let Some(value) = line.strip_prefix("filename: ") {
            filename = Filename::sanitise(value);
        }
    }
    (
        content_type.unwrap_or_else(ContentType::octet_stream),
        filename,
    )
}

/// How much a disk read holds at once: 64 KiB (`docs/object-storage.md`
/// D77).
pub(crate) const CHUNK_BYTES: usize = 64 * 1024;

/// A temporary file under `tmp/`, removed when this drops. A put whose
/// future is dropped (the client left) or that fails leaves no file
/// behind (D78). After the rename that publishes it, the removal finds
/// nothing and does nothing.
pub(crate) struct TempFile(PathBuf);

impl TempFile {
    /// A fresh name under `<root>/tmp`. Nothing is created yet.
    pub(crate) fn under(root: &Path) -> Result<Self, StorageError> {
        Ok(Self(root.join(TMP).join(temp_name()?)))
    }

    /// Where it is.
    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// `len` bytes of `file`, from where it stands, as a stream of chunks of
/// at most [`CHUNK_BYTES`], each read on the blocking pool. One chunk is
/// read at a time, when the consumer asks for it.
pub(crate) fn file_chunks(file: fs::File, len: u64) -> ByteStream {
    type Reading = Pin<Box<dyn Future<Output = Result<(fs::File, Vec<u8>), StorageError>> + Send>>;

    struct FileChunks {
        file: Option<fs::File>,
        left: u64,
        reading: Option<Reading>,
    }

    impl Stream for FileChunks {
        type Item = Result<Bytes, StorageError>;

        fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
            let this = &mut *self;
            loop {
                if let Some(reading) = this.reading.as_mut() {
                    let Poll::Ready(read) = reading.as_mut().poll(cx) else {
                        return Poll::Pending;
                    };
                    this.reading = None;
                    return Poll::Ready(Some(match read {
                        Ok((_, buf)) if buf.is_empty() => {
                            this.left = 0;
                            Err(StorageError::backend(
                                "read an object: it ended before its size\n\
                                 help: something outside this store changed the file; \
                                 store it again",
                            ))
                        }
                        Ok((file, buf)) => {
                            this.left -= buf.len() as u64;
                            this.file = Some(file);
                            Ok(Bytes::from(buf))
                        }
                        Err(e) => {
                            this.left = 0;
                            Err(e)
                        }
                    }));
                }
                if this.left == 0 {
                    return Poll::Ready(None);
                }
                let Some(mut file) = this.file.take() else {
                    return Poll::Ready(None);
                };
                let want = this.left.min(CHUNK_BYTES as u64) as usize;
                this.reading = Some(Box::pin(offload(move || {
                    let mut buf = vec![0u8; want];
                    let mut filled = 0;
                    while filled < want {
                        match file.read(&mut buf[filled..]) {
                            Ok(0) => break,
                            Ok(n) => filled += n,
                            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                            Err(e) => return Err(StorageError::io("read an object", e)),
                        }
                    }
                    buf.truncate(filled);
                    Ok((file, buf))
                })));
            }
        }
    }

    Box::pin(FileChunks {
        file: Some(file),
        left: len,
        reading: None,
    })
}

pub(crate) fn temp_name() -> Result<String, StorageError> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes)
        .map_err(|e| StorageError::backend(format!("no OS randomness: {e}")))?;
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut name = String::with_capacity(32);
    for b in bytes {
        name.push(HEX[(b >> 4) as usize] as char);
        name.push(HEX[(b & 0x0f) as usize] as char);
    }
    Ok(name)
}

pub(crate) fn remove_if_present(path: &Path, context: &'static str) -> Result<(), StorageError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(StorageError::backend(format!("{context}: {e}"))),
    }
}

fn remove_dir_if_present(path: &Path, context: &'static str) -> Result<(), StorageError> {
    match fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(StorageError::backend(format!("{context}: {e}"))),
    }
}

#[cfg(unix)]
pub(crate) fn restrict(dir: &Path) -> Result<(), StorageError> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
        .map_err(|e| StorageError::io("restrict a storage directory", e))
}

#[cfg(not(unix))]
pub(crate) fn restrict(_dir: &Path) -> Result<(), StorageError> {
    Ok(())
}

#[cfg(unix)]
pub(crate) fn restrict_file(file: &fs::File) -> Result<(), StorageError> {
    use std::os::unix::fs::PermissionsExt;
    file.set_permissions(fs::Permissions::from_mode(0o600))
        .map_err(|e| StorageError::io("restrict a stored file", e))
}

#[cfg(not(unix))]
pub(crate) fn restrict_file(_file: &fs::File) -> Result<(), StorageError> {
    Ok(())
}

/// How old a temporary file must be before `open` removes it: one day
/// (D78). A write in flight is far younger: an upload takes at most
/// `[storage_routes] upload_timeout`, one hour by default.
pub(crate) const TMP_STALE: std::time::Duration = std::time::Duration::from_secs(24 * 3600);

/// Removes the files in `<root>/tmp` last changed more than `older_than`
/// ago, and answers how many went.
///
/// A put that fails, or whose future drops, removes its own temporary file
/// ([`TempFile`]). A process that stops in the middle cannot, so `open`
/// sweeps what is old enough to have no writer left (D78). It ignores
/// every error: a file it cannot read or remove stays, and the next open
/// tries again.
pub(crate) fn sweep_tmp(root: &Path, older_than: std::time::Duration) -> usize {
    let Ok(entries) = fs::read_dir(root.join(TMP)) else {
        return 0;
    };
    let now = std::time::SystemTime::now();
    let mut removed = 0;
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let old = meta
            .modified()
            .ok()
            .and_then(|at| now.duration_since(at).ok())
            .is_some_and(|age| age >= older_than);
        if meta.is_file() && old && fs::remove_file(entry.path()).is_ok() {
            removed += 1;
        }
    }
    removed
}
