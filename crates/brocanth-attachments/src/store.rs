//! [`Attachments`]: the table, and every read and write of it.
//!
//! Plain SQL through the pool the `db` module opened. Every value is a
//! bound parameter. Each call runs in one transaction, which takes its
//! locks in one order (`docs/attachments.md` A5):
//!
//! 1. the record, `FOR SHARE`, under the condition of its witness (A4);
//! 2. the field of the record, with a transaction-scoped advisory lock, so
//!    two appends do not take one position;
//! 3. each file's row in `brocanth_files`, `FOR UPDATE`, in address order:
//!    the lock the sweep takes before it deletes (D67).
//!
//! A file whose last attachment goes is released, `claimed_at = NULL` and
//! `put_at = now()`, in the same transaction. `storage-sweep --apply`
//! deletes it once `sweep_after` has passed.
//!
//! Under row-level security a call has two roles in its one transaction
//! (A16): step 1 runs as the request ([`Attachments::as_request`]), or as
//! the login role without one; then a `SET LOCAL ROLE` switch, and every
//! statement on `brocanth_attachments` and `brocanth_files` runs as the
//! files index's writer ([`FileIndex::writer`]). The lock of step 1 stays
//! to the commit.

use brocanth_db::sqlx::postgres::{PgArguments, PgRow};
use brocanth_db::sqlx::query::Query;
use brocanth_db::sqlx::{self, AssertSqlSafe, Postgres, Row as _};
use brocanth_db::{Db, DbError, DbIdentity, Tx};
use brocanth_policy::{Column as _, Condition, Entity, Value, Verified};
use brocanth_storage::index::FileIndex;
use brocanth_storage::{ContentType, ObjectInfo, ObjectKey, StorageError};
use std::sync::Arc;

use crate::field::{Field, Kind, Many};

/// The table.
pub const TABLE: &str = "brocanth_attachments";

/// The table and its index, idempotent. Run by the plugin's first readiness
/// check with `migrate`, or put it in a migration after
/// `brocanth_storage::index::SCHEMA`: the foreign key needs `brocanth_files`.
///
/// `(record_type, record_id, name, position)` is the order a field reads
/// in, and unique, so two rows never share a place. `(store, address)`
/// serves the count of a file's holders when one is detached.
pub const SCHEMA: &[&str] = &[
    r#"CREATE TABLE IF NOT EXISTS brocanth_attachments (
        id          bigserial   PRIMARY KEY,
        record_type text        NOT NULL,
        record_id   text        NOT NULL,
        name        text        NOT NULL,
        position    integer     NOT NULL,
        store       text        NOT NULL,
        address     bytea       NOT NULL,
        created_at  timestamptz NOT NULL DEFAULT now(),
        UNIQUE (record_type, record_id, name, position),
        FOREIGN KEY (store, address) REFERENCES brocanth_files (store, address)
            ON DELETE CASCADE
    )"#,
    "CREATE INDEX IF NOT EXISTS brocanth_attachments_file \
     ON brocanth_attachments (store, address)",
];

/// The statement that removes the table, which `brocanth remove
/// attachments` prints and never runs.
pub const DROP: &str = "DROP TABLE brocanth_attachments";

/// The advisory lock [`Attachments::migrate`] holds. The ASCII of
/// `brocatta`.
const MIGRATION_LOCK: i64 = 0x6272_6f63_6174_7461;

/// Why an attachment was not read or written.
#[derive(Debug, thiserror::Error)]
pub enum AttachError {
    /// The record is gone, or its policy refuses this person. One answer
    /// for both: the difference is a disclosure.
    #[error("not authorised: the record is gone, or its policy refuses this\nhelp: check the record with its policy again, then retry")]
    Denied,
    /// The file is not in the files index, or its bytes are gone.
    #[error("the file is gone from the store\nhelp: upload it again")]
    Gone,
    /// A [`Many`] field holds its most files already.
    #[error("the field `{name}` holds at most {max} files\nhelp: detach one first, or raise `Many::max`")]
    Full {
        /// The field.
        name: &'static str,
        /// Its most files.
        max: u32,
    },
    /// No store of that name is wrapped by the files index.
    #[error("no store `{0}` is wrapped by the files index\nhelp: name the store in `One::store` or `Many::store` as the storage plugin registers it")]
    NoStore(String),
    /// The record's key, or a value of its rule, is of a kind this table
    /// cannot hold or bind.
    #[error("[attachments] {0}")]
    Key(String),
    /// A rule did not compile: a programming error.
    #[error("[attachments] the record's rule does not compile: {0}")]
    Policy(#[from] brocanth_policy::CompileError),
    /// The store refused the upload or a read.
    #[error("{0}")]
    Storage(#[from] StorageError),
    /// The database refused a statement.
    #[error("[attachments] {0}")]
    Database(#[from] sqlx::Error),
    /// The transaction did not begin or commit.
    #[error("[attachments] {0}")]
    Transaction(#[from] DbError),
}

/// Where a new attachment's bytes come from (A8).
#[derive(Clone, Debug)]
pub enum Source {
    /// Bytes from a form, put into the field's store through the files
    /// index.
    Upload {
        /// The file.
        bytes: Vec<u8>,
        /// Its name, its declared type and who uploads it.
        info: ObjectInfo,
    },
    /// A file the index knows already: an upload of `POST /files`, by the
    /// address its token names.
    Stored(ObjectKey),
}

impl Source {
    /// An uploaded file, with the name and the type the browser sent. The
    /// store sniffs the type it keeps from the bytes.
    pub fn upload(bytes: impl Into<Vec<u8>>, filename: &str, declared_type: &str) -> Source {
        let mut info = ObjectInfo::new();
        if !filename.is_empty() {
            info = info.with_filename(filename);
        }
        if !declared_type.is_empty() {
            info = info.with_declared_type(declared_type);
        }
        Source::Upload {
            bytes: bytes.into(),
            info,
        }
    }

    /// A file in the field's store already, by its address.
    pub fn stored(key: ObjectKey) -> Source {
        Source::Stored(key)
    }

    /// The account that uploads, which the files index records as the
    /// file's owner. No effect on a stored file.
    #[must_use]
    pub fn owned_by(self, account: impl Into<String>) -> Source {
        match self {
            Source::Upload { bytes, info } => Source::Upload {
                bytes,
                info: info.with_owner(account),
            },
            stored => stored,
        }
    }
}

/// One attached file, with what the files index knows of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attachment {
    /// Its id: what a detach or a replace names.
    pub id: i64,
    /// The field.
    pub name: String,
    /// Its place in the field, from 0. Gaps after a detach; the order holds.
    pub position: i32,
    /// The store the file is in.
    pub store: String,
    /// The file's address.
    pub key: ObjectKey,
    /// The name of the first upload of these bytes.
    pub filename: Option<String>,
    /// The media type the store sniffed.
    pub content_type: String,
    /// The size in bytes.
    pub size: i64,
    /// When it was attached, in seconds since 1970-01-01 UTC.
    pub created_at: i64,
}

impl Attachment {
    /// Whether the file is an image a preset renders. An AVIF shows inline
    /// but has no variant; any other file has none (A9).
    pub fn is_image(&self) -> bool {
        ContentType::parse(&self.content_type).is_some_and(|t| t.is_image())
    }

    /// What a link shows: the file name, or the address when it has none.
    pub fn label(&self) -> String {
        self.filename
            .clone()
            .unwrap_or_else(|| self.key.to_hex()[..12].to_string())
    }
}

/// The attachments of every model, on the `db` pool, over the files index.
///
/// Every method checks the owning record: a write consumes its
/// [`Verified`] (the update rule), a read takes its read rule. A caller
/// that checked the record itself, such as the admin, uses
/// [`Attachments::trusted`].
///
/// Under row-level security, the rows are written as the files index's
/// writer, and the record is checked as the request: give its identity
/// with [`Attachments::as_request`] when the record's table has policies
/// (`docs/attachments.md` A16 to A20).
#[derive(Clone)]
pub struct Attachments {
    db: Db,
    index: FileIndex,
    /// Who the record check runs as: the request, or the login role.
    request: Option<Arc<DbIdentity>>,
}

impl std::fmt::Debug for Attachments {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Attachments")
            .field("index", &self.index)
            .field(
                "request",
                &self.request.as_ref().and_then(|r| r.role_name()),
            )
            .finish_non_exhaustive()
    }
}

/// How a call knows the record may be touched.
enum Check {
    /// `SELECT 1 FROM <table> WHERE <key> = $n AND (<condition>) FOR SHARE`.
    Rule {
        table: &'static str,
        key: &'static str,
        id: Value,
        condition: Condition,
    },
    /// The caller checked it.
    Trusted,
}

/// What a write does once the record is checked and the field locked.
enum Op {
    Attach(Source),
    Replace(i64, Source),
    Detach(i64),
    DetachAll,
}

/// The field, as the store reads it.
#[derive(Clone, Copy)]
struct Spec {
    name: &'static str,
    store: &'static str,
    kind: Kind,
}

impl Spec {
    fn of<E: Entity, F: Field<E>>(field: &F) -> Spec {
        Spec {
            name: field.name(),
            store: field.store(),
            kind: field.kind(),
        }
    }
}

/// A write's answer.
enum Done {
    Attached(Attachment),
    Detached(u64),
}

impl Attachments {
    /// The attachments over `db`, with the files index `index`. The index
    /// wraps each store an upload goes to.
    pub fn new(db: Db, index: FileIndex) -> Attachments {
        Attachments {
            db,
            index,
            request: None,
        }
    }

    /// This store, with the record checks run as `identity`: the
    /// request's, for a record whose table has row-level security, so the
    /// record's database policy filters the check too (A16, A19). The rows
    /// are still written as the files index's writer.
    ///
    /// Without it, the record is checked as the login role: right for a
    /// table with no row-level security, such as the auth accounts (A20).
    #[must_use]
    pub fn as_request(&self, identity: DbIdentity) -> Attachments {
        Attachments {
            request: Some(Arc::new(identity)),
            ..self.clone()
        }
    }

    /// A transaction for one call, as the request when one is given.
    async fn begin(&self) -> Result<Tx<'static>, AttachError> {
        let mut tx = self.db.begin().await?;
        if let Some(identity) = &self.request {
            tx.assume(identity).await?;
        }
        Ok(tx)
    }

    /// After the record check: every later statement runs as the files
    /// index's writer, or as the login role without one (A16). A second
    /// `assume` replaces the first, settings and all.
    async fn to_writer(&self, tx: &mut Tx<'static>) -> Result<(), AttachError> {
        match (self.index.writer(), &self.request) {
            (Some(writer), _) => tx.assume(writer).await?,
            (None, Some(_)) => tx.assume(&DbIdentity::new()).await?,
            (None, None) => {}
        }
        Ok(())
    }

    /// The files index.
    pub fn index(&self) -> &FileIndex {
        &self.index
    }

    /// Runs the files index's schema, then [`SCHEMA`], under an advisory
    /// lock, so two instances that boot together take turns.
    ///
    /// # Errors
    /// [`AttachError::Database`] when a statement fails.
    pub async fn migrate(&self) -> Result<(), AttachError> {
        self.index.migrate().await?;
        let mut tx = self.db.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(MIGRATION_LOCK)
            .execute(tx.connection())
            .await?;
        for statement in SCHEMA {
            sqlx::query(*statement).execute(tx.connection()).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// One read of the table, as the writer, for a readiness check.
    ///
    /// # Errors
    /// [`AttachError::Database`] when the table is not there or the writer
    /// may not read it.
    pub async fn probe(&self) -> Result<(), AttachError> {
        let mut tx = self.db.begin().await?;
        self.to_writer(&mut tx).await?;
        sqlx::query("SELECT 1 FROM brocanth_attachments LIMIT 1")
            .fetch_optional(tx.connection())
            .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Asks `rule` about record `id` on this pool, as the request when
    /// [`Attachments::as_request`] gave one, and answers its witness: the
    /// update check a write consumes. A helper for a page that has no
    /// other way to run the admission; any [`Verified`] does.
    ///
    /// # Errors
    /// [`AttachError::Denied`] when the record is gone or the rule refuses
    /// it, [`AttachError::Policy`] when the rule does not compile.
    pub async fn admit<E: Entity>(
        &self,
        rule: &brocanth_policy::Pred<E::Column>,
        id: impl Into<Value>,
    ) -> Result<Verified<E>, AttachError> {
        let admission = rule.admission::<E>(brocanth_policy::Dialect::Postgres, id)?;
        let mut query = sqlx::query(AssertSqlSafe(admission.query().sql().to_string()));
        for value in admission.query().binds() {
            query = bind(query, value)?;
        }
        let mut tx = self.begin().await?;
        let rows = query.fetch_all(tx.connection()).await?;
        tx.commit().await?;
        admission
            .resolve(rows.len())
            .map_err(|_| AttachError::Denied)
    }

    /// Attaches a file to the record the witness is about. On a [`One`]
    /// field it replaces the file the record held; on a [`Many`] field it
    /// goes last, and one past [`Many::max`] is [`AttachError::Full`].
    ///
    /// The witness is the record's update check: its condition is checked
    /// again inside the transaction (A4).
    ///
    /// [`One`]: crate::One
    ///
    /// # Errors
    /// [`AttachError::Denied`] when the record stopped matching its rule,
    /// [`AttachError::Gone`] for a stored file the index does not know,
    /// and the store's or the database's refusal.
    pub async fn attach<E: Entity, F: Field<E>>(
        &self,
        field: &F,
        record: Verified<E>,
        source: Source,
    ) -> Result<Attachment, AttachError> {
        let (check, id) = rule(record);
        match self
            .write::<E>(check, &id, Spec::of(field), Op::Attach(source))
            .await?
        {
            Done::Attached(a) => Ok(a),
            Done::Detached(_) => unreachable!("an attach attaches"),
        }
    }

    /// Puts a new file in the place of attachment `id` of a [`Many`]
    /// field: same id, same position. The old file is released.
    ///
    /// # Errors
    /// As [`Attachments::attach`]; [`AttachError::Denied`] too when the
    /// record holds no attachment `id` in this field.
    pub async fn replace<E: Entity>(
        &self,
        field: &Many<E>,
        record: Verified<E>,
        id: i64,
        source: Source,
    ) -> Result<Attachment, AttachError> {
        let (check, record_id) = rule(record);
        match self
            .write::<E>(check, &record_id, Spec::of(field), Op::Replace(id, source))
            .await?
        {
            Done::Attached(a) => Ok(a),
            Done::Detached(_) => unreachable!("a replace attaches"),
        }
    }

    /// Detaches attachment `id` from the record. `false` when the record
    /// holds no such attachment in this field. The file is released when
    /// no other row holds it, for the sweep (A5).
    ///
    /// # Errors
    /// [`AttachError::Denied`] when the record stopped matching its rule.
    pub async fn detach<E: Entity, F: Field<E>>(
        &self,
        field: &F,
        record: Verified<E>,
        id: i64,
    ) -> Result<bool, AttachError> {
        let (check, record_id) = rule(record);
        match self
            .write::<E>(check, &record_id, Spec::of(field), Op::Detach(id))
            .await?
        {
            Done::Detached(n) => Ok(n > 0),
            Done::Attached(_) => unreachable!("a detach detaches"),
        }
    }

    /// Detaches every file of every field of the record, before the record
    /// is deleted (A15). Borrows the witness, so the delete takes it next.
    /// The number of files detached.
    ///
    /// # Errors
    /// [`AttachError::Denied`] when the record stopped matching its rule.
    pub async fn detach_all<E: Entity>(&self, record: &Verified<E>) -> Result<u64, AttachError> {
        let check = Check::Rule {
            table: E::TABLE.as_str(),
            key: E::PRIMARY_KEY.name(),
            id: record.id().clone(),
            condition: record.condition().clone(),
        };
        let id = record.id().clone();
        let all = Spec {
            name: "",
            store: "",
            kind: Kind::One,
        };
        match self.write::<E>(check, &id, all, Op::DetachAll).await? {
            Done::Detached(n) => Ok(n),
            Done::Attached(_) => unreachable!("a detach detaches"),
        }
    }

    /// The files of `field` on record `id`, in order, when the read rule
    /// `read` admits the record.
    ///
    /// # Errors
    /// [`AttachError::Denied`] when the record is gone or the rule refuses
    /// it.
    pub async fn list<E: Entity, F: Field<E>>(
        &self,
        field: &F,
        id: impl Into<Value>,
        read: &Condition,
    ) -> Result<Vec<Attachment>, AttachError> {
        let id = id.into();
        let check = Check::Rule {
            table: E::TABLE.as_str(),
            key: E::PRIMARY_KEY.name(),
            id: id.clone(),
            condition: read.clone(),
        };
        self.read::<E>(check, &id, field.name()).await
    }

    /// The one file of `field` on record `id`, or `None`, when `read`
    /// admits the record.
    ///
    /// # Errors
    /// As [`Attachments::list`].
    pub async fn one<E: Entity>(
        &self,
        field: &crate::One<E>,
        id: impl Into<Value>,
        read: &Condition,
    ) -> Result<Option<Attachment>, AttachError> {
        Ok(self.list(field, id, read).await?.into_iter().next())
    }

    /// The same calls with no policy check, for a caller that checked the
    /// record with its own rules: the admin's page under a record, a job
    /// that the application started.
    pub fn trusted(&self) -> Trusted<'_> {
        Trusted { inner: self }
    }

    async fn read<E: Entity>(
        &self,
        check: Check,
        id: &Value,
        name: &str,
    ) -> Result<Vec<Attachment>, AttachError> {
        let record_id = key_text(id)?;
        let mut tx = self.begin().await?;
        admit(&mut tx, &check, false).await?;
        self.to_writer(&mut tx).await?;
        let rows = sqlx::query(AssertSqlSafe(format!(
            "{SELECT} WHERE a.record_type = $1 AND a.record_id = $2 AND a.name = $3 \
             ORDER BY a.position"
        )))
        .bind(E::TABLE.as_str())
        .bind(&record_id)
        .bind(name)
        .fetch_all(tx.connection())
        .await?;
        tx.commit().await?;
        rows.iter().map(attachment).collect()
    }

    async fn write<E: Entity>(
        &self,
        check: Check,
        id: &Value,
        field: Spec,
        op: Op,
    ) -> Result<Done, AttachError> {
        let record_type = E::TABLE.as_str();
        let record_id = key_text(id)?;
        // The bytes first, outside the transaction: an upload can be slow,
        // and the row it writes is unclaimed until the link below (A8).
        let new_key = match &op {
            Op::Attach(source) | Op::Replace(_, source) => Some(self.put(field, source).await?),
            Op::Detach(_) | Op::DetachAll => None,
        };
        let mut tx = self.begin().await?;
        admit(&mut tx, &check, true).await?;
        self.to_writer(&mut tx).await?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            // The key last: the table and the field are identifiers, so the
            // text names one field of one record.
            .bind(format!("{record_type}/{}/{record_id}", field.name))
            .execute(tx.connection())
            .await?;

        // The rows this write takes out of the field.
        let leaving: Vec<(i64, String, ObjectKey, i32)> = match &op {
            Op::Attach(_) if field.kind == Kind::One => {
                held(&mut tx, record_type, &record_id, Some(field.name), None).await?
            }
            Op::Attach(_) => Vec::new(),
            Op::Replace(id, _) | Op::Detach(id) => {
                held(
                    &mut tx,
                    record_type,
                    &record_id,
                    Some(field.name),
                    Some(*id),
                )
                .await?
            }
            Op::DetachAll => held(&mut tx, record_type, &record_id, None, None).await?,
        };
        if matches!(op, Op::Replace(..)) && leaving.is_empty() {
            return Err(AttachError::Denied);
        }

        // Every file this write touches, locked in one order: the sweep
        // takes the same row lock before it deletes (D67).
        let mut files: Vec<(String, ObjectKey)> = leaving
            .iter()
            .map(|(_, store, key, _)| (store.clone(), *key))
            .collect();
        if let Some(key) = new_key {
            files.push((field.store.to_string(), key));
        }
        files.sort_by(|a, b| (a.0.as_str(), a.1.as_bytes()).cmp(&(b.0.as_str(), b.1.as_bytes())));
        files.dedup();
        for (store, key) in &files {
            let found = sqlx::query(
                "SELECT 1 FROM brocanth_files WHERE store = $1 AND address = $2 FOR UPDATE",
            )
            .bind(store)
            .bind(key.as_bytes().as_slice())
            .fetch_optional(tx.connection())
            .await?;
            let new = new_key.as_ref() == Some(key) && store == field.store;
            if found.is_none() && new {
                return Err(AttachError::Gone);
            }
        }

        let done = match op {
            Op::Attach(_) => {
                let key = new_key.expect("an attach has a file");
                self.check_bytes(field.store, &key).await?;
                for (id, ..) in &leaving {
                    delete_row(&mut tx, *id).await?;
                }
                let position: i32 = match field.kind {
                    Kind::One => 0,
                    Kind::Many(max) => {
                        let (count, next): (i64, i32) = sqlx::query_as(
                            "SELECT count(*), COALESCE(max(position) + 1, 0) \
                             FROM brocanth_attachments \
                             WHERE record_type = $1 AND record_id = $2 AND name = $3",
                        )
                        .bind(record_type)
                        .bind(&record_id)
                        .bind(field.name)
                        .fetch_one(tx.connection())
                        .await?;
                        if count >= i64::from(max) {
                            return Err(AttachError::Full {
                                name: field.name,
                                max,
                            });
                        }
                        next
                    }
                };
                let id: i64 = sqlx::query_scalar(
                    "INSERT INTO brocanth_attachments \
                     (record_type, record_id, name, position, store, address) \
                     VALUES ($1, $2, $3, $4, $5, $6) RETURNING id",
                )
                .bind(record_type)
                .bind(&record_id)
                .bind(field.name)
                .bind(position)
                .bind(field.store)
                .bind(key.as_bytes().as_slice())
                .fetch_one(tx.connection())
                .await?;
                claim(&mut tx, field.store, &key).await?;
                Done::Attached(by_id(&mut tx, id).await?)
            }
            Op::Replace(id, _) => {
                let key = new_key.expect("a replace has a file");
                self.check_bytes(field.store, &key).await?;
                sqlx::query(
                    "UPDATE brocanth_attachments SET store = $2, address = $3, created_at = now() \
                     WHERE id = $1",
                )
                .bind(id)
                .bind(field.store)
                .bind(key.as_bytes().as_slice())
                .execute(tx.connection())
                .await?;
                claim(&mut tx, field.store, &key).await?;
                Done::Attached(by_id(&mut tx, id).await?)
            }
            Op::Detach(_) | Op::DetachAll => {
                for (id, ..) in &leaving {
                    delete_row(&mut tx, *id).await?;
                }
                Done::Detached(leaving.len() as u64)
            }
        };
        // After the link and the deletes, each file that left: released
        // when no row holds it now. The count runs after the lock, so it
        // sees an attach that committed while this write waited (A5).
        for (_, store, key, _) in &leaving {
            release(&mut tx, store, key).await?;
        }
        tx.commit().await?;
        Ok(done)
    }

    /// The bytes of a new attachment, put through the files index, or the
    /// address of a stored one.
    async fn put(&self, field: Spec, source: &Source) -> Result<ObjectKey, AttachError> {
        match source {
            Source::Stored(key) => Ok(*key),
            Source::Upload { bytes, info } => {
                let store = self
                    .index
                    .store(field.store)
                    .ok_or_else(|| AttachError::NoStore(field.store.to_string()))?;
                Ok(store.put(bytes, info).await?)
            }
        }
    }

    /// The object behind a locked row is there: a sweep that failed half
    /// way may have left a row with no bytes.
    async fn check_bytes(&self, store: &str, key: &ObjectKey) -> Result<(), AttachError> {
        let found = self
            .index
            .store(store)
            .ok_or_else(|| AttachError::NoStore(store.to_string()))?;
        match found.exists(key).await? {
            true => Ok(()),
            false => Err(AttachError::Gone),
        }
    }
}

/// The calls of [`Attachments`] for a caller that checked the record with
/// its own rules. See [`Attachments::trusted`].
#[derive(Clone, Copy)]
pub struct Trusted<'a> {
    inner: &'a Attachments,
}

impl std::fmt::Debug for Trusted<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Trusted")
    }
}

impl Trusted<'_> {
    /// [`Attachments::attach`] on record `id`, with no policy check.
    ///
    /// # Errors
    /// As [`Attachments::attach`], without `Denied`.
    pub async fn attach<E: Entity, F: Field<E>>(
        &self,
        field: &F,
        id: impl Into<Value>,
        source: Source,
    ) -> Result<Attachment, AttachError> {
        let id = id.into();
        match self
            .inner
            .write::<E>(Check::Trusted, &id, Spec::of(field), Op::Attach(source))
            .await?
        {
            Done::Attached(a) => Ok(a),
            Done::Detached(_) => unreachable!("an attach attaches"),
        }
    }

    /// [`Attachments::detach`] on record `id`, with no policy check.
    ///
    /// # Errors
    /// The database's refusal.
    pub async fn detach<E: Entity, F: Field<E>>(
        &self,
        field: &F,
        id: impl Into<Value>,
        attachment: i64,
    ) -> Result<bool, AttachError> {
        let id = id.into();
        match self
            .inner
            .write::<E>(Check::Trusted, &id, Spec::of(field), Op::Detach(attachment))
            .await?
        {
            Done::Detached(n) => Ok(n > 0),
            Done::Attached(_) => unreachable!("a detach detaches"),
        }
    }

    /// [`Attachments::list`] on record `id`, with no policy check.
    ///
    /// # Errors
    /// The database's refusal.
    pub async fn list<E: Entity, F: Field<E>>(
        &self,
        field: &F,
        id: impl Into<Value>,
    ) -> Result<Vec<Attachment>, AttachError> {
        let id = id.into();
        self.inner
            .read::<E>(Check::Trusted, &id, field.name())
            .await
    }
}

/// The witness, as the check it carries and the record's key.
fn rule<E: Entity>(record: Verified<E>) -> (Check, Value) {
    let (id, condition) = record.release();
    (
        Check::Rule {
            table: E::TABLE.as_str(),
            key: E::PRIMARY_KEY.name(),
            id: id.clone(),
            condition,
        },
        id,
    )
}

/// The record under its rule, or [`AttachError::Denied`]. `FOR SHARE` on a
/// write, so the record cannot change under the link (A4).
async fn admit(tx: &mut Tx<'static>, check: &Check, write: bool) -> Result<(), AttachError> {
    let Check::Rule {
        table,
        key,
        id,
        condition,
    } = check
    else {
        return Ok(());
    };
    let n = condition.binds().len() + 1;
    let lock = if write { " FOR SHARE" } else { "" };
    let sql = format!(
        "SELECT 1 FROM \"{table}\" WHERE \"{table}\".\"{key}\" = ${n} AND ({}) LIMIT 1{lock}",
        condition.sql()
    );
    let mut query = sqlx::query(AssertSqlSafe(sql));
    for value in condition.binds() {
        query = bind(query, value)?;
    }
    query = bind(query, id)?;
    match query.fetch_optional(tx.connection()).await? {
        Some(_) => Ok(()),
        None => Err(AttachError::Denied),
    }
}

/// The record's key as the table holds it (A14).
fn key_text(id: &Value) -> Result<String, AttachError> {
    match id {
        Value::Int(n) => Ok(n.to_string()),
        Value::Text(t) => Ok(t.clone()),
        Value::Uuid(b) => Ok(sqlx::types::Uuid::from_bytes(*b).to_string()),
        other => Err(AttachError::Key(format!(
            "a record key {other:?} has no text form here\nhelp: key the model by an integer, \
             a text or a UUID"
        ))),
    }
}

fn bind<'q>(
    query: Query<'q, Postgres, PgArguments>,
    value: &Value,
) -> Result<Query<'q, Postgres, PgArguments>, AttachError> {
    Ok(match value {
        Value::Null => query.bind(None::<String>),
        Value::Bool(b) => query.bind(*b),
        Value::Int(n) => query.bind(*n),
        Value::Float(f) => query.bind(*f),
        Value::Text(t) => query.bind(t.clone()),
        Value::Bytes(b) => query.bind(b.clone()),
        Value::Uuid(b) => query.bind(sqlx::types::Uuid::from_bytes(*b)),
        Value::Timestamptz(micros) => query.bind(sqlx::types::chrono::DateTime::<
            sqlx::types::chrono::Utc,
        >::from_timestamp_micros(*micros)),
        // A day as a SQL `date`, never a `timestamptz`: the comparison then
        // takes no time zone (docs/tanstack.md T123).
        Value::Date(days) => query.bind(
            sqlx::types::chrono::DateTime::<sqlx::types::chrono::Utc>::from_timestamp(
                i64::from(*days) * 86_400,
                0,
            )
            .map(|t| t.date_naive()),
        ),
    })
}

/// The rows of a record: of one field, or of all; one row, or all.
async fn held(
    tx: &mut Tx<'static>,
    record_type: &str,
    record_id: &str,
    name: Option<&str>,
    id: Option<i64>,
) -> Result<Vec<(i64, String, ObjectKey, i32)>, AttachError> {
    let rows = sqlx::query(
        "SELECT id, store, address, position FROM brocanth_attachments \
         WHERE record_type = $1 AND record_id = $2 \
         AND ($3::text IS NULL OR name = $3) AND ($4::bigint IS NULL OR id = $4) \
         ORDER BY id FOR UPDATE",
    )
    .bind(record_type)
    .bind(record_id)
    .bind(name)
    .bind(id)
    .fetch_all(tx.connection())
    .await?;
    rows.iter()
        .map(|row| {
            let address: Vec<u8> = row.try_get("address")?;
            Ok((
                row.try_get("id")?,
                row.try_get("store")?,
                key_of(&address)?,
                row.try_get("position")?,
            ))
        })
        .collect()
}

async fn delete_row(tx: &mut Tx<'static>, id: i64) -> Result<(), AttachError> {
    sqlx::query("DELETE FROM brocanth_attachments WHERE id = $1")
        .bind(id)
        .execute(tx.connection())
        .await?;
    Ok(())
}

/// The file is taken: the sweep never deletes it (D66).
async fn claim(tx: &mut Tx<'static>, store: &str, key: &ObjectKey) -> Result<(), AttachError> {
    sqlx::query(
        "UPDATE brocanth_files SET claimed_at = COALESCE(claimed_at, now()) \
         WHERE store = $1 AND address = $2",
    )
    .bind(store)
    .bind(key.as_bytes().as_slice())
    .execute(tx.connection())
    .await?;
    Ok(())
}

/// The file goes back to the sweep when no attachment holds it: its last
/// put is now, so it stays for `sweep_after` (A5, A6).
async fn release(tx: &mut Tx<'static>, store: &str, key: &ObjectKey) -> Result<(), AttachError> {
    sqlx::query(
        "UPDATE brocanth_files SET claimed_at = NULL, put_at = now() \
         WHERE store = $1 AND address = $2 AND NOT EXISTS ( \
             SELECT 1 FROM brocanth_attachments a WHERE a.store = $1 AND a.address = $2)",
    )
    .bind(store)
    .bind(key.as_bytes().as_slice())
    .execute(tx.connection())
    .await?;
    Ok(())
}

const SELECT: &str = "SELECT a.id, a.name, a.position, a.store, a.address, f.filename, \
     f.content_type, f.size, EXTRACT(EPOCH FROM a.created_at)::bigint AS created \
     FROM brocanth_attachments a \
     JOIN brocanth_files f ON f.store = a.store AND f.address = a.address";

async fn by_id(tx: &mut Tx<'static>, id: i64) -> Result<Attachment, AttachError> {
    let row = sqlx::query(AssertSqlSafe(format!("{SELECT} WHERE a.id = $1")))
        .bind(id)
        .fetch_one(tx.connection())
        .await?;
    attachment(&row)
}

fn attachment(row: &PgRow) -> Result<Attachment, AttachError> {
    let address: Vec<u8> = row.try_get("address")?;
    Ok(Attachment {
        id: row.try_get("id")?,
        name: row.try_get("name")?,
        position: row.try_get("position")?,
        store: row.try_get("store")?,
        key: key_of(&address)?,
        filename: row.try_get("filename")?,
        content_type: row.try_get("content_type")?,
        size: row.try_get("size")?,
        created_at: row.try_get("created")?,
    })
}

fn key_of(address: &[u8]) -> Result<ObjectKey, AttachError> {
    let bytes: [u8; brocanth_storage::KEY_BYTES] = address
        .try_into()
        .map_err(|_| AttachError::Key("an address is not 32 bytes".to_string()))?;
    Ok(ObjectKey::from_bytes(bytes))
}
