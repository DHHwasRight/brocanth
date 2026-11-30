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

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, OnceLock};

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
        UNIQUE (store, address)
    )"#,
    "CREATE INDEX IF NOT EXISTS brocanth_files_store ON brocanth_files (store, id DESC)",
    "CREATE INDEX IF NOT EXISTS brocanth_files_owner ON brocanth_files (owner, id DESC)",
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

    /// Whether the object may show inline: a sniffed raster image.
    pub fn is_image(&self) -> bool {
        crate::meta::ContentType::parse(&self.content_type).is_some_and(|t| t.is_safe_to_inline())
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

/// One page, newest first. No total: a count under row-level security on
/// a large table is a scan per page view (D48).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "admin", derive(serde::Serialize, serde::Deserialize))]
pub struct FilesPage {
    /// The rows.
    pub rows: Vec<FileRow>,
    /// The cursor of the next page, or `None` on the last one.
    pub next: Option<i64>,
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
        let wrapped: Arc<dyn Storage> = Arc::new(Indexed::new(store, name, self.clone()));
        let mut stores = self.stores.lock().unwrap_or_else(|e| e.into_inner());
        stores.retain(|s| s.name != name);
        stores.push(Registered {
            name: name.to_string(),
            store: Arc::clone(&wrapped),
            inventory,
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
        let done = sqlx::query(
            "INSERT INTO brocanth_files \
             (store, address, size, content_type, filename, owner, backfilled) \
             VALUES ($1, $2, $3, $4, $5, $6, $7) \
             ON CONFLICT (store, address) DO NOTHING",
        )
        .bind(store)
        .bind(meta.key.as_bytes().as_slice())
        .bind(i64::try_from(meta.size).unwrap_or(i64::MAX))
        .bind(meta.content_type.as_str())
        .bind(meta.filename.as_ref().map(|f| f.as_str()))
        .bind(owner)
        .bind(backfilled)
        .execute(tx.connection())
        .await
        .map_err(failed("record a file"))?;
        tx.commit().await.map_err(failed("commit"))?;
        Ok(done.rows_affected() == 1)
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
        let mut sql = Sql::new(scope, store);
        if let Some(cursor) = query.cursor {
            sql.and("id <", Value::Int(cursor));
        }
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
        Ok(FilesPage { rows, next })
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
        let mut query: QueryAs<'_, Postgres, FileRow, PgArguments> =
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

fn bind<'q>(
    query: QueryAs<'q, Postgres, FileRow, PgArguments>,
    value: &Value,
) -> Result<QueryAs<'q, Postgres, FileRow, PgArguments>, StorageError> {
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
