//! The files index: one row per stored object, in the application's own
//! Postgres (`docs/object-storage.md` §10). Behind the `index` feature.
//!
//! [`Storage`](crate::Storage) cannot list, by design: an address is a hash
//! or a random value, so there is nothing to list from. The index is the
//! record of what *this application* stored, written beside each write by
//! [`Indexed`], so the backoffice can show a store's files and staff can
//! find and delete one. It is not the source of truth for the bytes or for
//! serving (D38): the download route and `meta` never read it, a missing
//! row never breaks a download, and a download costs no query.
//!
//! ```sql
//! CREATE TABLE brocanth_files (
//!     id           bigserial   PRIMARY KEY,
//!     store        text        NOT NULL,
//!     address      bytea       NOT NULL CHECK (octet_length(address) = 32),
//!     size         bigint      NOT NULL,
//!     content_type text        NOT NULL,
//!     filename     text,
//!     owner        text,
//!     created_at   timestamptz NOT NULL DEFAULT now(),
//!     backfilled   boolean     NOT NULL DEFAULT false,
//!     put_at       timestamptz NOT NULL DEFAULT now(),
//!     claimed_at   timestamptz,
//!     UNIQUE (store, address)
//! );
//! ```
//!
//! Each column has one reader (§10.2). `id` is the one key a keyset page
//! needs, and insertion order, so "newest first" needs no second sort
//! column. `address` is `bytea` for the reasons of `brocanth_objects`
//! ([`crate::postgres::sql`]). `owner` is the account key as text, `NULL`
//! for a system write or a backfilled row (D40).
//!
//! # Who runs each statement
//!
//! The index writes as a system role when the project has row-level
//! security: [`FileIndex::as_writer`], the `storage_index` role, which may
//! read, insert and delete any row (D45). The request role only reads, so a
//! read takes the caller's identity ([`FileIndex::page`] and
//! [`FileIndex::get`]). Without an identity, a statement runs as the login
//! role.
//!
//! # Consistency
//!
//! The bucket is not transactional, so the rows and the objects can drift:
//! an insert that fails after the object is stored (the put fails, D41), a
//! crash between the two writes, a write by code with no [`Indexed`], a
//! restore. [`reconcile`] finds each kind and repairs it on request (D42).
//!
//! # Uploads no record uses
//!
//! An upload that no record takes (a form that was not sent) stays in the
//! bucket. The application calls [`FileIndex::claim`] when a record takes
//! a file, and [`FileIndex::sweep`] deletes the rows and the objects that
//! no record claimed within `sweep_after` of their last put
//! (`docs/object-storage.md` D66 to D69). Off until the application sets
//! `sweep_after`: a sweep on an application that does not claim would
//! delete every new file.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use brocanth_db::sqlx::postgres::{PgArguments, PgRow};
use brocanth_db::sqlx::query::QueryAs;
use brocanth_db::sqlx::{self, AssertSqlSafe, FromRow, Postgres, Row as _};
use brocanth_db::{Db, DbIdentity, Tx};
use brocanth_policy::{Condition, Value};

use crate::error::StorageError;
use crate::key::{ObjectKey, KEY_BYTES};
use crate::meta::ObjectMeta;
use crate::storage::Storage;

mod indexed;
mod reconcile;
#[cfg(test)]
mod tests;

pub use indexed::Indexed;
pub use reconcile::{reconcile, Inventory, Mode, Report};

/// The table.
pub const TABLE: &str = "brocanth_files";

/// The store name of the default store: the word
/// [`StoreName`](crate::StoreName) reserves for it (§10.2).
pub const DEFAULT_STORE: &str = "default";

/// The most rows one page reads, whatever it asks for (D48).
pub const MAX_PAGE: u32 = 100;

/// The most rows the total of a page counts: past it, the tab says "more
/// than" (D70). A count stops there, so it costs no more than a page of
/// this many rows.
pub const COUNT_CAP: u64 = 10_000;

/// The shortest `sweep_after`: an upload has an hour to be claimed, so a
/// form that is slow to send does not lose its file (D67).
pub const MIN_SWEEP_AFTER: Duration = Duration::from_secs(3600);

/// The table and its two indexes, idempotent: `[storage_index] migrate`
/// runs them at start ([`FileIndex::migrate`]), or a deployment that runs
/// its own migrations takes them (D51).
///
/// `(store, id DESC)` serves a store's newest-first page, and `(owner, id
/// DESC)` the owner filter and the owner's rule of the policy (D48).
pub const SCHEMA: &[&str] = &[
    r#"CREATE TABLE IF NOT EXISTS brocanth_files (
        id           bigserial   PRIMARY KEY,
        store        text        NOT NULL,
        address      bytea       NOT NULL CHECK (octet_length(address) = 32),
        size         bigint      NOT NULL,
        content_type text        NOT NULL,
        filename     text,
        owner        text,
        created_at   timestamptz NOT NULL DEFAULT now(),
        backfilled   boolean     NOT NULL DEFAULT false,
        put_at       timestamptz NOT NULL DEFAULT now(),
        claimed_at   timestamptz,
        UNIQUE (store, address)
    )"#,
    // A table from before the sweep gains its two columns once, and each
    // row it holds counts as claimed: no record claimed it because no
    // code could, so the sweep must never take it (D68).
    r#"DO $$
    BEGIN
        IF NOT EXISTS (
            SELECT 1 FROM pg_attribute
            WHERE attrelid = 'brocanth_files'::regclass
              AND attname = 'claimed_at' AND NOT attisdropped
        ) THEN
            ALTER TABLE brocanth_files
                ADD COLUMN IF NOT EXISTS put_at timestamptz NOT NULL DEFAULT now(),
                ADD COLUMN IF NOT EXISTS claimed_at timestamptz;
            UPDATE brocanth_files SET claimed_at = created_at, put_at = created_at;
        END IF;
    END
    $$"#,
    "CREATE INDEX IF NOT EXISTS brocanth_files_store ON brocanth_files (store, id DESC)",
    "CREATE INDEX IF NOT EXISTS brocanth_files_owner ON brocanth_files (owner, id DESC)",
    "CREATE INDEX IF NOT EXISTS brocanth_files_unclaimed ON brocanth_files (store, put_at) \
     WHERE claimed_at IS NULL AND NOT backfilled",
];

/// The statement that removes the table, which `brocanth remove
/// storage-index` prints and never runs (D52).
pub const DROP: &str = "DROP TABLE brocanth_files";

/// The advisory lock [`FileIndex::migrate`] holds: two instances that boot
/// together take turns on `CREATE TABLE IF NOT EXISTS`. The ASCII of
/// `brocfile`.
const MIGRATION_LOCK: i64 = 0x6272_6f63_6669_6c65;

/// One row of the index, as the Files tab shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "admin", derive(serde::Serialize, serde::Deserialize))]
pub struct FileRow {
    /// Its id: the detail URL and the keyset cursor.
    pub id: i64,
    /// The store it is in: `default`, or a named store's name.
    pub store: String,
    /// The object's address, as 64 hex characters.
    pub address: String,
    /// Its size in bytes.
    pub size: i64,
    /// The media type the object holds, as the store sniffed it.
    pub content_type: String,
    /// The name of the first upload.
    pub filename: Option<String>,
    /// Who stored it: the account key, or `None` for a system write or a
    /// backfilled row.
    pub owner: Option<String>,
    /// When the row was written, in seconds since 1970-01-01 UTC. For a
    /// backfilled row, the time of the reconcile.
    pub created_at: i64,
    /// The reconcile wrote it: its owner and its time are unknown.
    pub backfilled: bool,
}

impl FileRow {
    /// The object's address, or `None` for a row a hand-written `INSERT`
    /// broke.
    pub fn key(&self) -> Option<ObjectKey> {
        ObjectKey::parse(&self.address).ok()
    }

    /// Whether the object is an image a thumbnail can be rendered from
    /// ([`ContentType::is_image`](crate::meta::ContentType::is_image)). An
    /// AVIF shows inline but has no thumbnail.
    pub fn is_image(&self) -> bool {
        crate::meta::ContentType::parse(&self.content_type).is_some_and(|t| t.is_image())
    }
}

impl<'r> FromRow<'r, PgRow> for FileRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        let address: Vec<u8> = row.try_get("address")?;
        Ok(FileRow {
            id: row.try_get("id")?,
            store: row.try_get("store")?,
            address: address.iter().map(|b| format!("{b:02x}")).collect(),
            size: row.try_get("size")?,
            content_type: row.try_get("content_type")?,
            filename: row.try_get("filename")?,
            owner: row.try_get("owner")?,
            created_at: row.try_get("created")?,
            backfilled: row.try_get("backfilled")?,
        })
    }
}

/// The type filter of a page (D48): a raster image, anything else, or one
/// media type.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "admin", derive(serde::Serialize, serde::Deserialize))]
pub enum TypeFilter {
    /// `image/png`, `image/jpeg`, `image/gif` or `image/webp`: what shows
    /// inline.
    Image,
    /// Every other type.
    Other,
    /// One media type, exactly as the row holds it.
    Exact(String),
}

impl TypeFilter {
    /// `image`, `other`, or a media type. `None` for an empty value or one
    /// that is not a media type.
    pub fn parse(text: &str) -> Option<TypeFilter> {
        match text.trim() {
            "" => None,
            "image" => Some(TypeFilter::Image),
            "other" => Some(TypeFilter::Other),
            other => crate::meta::ContentType::parse(other)
                .map(|t| TypeFilter::Exact(t.as_str().to_string())),
        }
    }

    /// The word a query string carries.
    pub fn as_str(&self) -> &str {
        match self {
            TypeFilter::Image => "image",
            TypeFilter::Other => "other",
            TypeFilter::Exact(t) => t,
        }
    }
}

/// A row the sweep may take: no record claimed it, the reconcile did not
/// backfill it, and its last put is older than `sweep_after` (`$2`, in
/// seconds).
const UNCLAIMED: &str = "claimed_at IS NULL AND NOT backfilled \
     AND put_at < now() - make_interval(secs => $2)";

/// The types that show inline, as the type filter reads them.
const INLINE_TYPES: &str = "('image/png', 'image/jpeg', 'image/gif', 'image/webp')";

/// What one page asks for (D48). Every filter is a column condition the
/// planner can use with the two indexes or with `LIMIT`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "admin", derive(serde::Serialize, serde::Deserialize))]
pub struct FilesQuery {
    /// The owner, exactly.
    pub owner: Option<String>,
    /// The type.
    pub kind: Option<TypeFilter>,
    /// The start of the filename.
    pub name: Option<String>,
    /// Written at or after this time, in seconds since 1970-01-01 UTC.
    pub after: Option<i64>,
    /// Written before this time, in seconds since 1970-01-01 UTC.
    pub before: Option<i64>,
    /// Backfilled rows only (`true`), or written rows only (`false`).
    pub backfilled: Option<bool>,
    /// The page starts below this id: the `next` of the page before.
    pub cursor: Option<i64>,
    /// The most rows. Zero is one; more than [`MAX_PAGE`] is [`MAX_PAGE`].
    pub limit: u32,
}

/// One page, newest first, and how many rows match its filters, counted
/// up to [`COUNT_CAP`] (D70).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "admin", derive(serde::Serialize, serde::Deserialize))]
pub struct FilesPage {
    /// The rows.
    pub rows: Vec<FileRow>,
    /// The cursor of the next page, or `None` on the last one.
    pub next: Option<i64>,
    /// The rows that match the filters, on every page, at most
    /// [`COUNT_CAP`].
    #[cfg_attr(feature = "admin", serde(default))]
    pub total: u64,
    /// More than [`COUNT_CAP`] rows match: `total` stopped there.
    #[cfg_attr(feature = "admin", serde(default))]
    pub more: bool,
}

/// What [`FileIndex::sweep`] found, and what it deleted.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SweepReport {
    /// The store.
    pub store: String,
    /// The rows no record claimed within `sweep_after` of their last put.
    pub unclaimed: u64,
    /// Their size, in bytes.
    pub bytes: u64,
    /// The rows and objects deleted: none without `apply`.
    pub deleted: u64,
}

impl std::fmt::Display for SweepReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}: {} unclaimed upload(s), {} bytes; {} deleted",
            self.store, self.unclaimed, self.bytes, self.deleted
        )
    }
}

/// The index of every store of one application. Cheap to clone: a clone is
/// the same index.
///
/// Made before the pool opens ([`FileIndex::late`]): the store plugin wraps
/// its stores at `configure`, and the `db` pool opens at `before_start`,
/// which hands it over with [`FileIndex::set`]. A call before that fails
/// with a `help:` line.
#[derive(Clone)]
pub struct FileIndex {
    db: Arc<OnceLock<Db>>,
    writer: Option<Arc<DbIdentity>>,
    stores: Arc<Mutex<Vec<Registered>>>,
    /// `sweep_after` in seconds; zero is off (D66).
    sweep_after: Arc<AtomicU64>,
}

/// One store [`FileIndex::wrap`] wrapped: its name, the wrapped store, and
/// where its objects are listed from.
#[derive(Clone)]
pub struct Registered {
    /// The store name its rows carry.
    pub name: String,
    /// The store, wrapped by [`Indexed`].
    pub store: Arc<dyn Storage>,
    /// Where its objects are listed from. `None` for a store whose backend
    /// opens late (`storage-db`, behind a `Deferred`): its objects are in
    /// the index's own database ([`FileIndex::postgres_inventory`], D53).
    pub inventory: Option<Inventory>,
    /// The store below the wrap: the sweep deletes an object through it,
    /// while it holds the row's lock.
    raw: Arc<dyn Storage>,
}

impl std::fmt::Debug for Registered {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Registered")
            .field("name", &self.name)
            .field("inventory", &self.inventory)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for FileIndex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FileIndex")
            .field("ready", &self.db.get().is_some())
            .field("writer", &self.writer.as_ref().and_then(|w| w.role_name()))
            .finish()
    }
}

impl FileIndex {
    /// An index over `db`.
    pub fn new(db: Db) -> FileIndex {
        let index = FileIndex::late();
        index.set(db);
        index
    }

    /// An index whose pool arrives later, with [`FileIndex::set`].
    pub fn late() -> FileIndex {
        FileIndex {
            db: Arc::new(OnceLock::new()),
            writer: None,
            stores: Arc::default(),
            sweep_after: Arc::default(),
        }
    }

    /// Turns the sweep on: an upload no record claims within `after` of
    /// its last put may be swept, and each put of an address it holds
    /// already moves its last put to now. `Duration::ZERO` turns it off.
    /// Shared by every clone of this index.
    pub fn set_sweep_after(&self, after: Duration) {
        self.sweep_after.store(after.as_secs(), Ordering::Release);
    }

    /// `sweep_after`, or `None` when the sweep is off.
    pub fn sweep_after(&self) -> Option<Duration> {
        match self.sweep_after.load(Ordering::Acquire) {
            0 => None,
            secs => Some(Duration::from_secs(secs)),
        }
    }

    /// Hands the pool over. `false` when it was set already; the first one
    /// stays.
    pub fn set(&self, db: Db) -> bool {
        self.db.set(db).is_ok()
    }

    /// Whether the pool has arrived.
    pub fn is_ready(&self) -> bool {
        self.db.get().is_some()
    }

    /// This index, with every write and every read of the reconcile run as
    /// `identity`: the `storage_index` role under row-level security (D45).
    #[must_use]
    pub fn as_writer(mut self, identity: DbIdentity) -> FileIndex {
        self.writer = Some(Arc::new(identity));
        self
    }

    /// The identity every write runs as, when [`FileIndex::as_writer`] set
    /// one. A store that writes beside the index in one transaction, such
    /// as the attachments' claim, takes it too (`docs/attachments.md`
    /// A16).
    pub fn writer(&self) -> Option<&DbIdentity> {
        self.writer.as_deref()
    }

    /// `store`, wrapped by [`Indexed`] with the name `name`, as the
    /// application holds it, and remembered with `inventory` for the
    /// reconcile ([`FileIndex::registered`]). The generated storage plugin
    /// wraps each store, default and named, with it.
    pub fn wrap(
        &self,
        name: &str,
        store: Arc<dyn Storage>,
        inventory: Option<Inventory>,
    ) -> Arc<dyn Storage> {
        let wrapped: Arc<dyn Storage> =
            Arc::new(Indexed::new(Arc::clone(&store), name, self.clone()));
        let mut stores = self.stores.lock().unwrap_or_else(|e| e.into_inner());
        stores.retain(|s| s.name != name);
        stores.push(Registered {
            name: name.to_string(),
            store: Arc::clone(&wrapped),
            inventory,
            raw: store,
        });
        wrapped
    }

    /// Every store [`FileIndex::wrap`] wrapped, in the order it wrapped
    /// them.
    pub fn registered(&self) -> Vec<Registered> {
        self.stores
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// The registered store called `name`.
    pub fn store(&self, name: &str) -> Option<Arc<dyn Storage>> {
        self.registered()
            .into_iter()
            .find(|s| s.name == name)
            .map(|s| s.store)
    }

    /// The objects of a `PgStorage` on this index's own pool: the
    /// inventory of a store registered with none (D53).
    ///
    /// # Errors
    /// [`StorageError::Backend`] when the pool has not arrived.
    pub fn postgres_inventory(&self) -> Result<Inventory, StorageError> {
        Ok(Inventory::postgres(self.db()?.pool().clone()))
    }

    fn db(&self) -> Result<&Db, StorageError> {
        self.db.get().ok_or_else(|| {
            StorageError::backend(
                "[storage_index] the files index has no database pool yet\n\
                 help: register the `db` plugin and the `storage_index` plugin; the index \
                 takes the pool at `before_start`",
            )
        })
    }

    /// A transaction as `identity`, or as the login role.
    async fn begin(&self, identity: Option<&DbIdentity>) -> Result<Tx<'static>, StorageError> {
        let mut tx = self.db()?.begin().await.map_err(failed("begin"))?;
        if let Some(identity) = identity {
            tx.assume(identity)
                .await
                .map_err(failed("take the identity"))?;
        }
        Ok(tx)
    }

    async fn begin_writer(&self) -> Result<Tx<'static>, StorageError> {
        let writer = self.writer.clone();
        self.begin(writer.as_deref()).await
    }

    /// Runs [`SCHEMA`] under a transaction-scoped advisory lock, so two
    /// instances that boot together take turns. As the login role: it
    /// creates a table.
    ///
    /// # Errors
    /// [`StorageError::Backend`] when a statement fails.
    pub async fn migrate(&self) -> Result<(), StorageError> {
        let mut tx = self.begin(None).await?;
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(MIGRATION_LOCK)
            .execute(tx.connection())
            .await
            .map_err(failed("take the migration lock"))?;
        for statement in SCHEMA {
            sqlx::query(*statement)
                .execute(tx.connection())
                .await
                .map_err(failed("create brocanth_files"))?;
        }
        tx.commit().await.map_err(failed("commit the migration"))
    }

    /// One read of the table, for a readiness check: `Ok` when the table is
    /// there and the writer may read it.
    ///
    /// # Errors
    /// [`StorageError::Backend`], with a `help:` line.
    pub async fn probe(&self) -> Result<(), StorageError> {
        let mut tx = self.begin_writer().await?;
        sqlx::query("SELECT 1 FROM brocanth_files LIMIT 1")
            .fetch_optional(tx.connection())
            .await
            .map_err(|e| {
                StorageError::backend(format!(
                    "[storage_index] reading brocanth_files: {e}\n\
                     help: check `[db] url`; with `migrate = false`, create the table from \
                     `brocanth_storage::index::SCHEMA`"
                ))
            })?;
        tx.commit().await.map_err(failed("commit"))
    }

    /// Records one object of `store`: `INSERT … ON CONFLICT (store,
    /// address) DO NOTHING`, so a second put of the same bytes keeps the
    /// first row, as the store keeps the first upload's metadata (D39).
    /// With the sweep on, a second put that is not a backfill moves the
    /// row's last put to now, so an upload in flight is not swept (D67).
    /// `true` when a row was written.
    ///
    /// # Errors
    /// [`StorageError::Backend`] when the database refused it.
    pub async fn record(
        &self,
        store: &str,
        meta: &ObjectMeta,
        owner: Option<&str>,
        backfilled: bool,
    ) -> Result<bool, StorageError> {
        let mut tx = self.begin_writer().await?;
        // Without the sweep, no `UPDATE`: a database whose policies predate
        // the sweep gives the writer none, and an upload must not fail on
        // a column nothing reads.
        let conflict = if self.sweep_after().is_some() {
            "DO UPDATE SET put_at = now() WHERE NOT EXCLUDED.backfilled"
        } else {
            "DO NOTHING"
        };
        let inserted: Option<bool> = sqlx::query_scalar(AssertSqlSafe(format!(
            "INSERT INTO brocanth_files \
             (store, address, size, content_type, filename, owner, backfilled) \
             VALUES ($1, $2, $3, $4, $5, $6, $7) \
             ON CONFLICT (store, address) {conflict} RETURNING (xmax = 0)"
        )))
        .bind(store)
        .bind(meta.key.as_bytes().as_slice())
        .bind(i64::try_from(meta.size).unwrap_or(i64::MAX))
        .bind(meta.content_type.as_str())
        .bind(meta.filename.as_ref().map(|f| f.as_str()))
        .bind(owner)
        .bind(backfilled)
        .fetch_optional(tx.connection())
        .await
        .map_err(failed("record a file"))?;
        tx.commit().await.map_err(failed("commit"))?;
        Ok(inserted == Some(true))
    }

    /// A record takes the file at `key` in `store`: its row is claimed,
    /// and the sweep never takes it (D66). Idempotent. `false` when there
    /// is no row, or when the object is gone (its row then goes too): the
    /// record must not keep the address, and the user uploads again.
    ///
    /// With the sweep on, call it in the same request that saves the
    /// record. A record that keeps an address it did not claim loses the
    /// file at the next sweep.
    ///
    /// # Errors
    /// [`StorageError::Backend`] when the database or the store refused it.
    pub async fn claim(&self, store: &str, key: &ObjectKey) -> Result<bool, StorageError> {
        let mut tx = self.begin_writer().await?;
        let claimed: Option<i64> = sqlx::query_scalar(
            "UPDATE brocanth_files SET claimed_at = COALESCE(claimed_at, now()) \
             WHERE store = $1 AND address = $2 RETURNING id",
        )
        .bind(store)
        .bind(key.as_bytes().as_slice())
        .fetch_optional(tx.connection())
        .await
        .map_err(failed("claim a file"))?;
        tx.commit().await.map_err(failed("commit"))?;
        if claimed.is_none() {
            return Ok(false);
        }
        // A claimed row is never swept, so the object it names stays from
        // here on. A sweep that ran just before may have left a row with
        // no object behind a put of the same bytes: that is not a file.
        let raw = self.raw(store);
        if let Some(raw) = raw {
            if !raw.exists(key).await? {
                self.forget(store, key).await?;
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Gives the row `id` of `store` to `owner`, or to nobody, as the
    /// writer. `false` when there is no such row. The caller checked the
    /// policy's `update` rule first (D69).
    ///
    /// # Errors
    /// [`StorageError::Backend`] when the database refused it.
    pub async fn set_owner(
        &self,
        store: &str,
        id: i64,
        owner: Option<&str>,
    ) -> Result<bool, StorageError> {
        let mut tx = self.begin_writer().await?;
        let done = sqlx::query("UPDATE brocanth_files SET owner = $3 WHERE store = $1 AND id = $2")
            .bind(store)
            .bind(id)
            .bind(owner)
            .execute(tx.connection())
            .await
            .map_err(failed("change the owner of a file"))?;
        tx.commit().await.map_err(failed("commit"))?;
        Ok(done.rows_affected() == 1)
    }

    /// The uploads of `store` that no record claimed within `sweep_after`
    /// of their last put, and that the reconcile did not backfill (D66 to
    /// D68). Without `apply`, a report that deletes nothing. With it, each
    /// one in turn: the row is locked and checked again, then the object
    /// and its variants go, then the row. A row claimed or put again in
    /// the meantime stays.
    ///
    /// # Errors
    /// [`StorageError::Backend`] with a `help:` line when the sweep is off
    /// or shorter than [`MIN_SWEEP_AFTER`], when the store is not
    /// registered, or when the database or the store refused a call. The
    /// rows deleted before the error stay deleted.
    pub async fn sweep(&self, store: &str, apply: bool) -> Result<SweepReport, StorageError> {
        let Some(after) = self.sweep_after() else {
            return Err(StorageError::backend(
                "[storage_index] sweep_after is 0, so the sweep is off\n\
                 help: claim each file a record takes with `FileIndex::claim`, then set \
                 `sweep_after` under [storage_index] to the seconds an upload waits for its \
                 record, such as 86400",
            ));
        };
        if after < MIN_SWEEP_AFTER {
            return Err(StorageError::backend(format!(
                "[storage_index] sweep_after is {} seconds, under the hour an upload has to be \
                 claimed\nhelp: set `sweep_after` under [storage_index] to 3600 or more",
                after.as_secs()
            )));
        }
        let raw = self.raw(store).ok_or_else(|| {
            StorageError::backend(format!(
                "[storage_index] no store `{store}` is wrapped by the files index\n\
                 help: name a store the application registers"
            ))
        })?;
        let secs = i64::try_from(after.as_secs()).unwrap_or(i64::MAX);
        let mut report = SweepReport {
            store: store.to_string(),
            ..SweepReport::default()
        };
        let mut tx = self.begin_writer().await?;
        let (count, bytes): (i64, i64) = sqlx::query_as(AssertSqlSafe(format!(
            "SELECT count(*), COALESCE(sum(size), 0)::bigint FROM brocanth_files \
             WHERE store = $1 AND {UNCLAIMED}"
        )))
        .bind(store)
        .bind(secs)
        .fetch_one(tx.connection())
        .await
        .map_err(failed("count the unclaimed files"))?;
        tx.commit().await.map_err(failed("commit"))?;
        report.unclaimed = u64::try_from(count).unwrap_or(0);
        report.bytes = u64::try_from(bytes).unwrap_or(0);
        if !apply {
            return Ok(report);
        }
        let mut last = 0i64;
        loop {
            let mut tx = self.begin_writer().await?;
            let ids: Vec<i64> = sqlx::query_scalar(AssertSqlSafe(format!(
                "SELECT id FROM brocanth_files WHERE store = $1 AND {UNCLAIMED} AND id > $3 \
                 ORDER BY id LIMIT 100"
            )))
            .bind(store)
            .bind(secs)
            .bind(last)
            .fetch_all(tx.connection())
            .await
            .map_err(failed("read the unclaimed files"))?;
            tx.commit().await.map_err(failed("commit"))?;
            let Some(&end) = ids.last() else {
                return Ok(report);
            };
            last = end;
            for id in ids {
                if self.sweep_one(store, id, secs, raw.as_ref()).await? {
                    report.deleted += 1;
                }
            }
        }
    }

    /// One row of the sweep, under its lock: checked again, then the
    /// object, then the row. A put of the same bytes waits on the lock,
    /// and a claim does too; either one that came first keeps the row.
    async fn sweep_one(
        &self,
        store: &str,
        id: i64,
        secs: i64,
        raw: &dyn Storage,
    ) -> Result<bool, StorageError> {
        let mut tx = self.begin_writer().await?;
        let address: Option<Vec<u8>> = sqlx::query_scalar(AssertSqlSafe(format!(
            "SELECT address FROM brocanth_files WHERE store = $1 AND {UNCLAIMED} AND id = $3 \
             FOR UPDATE SKIP LOCKED"
        )))
        .bind(store)
        .bind(secs)
        .bind(id)
        .fetch_optional(tx.connection())
        .await
        .map_err(failed("lock an unclaimed file"))?;
        let Some(key) = address.as_deref().and_then(key_of) else {
            tx.commit().await.map_err(failed("commit"))?;
            return Ok(false);
        };
        match raw.delete(&key).await {
            Ok(()) | Err(StorageError::NotFound) => {}
            Err(e) => return Err(e),
        }
        sqlx::query("DELETE FROM brocanth_files WHERE id = $1")
            .bind(id)
            .execute(tx.connection())
            .await
            .map_err(failed("delete an unclaimed file"))?;
        tx.commit().await.map_err(failed("commit"))?;
        Ok(true)
    }

    /// The store below the wrap of `name`.
    fn raw(&self, name: &str) -> Option<Arc<dyn Storage>> {
        self.stores
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|s| s.name == name)
            .map(|s| Arc::clone(&s.raw))
    }

    /// Removes the row of one object of `store`. Idempotent. `true` when a
    /// row went.
    ///
    /// # Errors
    /// [`StorageError::Backend`] when the database refused it.
    pub async fn forget(&self, store: &str, key: &ObjectKey) -> Result<bool, StorageError> {
        let mut tx = self.begin_writer().await?;
        let done = sqlx::query("DELETE FROM brocanth_files WHERE store = $1 AND address = $2")
            .bind(store)
            .bind(key.as_bytes().as_slice())
            .execute(tx.connection())
            .await
            .map_err(failed("forget a file"))?;
        tx.commit().await.map_err(failed("commit"))?;
        Ok(done.rows_affected() > 0)
    }

    /// One page of `store`, newest first, as `identity`.
    ///
    /// `scope` is a policy condition over the table's columns, ANDed into
    /// the same `WHERE` before `LIMIT`, so a page of an account with few
    /// rows among many is full, not short (D47). It can narrow the page;
    /// it cannot widen it to another store.
    ///
    /// # Errors
    /// [`StorageError::Backend`] when the database refused it.
    pub async fn page(
        &self,
        store: &str,
        query: &FilesQuery,
        scope: Option<&Condition>,
        identity: Option<&DbIdentity>,
    ) -> Result<FilesPage, StorageError> {
        let limit = query.limit.clamp(1, MAX_PAGE);
        // The total counts every page's rows, so no cursor; at most
        // `COUNT_CAP` of them, so the count costs no more than that.
        let mut sql = Sql::new(scope, store);
        filters(&mut sql, query);
        let count = format!(
            "SELECT count(*) FROM (SELECT 1 FROM brocanth_files WHERE {} LIMIT {}) AS matched",
            sql.conditions.join(" AND "),
            COUNT_CAP + 1
        );
        let counted: Vec<(i64,)> = self.fetch_as(&count, &sql.binds, identity).await?;
        let counted = counted
            .first()
            .map_or(0, |(n,)| u64::try_from(*n).unwrap_or(0));
        if let Some(cursor) = query.cursor {
            sql.and("id <", Value::Int(cursor));
        }
        // One more than the page, so "next" is not offered over nothing.
        let text = sql.select(&format!("ORDER BY id DESC LIMIT {}", limit + 1));
        let mut rows = self.fetch(&text, &sql.binds, identity).await?;
        let more = rows.len() > limit as usize;
        rows.truncate(limit as usize);
        let next = if more {
            rows.last().map(|r| r.id)
        } else {
            None
        };
        Ok(FilesPage {
            rows,
            next,
            total: counted.min(COUNT_CAP),
            more: counted > COUNT_CAP,
        })
    }

    /// The row `id` of `store`, as `identity`, when `scope` admits it. A
    /// row the scope refuses is `None`, the same as a missing row.
    ///
    /// # Errors
    /// [`StorageError::Backend`] when the database refused it.
    pub async fn get(
        &self,
        store: &str,
        id: i64,
        scope: Option<&Condition>,
        identity: Option<&DbIdentity>,
    ) -> Result<Option<FileRow>, StorageError> {
        let mut sql = Sql::new(scope, store);
        sql.and("id =", Value::Int(id));
        let text = sql.select("LIMIT 1");
        Ok(self.fetch(&text, &sql.binds, identity).await?.pop())
    }

    async fn fetch(
        &self,
        text: &str,
        binds: &[Value],
        identity: Option<&DbIdentity>,
    ) -> Result<Vec<FileRow>, StorageError> {
        self.fetch_as(text, binds, identity).await
    }

    async fn fetch_as<O>(
        &self,
        text: &str,
        binds: &[Value],
        identity: Option<&DbIdentity>,
    ) -> Result<Vec<O>, StorageError>
    where
        O: for<'r> FromRow<'r, PgRow> + Send + Unpin,
    {
        let mut query: QueryAs<'_, Postgres, O, PgArguments> =
            sqlx::query_as(AssertSqlSafe(text.to_string()));
        for value in binds {
            query = bind(query, value)?;
        }
        let mut tx = self.begin(identity).await?;
        let rows = query
            .fetch_all(tx.connection())
            .await
            .map_err(failed("read the files"))?;
        tx.commit().await.map_err(failed("commit"))?;
        Ok(rows)
    }
}

/// The filters of a page, every one but the cursor (D48).
fn filters(sql: &mut Sql, query: &FilesQuery) {
    {
        if let Some(owner) = &query.owner {
            sql.and("owner =", Value::Text(owner.clone()));
        }
        match &query.kind {
            Some(TypeFilter::Image) => sql.raw(&format!("content_type IN {INLINE_TYPES}")),
            Some(TypeFilter::Other) => sql.raw(&format!("content_type NOT IN {INLINE_TYPES}")),
            Some(TypeFilter::Exact(t)) => sql.and("content_type =", Value::Text(t.clone())),
            None => {}
        }
        if let Some(name) = query.name.as_deref().filter(|n| !n.is_empty()) {
            sql.and_then(
                "filename LIKE",
                Value::Text(like_prefix(name)),
                " ESCAPE '\\'",
            );
        }
        if let Some(after) = query.after {
            sql.and_then("created_at >= to_timestamp(", Value::Int(after), ")");
        }
        if let Some(before) = query.before {
            sql.and_then("created_at < to_timestamp(", Value::Int(before), ")");
        }
        if let Some(backfilled) = query.backfilled {
            sql.and("backfilled =", Value::Bool(backfilled));
        }
    }
}

impl FileIndex {
    /// The addresses of `store`'s rows whose first byte is `shard`, as the
    /// writer: what the reconcile compares with one shard of the bucket.
    ///
    /// # Errors
    /// [`StorageError::Backend`] when the database refused it.
    pub async fn addresses(
        &self,
        store: &str,
        shard: u8,
    ) -> Result<BTreeSet<ObjectKey>, StorageError> {
        let (low, high) = shard_range(shard);
        let mut tx = self.begin_writer().await?;
        let rows: Vec<Vec<u8>> = match high {
            Some(high) => {
                sqlx::query_scalar(
                    "SELECT address FROM brocanth_files \
                 WHERE store = $1 AND address >= $2 AND address < $3",
                )
                .bind(store)
                .bind(low)
                .bind(high)
                .fetch_all(tx.connection())
                .await
            }
            None => {
                sqlx::query_scalar(
                    "SELECT address FROM brocanth_files WHERE store = $1 AND address >= $2",
                )
                .bind(store)
                .bind(low)
                .fetch_all(tx.connection())
                .await
            }
        }
        .map_err(failed("read the addresses"))?;
        tx.commit().await.map_err(failed("commit"))?;
        Ok(rows.iter().filter_map(|bytes| key_of(bytes)).collect())
    }

    /// Every store name the rows name, as the writer. A name the project
    /// does not have is a store that was removed or renamed (§10.3).
    ///
    /// # Errors
    /// [`StorageError::Backend`] when the database refused it.
    pub async fn stores(&self) -> Result<Vec<String>, StorageError> {
        let mut tx = self.begin_writer().await?;
        let names = sqlx::query_scalar("SELECT DISTINCT store FROM brocanth_files ORDER BY store")
            .fetch_all(tx.connection())
            .await
            .map_err(failed("read the store names"))?;
        tx.commit().await.map_err(failed("commit"))?;
        Ok(names)
    }
}

/// `[x]` and `[x + 1]`: the range of `bytea` addresses that start with the
/// byte `x`. The last shard has no upper bound.
pub(crate) fn shard_range(shard: u8) -> (Vec<u8>, Option<Vec<u8>>) {
    (vec![shard], shard.checked_add(1).map(|next| vec![next]))
}

pub(crate) fn key_of(bytes: &[u8]) -> Option<ObjectKey> {
    let bytes: [u8; KEY_BYTES] = bytes.try_into().ok()?;
    Some(ObjectKey::from_bytes(bytes))
}

/// The statement `brocanth_files` holds for a store the project no longer
/// has: the reconcile prints it and never runs it (§10.3).
pub fn delete_store_statement(store: &str) -> String {
    format!(
        "DELETE FROM brocanth_files WHERE store = '{}'",
        store.replace('\'', "''")
    )
}

/// A `LIKE` pattern for the start of a name: `%`, `_` and `\` escaped.
fn like_prefix(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 1);
    for c in name.chars() {
        if matches!(c, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('%');
    out
}

/// A `SELECT` on the table: the scope's condition first, with its own
/// placeholders, then each filter with the next one.
struct Sql {
    conditions: Vec<String>,
    binds: Vec<Value>,
}

impl Sql {
    fn new(scope: Option<&Condition>, store: &str) -> Sql {
        let mut sql = Sql {
            conditions: Vec::new(),
            binds: Vec::new(),
        };
        if let Some(scope) = scope {
            sql.conditions.push(format!("({})", scope.sql()));
            sql.binds.extend(scope.binds().iter().cloned());
        }
        sql.and("store =", Value::Text(store.to_string()));
        sql
    }

    fn and(&mut self, left: &str, value: Value) {
        self.and_then(left, value, "");
    }

    fn and_then(&mut self, left: &str, value: Value, right: &str) {
        self.binds.push(value);
        self.conditions
            .push(format!("{left} ${}{right}", self.binds.len()));
    }

    fn raw(&mut self, condition: &str) {
        self.conditions.push(condition.to_string());
    }

    fn select(&self, tail: &str) -> String {
        format!(
            "SELECT id, store, address, size, content_type, filename, owner, \
             EXTRACT(EPOCH FROM created_at)::bigint AS created, backfilled \
             FROM brocanth_files WHERE {} {tail}",
            self.conditions.join(" AND ")
        )
    }
}

fn bind<'q, O>(
    query: QueryAs<'q, Postgres, O, PgArguments>,
    value: &Value,
) -> Result<QueryAs<'q, Postgres, O, PgArguments>, StorageError> {
    Ok(match value {
        Value::Null => query.bind(None::<String>),
        Value::Bool(b) => query.bind(*b),
        Value::Int(n) => query.bind(*n),
        Value::Float(f) => query.bind(*f),
        Value::Text(t) => query.bind(t.clone()),
        Value::Bytes(b) => query.bind(b.clone()),
        // No column of `brocanth_files` holds one, so a rule that binds one
        // compares it with nothing: refused rather than guessed.
        other => {
            return Err(StorageError::backend(format!(
                "[storage_index] a policy rule binds {other:?}, and no column of brocanth_files \
                 takes it\nhelp: write the files rule over `owner`, `store`, `content_type` or \
                 `backfilled`"
            )))
        }
    })
}

pub(crate) fn failed<E: std::fmt::Display>(what: &'static str) -> impl Fn(E) -> StorageError {
    move |e| StorageError::backend(format!("[storage_index] {what}: {e}"))
}
