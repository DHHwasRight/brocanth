#![doc = include_str!("../README.md")]
//!
//! # Design notes
//!
//! The Postgres backend.
//!
//! Postgres can do things SQS and JetStream cannot: join against application
//! tables, hold an unbounded unique key, delete a pending job by id, count
//! exactly. This adapter exposes those through [`Capabilities`] and nowhere
//! else, so an application that depends on one is told at boot that it
//! cannot move, rather than finding out during the migration.
//!
//! The schema is in `schema.sql` and every storage parameter in it is
//! argued for in a comment beside it.

#![forbid(unsafe_code)]

mod inspect;
mod outbox;
mod partitions;
mod tx;

pub use outbox::PgOutbox;
pub use partitions::{drop_archive_partitions_before, ensure_archive_partitions};
pub use tx::Tx;

use std::time::{Duration, SystemTime};

use brocanth_queue::{
    Backend, BackendError, Capabilities, ClaimRequest, Claimed, JobFailure, JobId, LeaseRef,
    LeaseState, NewJob, Pushed, Settle, Unclaimed, UniquenessKind, UniquenessSupport,
};
use chrono::{DateTime, Utc};
// Every dynamic fragment in this file is a table name from the closed
// `Table` enum, which returns a `&'static str`. Nothing a caller supplies
// ever reaches a statement as text: the arguments are all bind parameters.
// `AssertSqlSafe` records that audit where sqlx asks for it.
use sqlx::{AssertSqlSafe, PgPool, Row};

/// The DDL. Apply it with [`migrate`].
pub const SCHEMA: &str = include_str!("schema.sql");

/// How many days of archive partitions to keep ahead of today.
///
/// The margin has to be more than one day. A partition is created by the
/// sweep, the sweep runs in a worker, and a worker can be stopped for a
/// deploy at midnight; two spare days means an insert still has somewhere to
/// go after a day with no sweep at all.
const PARTITIONS_AHEAD: i64 = 2;

/// The advisory lock [`migrate`] holds: the eight ASCII bytes of
/// `brocqueu`, read as a big-endian `i64`, so the row in `pg_locks` reads
/// back as text. `brocanth-jobs` uses `brocjobs`, `brocanth-cache`
/// `brocache`: each schema has its own key.
const MIGRATION_LOCK: i64 = i64::from_be_bytes(*b"brocqueu");

/// Create the tables if they are not there.
///
/// Safe to call from several processes at once. `CREATE TABLE IF NOT
/// EXISTS` checks the catalogue and creates in two steps, so two sessions
/// on an empty schema both create and the loser fails on
/// `pg_class_relname_nsp_index`. The statements run in one transaction
/// under an advisory lock, so the second session waits and then finds the
/// tables.
pub async fn migrate(pool: &PgPool) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(MIGRATION_LOCK)
        .execute(&mut *tx)
        .await?;
    for statement in SCHEMA.split(";\n") {
        let s = statement.trim();
        if s.is_empty() || s.lines().all(|l| l.trim_start().starts_with("--")) {
            continue;
        }
        sqlx::query(s).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    partitions::ensure_archive_partitions(pool, PARTITIONS_AHEAD).await?;
    Ok(())
}

pub(crate) fn err(e: sqlx::Error) -> BackendError {
    match &e {
        sqlx::Error::PoolTimedOut | sqlx::Error::Io(_) | sqlx::Error::PoolClosed => {
            BackendError::Unavailable(e.to_string())
        }
        _ => BackendError::Other(e.to_string()),
    }
}

pub(crate) fn uniqueness_text(u: UniquenessKind) -> &'static str {
    match u {
        UniquenessKind::None => "none",
        UniquenessKind::UntilSuccess => "until_success",
        UniquenessKind::Window(_) => "window",
    }
}

/// How far in the future an instant is, from the caller's own clock.
///
/// Every statement in this adapter writes `now() + make_interval(..)` and
/// never a timestamp the client computed. The two clocks are not the same
/// clock: workers run on different machines, and a server that is a few
/// milliseconds behind makes a job that was enqueued with no delay
/// invisible until the difference passes. The symptom is a queue that is
/// mysteriously slow to pick up new work and perfectly fine under load.
///
/// So a client instant becomes a duration here, and the server turns it
/// back into an instant on its own clock. Nothing compares the two.
///
/// An insert that can run inside a transaction adds the duration to
/// `clock_timestamp()`, not to `now()`. `now()` is the moment the
/// transaction began, which is before the client measured the duration: a
/// delayed job then becomes due early, by the age of the transaction. For
/// `push` that age is at least the round trip of its `BEGIN`; for an
/// application's transaction it has no bound. `clock_timestamp()` is read
/// when the statement runs, after the client measured, so the job is never
/// due before the instant the caller asked for.
fn delay_secs(t: SystemTime) -> f64 {
    t.duration_since(SystemTime::now())
        .unwrap_or(Duration::ZERO)
        .as_secs_f64()
}

/// Which table a [`PgQueue`] works on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Table {
    /// `queue_bulk`, the lane that can move to another backend.
    Bulk,
    /// `queue_tx`, the lane that never moves. A worker reads it with the
    /// same code; only the enqueue differs, and that is the whole point.
    Transactional,
}

impl Table {
    fn name(self) -> &'static str {
        match self {
            Table::Bulk => "queue_bulk",
            Table::Transactional => "queue_tx",
        }
    }

    /// What `queue_dead.lane` records for a row from this table.
    pub(crate) fn lane(self) -> &'static str {
        match self {
            Table::Bulk => "bulk",
            Table::Transactional => "transactional",
        }
    }
}

/// How the adapter behaves.
#[derive(Debug, Clone)]
pub struct PgConfig {
    /// Which table to work.
    pub table: Table,
    /// Keep a row in `queue_archive` when a job succeeds.
    ///
    /// On by default. "Did that job run?" cannot be answered backwards, and
    /// nobody turns a history on before the incident that needs it. The cost
    /// is one statement either way: the archive write is a CTE around the
    /// `DELETE` that already happens, into a partition with no index, so it
    /// adds a round trip to nothing and an index write to nothing.
    ///
    /// It records **settles, not executions**. A job that ran, had its
    /// effect and then lost its lease is retried and leaves one row, not
    /// two. Under at-least-once delivery the archive is a lower bound on
    /// what ran, never a count of it.
    pub archive: bool,
    /// How long an archived row is kept. [`Backend::sweep`] drops every
    /// partition that ends before the cutoff, which is one `DROP TABLE` per
    /// day and no dead tuples.
    ///
    /// Seven days and not one: a job that fails quietly on a Friday evening
    /// is asked about on Monday, and a one-day window has already dropped
    /// the answer. Seven days covers a business week plus the time it takes
    /// someone to escalate.
    pub archive_retention: Duration,
    /// A job due further out than this goes to `queue_scheduled` instead of
    /// sitting in the claim index.
    pub schedule_after: Duration,
    /// How far ahead the promoter moves a scheduled job into the queue.
    /// It must be longer than the sweep interval, or a job is late by one
    /// sweep.
    pub promote_ahead: Duration,
    /// Send `pg_notify` on every enqueue, so a listening worker wakes
    /// without waiting for its poll. A lost notification costs latency and
    /// never a job.
    pub notify: bool,
    /// The most rows one `claim` may take.
    ///
    /// The worker already asks for no more than it has free slots for, so
    /// this is a ceiling on a caller that drives the backend directly. It is
    /// small on purpose. One claim writes one `available_at` for the whole
    /// batch, so every row in it shares a deadline: a batch larger than what
    /// the caller can start inside one lease is a batch that expires while
    /// it is still held, with an attempt already spent on each row.
    ///
    /// River, Oban, `solid_queue` and `que` all take only what they can run
    /// now; SQS caps a receive at 10.
    pub max_claim_batch: usize,
}

impl Default for PgConfig {
    fn default() -> Self {
        PgConfig {
            table: Table::Bulk,
            archive: true,
            archive_retention: Duration::from_secs(7 * 24 * 60 * 60),
            schedule_after: Duration::from_secs(300),
            promote_ahead: Duration::from_secs(60),
            notify: true,
            max_claim_batch: 64,
        }
    }
}

/// The channel [`PgConfig::notify`] sends on.
pub const NOTIFY_CHANNEL: &str = "brocanth_queue";

/// A queue in Postgres.
#[derive(Debug, Clone)]
pub struct PgQueue {
    pub(crate) pool: PgPool,
    pub(crate) config: PgConfig,
}

impl PgQueue {
    /// The bulk queue.
    pub fn bulk(pool: PgPool) -> Self {
        PgQueue {
            pool,
            config: PgConfig::default(),
        }
    }

    /// The transactional queue, read side. The write side is [`Tx`].
    pub fn transactional(pool: PgPool) -> Self {
        PgQueue {
            pool,
            config: PgConfig {
                table: Table::Transactional,
                schedule_after: Duration::MAX,
                ..PgConfig::default()
            },
        }
    }

    /// Replace the configuration.
    pub fn with_config(mut self, config: PgConfig) -> Self {
        self.config = config;
        self
    }

    /// The pool. This must be the **control** pool, not the pool job bodies
    /// draw on. See [`brocanth_queue::Budget`].
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }
}

/// Open a deduplication window for `key`, in the caller's transaction.
///
/// A window key has to outlive the row, so it does not live in the partial
/// unique index. `DO UPDATE ... WHERE` refreshes an expired key and leaves a
/// live one alone, in one statement and one lock. False means the window is
/// held.
///
/// It runs in the transaction that writes the job, never on its own: a key
/// that commits before its job is a key that outlives a failed insert, and
/// the retry of that insert is then refused as a duplicate of a job that
/// does not exist.
pub(crate) async fn claim_window(
    conn: &mut sqlx::PgConnection,
    key: &str,
    secs: f64,
) -> Result<bool, sqlx::Error> {
    let row = sqlx::query(
        "INSERT INTO queue_dedup (key, expires_at) \
         VALUES ($1, now() + make_interval(secs => $2)) \
         ON CONFLICT (key) DO UPDATE SET expires_at = EXCLUDED.expires_at \
         WHERE queue_dedup.expires_at <= now() \
         RETURNING key",
    )
    .bind(key)
    .bind(secs)
    .fetch_optional(conn)
    .await?;
    Ok(row.is_some())
}

/// Take a transaction-scoped advisory lock on every key in `keys`, in one
/// statement and in a fixed order.
///
/// An `until_success` key is held by two tables, the live one and
/// `queue_scheduled`, and no index spans both. The lock is what makes "look
/// in both, then insert" one step against another push of the same key. The
/// order is what keeps two batches that share keys from deadlocking.
async fn lock_keys(conn: &mut sqlx::PgConnection, keys: &[&str]) -> Result<(), sqlx::Error> {
    if keys.is_empty() {
        return Ok(());
    }
    sqlx::query(
        "SELECT pg_advisory_xact_lock(h) \
           FROM (SELECT DISTINCT hashtextextended(k, 0) AS h \
                   FROM unnest($1::text[]) AS k ORDER BY 1) AS keys",
    )
    .bind(keys)
    .execute(conn)
    .await?;
    Ok(())
}

impl PgQueue {
    async fn insert_scheduled(
        &self,
        conn: &mut sqlx::PgConnection,
        job: &NewJob,
        secs: f64,
    ) -> Result<Pushed, sqlx::Error> {
        // An `until_success` key is held by a waiting row as it is by a live
        // one, so a delayed push looks in both tables. The key is locked by
        // the caller, so nothing can insert it between the look and the
        // write.
        let held = job.uniqueness == UniquenessKind::UntilSuccess && job.unique_key.is_some();
        let row = sqlx::query(
            "INSERT INTO queue_scheduled \
             (kind, queue, payload, run_at, max_attempts, unique_key, uniqueness) \
             SELECT $1, $2, $3, clock_timestamp() + make_interval(secs => $4), $5, $6, $7 \
              WHERE NOT $8 \
                 OR (NOT EXISTS (SELECT 1 FROM queue_bulk WHERE unique_key = $6) \
                     AND NOT EXISTS (SELECT 1 FROM queue_scheduled \
                                      WHERE unique_key = $6 \
                                        AND uniqueness = 'until_success')) \
             RETURNING id",
        )
        .bind(&job.kind)
        .bind(&job.queue)
        .bind(&job.payload)
        .bind(secs)
        .bind(job.max_attempts as i32)
        .bind(job.unique_key.as_deref())
        .bind(uniqueness_text(job.uniqueness))
        .bind(held)
        .fetch_optional(conn)
        .await?;
        Ok(match row {
            Some(r) => Pushed::Enqueued(JobId(format!("s{}", r.get::<i64, _>("id")))),
            None => Pushed::Duplicate,
        })
    }

    /// Push a batch inside one transaction.
    async fn push_in(
        &self,
        conn: &mut sqlx::PgConnection,
        batch: Vec<NewJob>,
    ) -> Result<(Vec<Pushed>, bool), sqlx::Error> {
        let now = SystemTime::now();
        let table = self.config.table.name();
        let bulk = self.config.table == Table::Bulk;
        // On the bulk table an `until_success` key must also be free in
        // `queue_scheduled`. The partial unique index sees only this table.
        let insert = format!(
            "INSERT INTO {table} \
             (kind, queue, payload, available_at, max_attempts, unique_key, uniqueness) \
             SELECT $1, $2, $3, clock_timestamp() + make_interval(secs => $4), $5, $6, $7 \
              WHERE $6::text IS NULL OR NOT $8 \
                 OR NOT EXISTS (SELECT 1 FROM queue_scheduled \
                                 WHERE unique_key = $6 AND uniqueness = 'until_success') \
             ON CONFLICT (unique_key) WHERE unique_key IS NOT NULL DO NOTHING \
             RETURNING id"
        );
        if bulk {
            let keys: Vec<&str> = batch
                .iter()
                .filter(|j| j.uniqueness == UniquenessKind::UntilSuccess)
                .filter_map(|j| j.unique_key.as_deref())
                .collect();
            lock_keys(&mut *conn, &keys).await?;
        }
        let mut out = Vec::with_capacity(batch.len());
        let mut woke = false;
        for job in batch {
            if let (Some(key), UniquenessKind::Window(ms)) =
                (job.unique_key.as_deref(), job.uniqueness)
            {
                if !claim_window(&mut *conn, key, Duration::from_millis(ms).as_secs_f64()).await? {
                    out.push(Pushed::Duplicate);
                    continue;
                }
            }
            let run_at = job.run_at.unwrap_or(now);
            let ahead = run_at.duration_since(now).unwrap_or(Duration::ZERO);
            if ahead > self.config.schedule_after {
                out.push(
                    self.insert_scheduled(&mut *conn, &job, ahead.as_secs_f64())
                        .await?,
                );
                continue;
            }
            // A window key is held by `queue_dedup`, not by the row, so the
            // row must not also take the partial unique index.
            let row_key = match job.uniqueness {
                UniquenessKind::Window(_) | UniquenessKind::None => None,
                _ => job.unique_key.as_deref(),
            };
            let row = sqlx::query(AssertSqlSafe(insert.clone()))
                .bind(&job.kind)
                .bind(&job.queue)
                .bind(&job.payload)
                .bind(ahead.as_secs_f64())
                .bind(job.max_attempts as i32)
                .bind(row_key)
                .bind(uniqueness_text(job.uniqueness))
                .bind(bulk)
                .fetch_optional(&mut *conn)
                .await?;
            match row {
                Some(r) => {
                    let id: i64 = r.get("id");
                    out.push(Pushed::Enqueued(JobId(id.to_string())));
                    woke = true;
                }
                None => out.push(Pushed::Duplicate),
            }
        }
        Ok((out, woke))
    }
}

impl Backend for PgQueue {
    fn name(&self) -> &'static str {
        "postgres"
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            // The payload is a `bytea`. The practical limit is the one the
            // application should impose, not one this adapter invents.
            max_payload_bytes: None,
            // The promoter holds a row until it is nearly due, so there is
            // no ceiling at all.
            max_delay: None,
            max_backoff: None,
            filter_by_kind: true,
            uniqueness: UniquenessSupport::Unbounded,
            cancel_pending: true,
            exact_depth: true,
            max_in_flight: None,
            max_claim_batch: self.config.max_claim_batch,
            ordered: false,
        }
    }

    async fn push(&self, batch: Vec<NewJob>) -> Result<Vec<Pushed>, BackendError> {
        // One transaction for the whole batch. A failure part way through
        // inserts nothing, so the caller can push the same batch again: the
        // relay does exactly that after an outage, and rows that had already
        // gone in would otherwise run twice. The window keys commit with
        // their jobs for the same reason.
        let mut tx = self.pool.begin().await.map_err(err)?;
        let (out, woke) = self.push_in(&mut tx, batch).await.map_err(err)?;
        tx.commit().await.map_err(err)?;
        if woke && self.config.notify {
            // Best effort. A missed wake costs one poll interval.
            let _ = sqlx::query("SELECT pg_notify($1, $2)")
                .bind(NOTIFY_CHANNEL)
                .bind(self.config.table.name())
                .execute(&self.pool)
                .await;
        }
        Ok(out)
    }

    async fn claim(&self, req: &ClaimRequest) -> Result<Vec<Claimed>, BackendError> {
        let table = self.config.table.name();
        // `FOR UPDATE SKIP LOCKED` inside a CTE picks the rows, and the
        // UPDATE takes them. Without SKIP LOCKED every worker queues behind
        // the first one's row lock and the claim serialises.
        //
        // `attempts < max_attempts` is here and not only in the sweep: a job
        // whose worker dies every time still spends an attempt on each
        // claim, and this is what stops it looping for ever.
        //
        // The UPDATE sets `available_at` to the lease end, so the lease and
        // the visibility are one column. Nothing has to expire a lease.
        let sql = format!(
            "WITH picked AS ( \
                 SELECT id FROM {table} \
                  WHERE queue = $1 \
                    AND available_at <= now() \
                    AND attempts < max_attempts \
                    AND ($4::text[] IS NULL OR kind = ANY($4)) \
                  ORDER BY available_at \
                  FOR UPDATE SKIP LOCKED \
                  LIMIT $2 \
             ) \
             UPDATE {table} j \
                SET lease_token = gen_random_uuid(), \
                    available_at = now() + make_interval(secs => $3), \
                    attempts = j.attempts + 1, \
                    claimed_by = $5, \
                    claimed_at = now() \
               FROM picked \
              WHERE j.id = picked.id \
          RETURNING j.id, j.kind, j.queue, j.payload, j.attempts, j.max_attempts, \
                    j.lease_token, j.available_at"
        );
        let max = req.max.min(self.capabilities().max_claim_batch) as i64;
        let rows = sqlx::query(AssertSqlSafe(sql.clone()))
            .bind(&req.queue)
            .bind(max)
            .bind(req.lease.as_secs_f64())
            .bind(req.kinds.as_deref())
            .bind(&req.worker)
            .fetch_all(&self.pool)
            .await
            .map_err(err)?;
        Ok(rows
            .into_iter()
            .map(|r| {
                let id: i64 = r.get("id");
                let token: uuid::Uuid = r.get("lease_token");
                let expires: DateTime<Utc> = r.get("available_at");
                Claimed {
                    lease: LeaseRef {
                        id: JobId(id.to_string()),
                        token: token.to_string(),
                        expires_at: SystemTime::from(expires),
                    },
                    kind: r.get("kind"),
                    queue: r.get("queue"),
                    payload: r.get("payload"),
                    attempt: r.get::<i32, _>("attempts") as u32,
                    max_attempts: r.get::<i32, _>("max_attempts") as u32,
                }
            })
            .collect())
    }

    async fn heartbeat(
        &self,
        lease: &LeaseRef,
        extend: Duration,
    ) -> Result<LeaseState, BackendError> {
        let Some((id, token)) = parse(lease) else {
            return Ok(LeaseState::Lost);
        };
        let table = self.config.table.name();
        let sql = format!(
            "UPDATE {table} SET available_at = now() + make_interval(secs => $3) \
              WHERE id = $1 AND lease_token = $2"
        );
        let done = sqlx::query(AssertSqlSafe(sql.clone()))
            .bind(id)
            .bind(token)
            .bind(extend.as_secs_f64())
            .execute(&self.pool)
            .await
            .map_err(err)?;
        Ok(if done.rows_affected() == 1 {
            LeaseState::Held
        } else {
            LeaseState::Lost
        })
    }

    async fn settle(&self, lease: &LeaseRef, outcome: Settle) -> Result<LeaseState, BackendError> {
        let Some((id, token)) = parse(lease) else {
            return Ok(LeaseState::Lost);
        };
        let table = self.config.table.name();
        // Every statement carries the token. This is the fence: a worker
        // that stalled past its lease and woke up changes nothing, because
        // the row it remembers now has another worker's token.
        let affected = match outcome {
            Settle::Done if self.config.archive => {
                let sql = format!(
                    "WITH gone AS ( \
                         DELETE FROM {table} WHERE id = $1 AND lease_token = $2 \
                         RETURNING id, kind, queue, attempts, enqueued_at \
                     ) \
                     INSERT INTO queue_archive \
                         (id, kind, queue, attempts, enqueued_at, finished_at) \
                     SELECT id, kind, queue, attempts, enqueued_at, now() FROM gone"
                );
                sqlx::query(AssertSqlSafe(sql.clone()))
                    .bind(id)
                    .bind(token)
                    .execute(&self.pool)
                    .await
                    .map_err(err)?
                    .rows_affected()
            }
            Settle::Done => {
                let sql = format!("DELETE FROM {table} WHERE id = $1 AND lease_token = $2");
                sqlx::query(AssertSqlSafe(sql.clone()))
                    .bind(id)
                    .bind(token)
                    .execute(&self.pool)
                    .await
                    .map_err(err)?
                    .rows_affected()
            }
            Settle::Dead { failure } => {
                let sql = format!(
                    "WITH gone AS ( \
                         DELETE FROM {table} WHERE id = $1 AND lease_token = $2 \
                         RETURNING id, kind, queue, payload, attempts, \
                                   max_attempts, unique_key, enqueued_at \
                     ) \
                     INSERT INTO queue_dead \
                         (job_id, kind, queue, payload, attempts, max_attempts, \
                          unique_key, failure, enqueued_at, lane) \
                     SELECT id, kind, queue, payload, attempts, max_attempts, \
                            unique_key, $3, enqueued_at, $4 FROM gone"
                );
                sqlx::query(AssertSqlSafe(sql.clone()))
                    .bind(id)
                    .bind(token)
                    .bind(failure.to_string())
                    .bind(self.config.table.lane())
                    .execute(&self.pool)
                    .await
                    .map_err(err)?
                    .rows_affected()
            }
            Settle::Retry { at, failure } => {
                let sql = format!(
                    "UPDATE {table} \
                        SET lease_token = NULL, \
                            claimed_by = NULL, \
                            claimed_at = NULL, \
                            available_at = now() + make_interval(secs => $3), \
                            last_error = $4 \
                      WHERE id = $1 AND lease_token = $2"
                );
                sqlx::query(AssertSqlSafe(sql.clone()))
                    .bind(id)
                    .bind(token)
                    .bind(delay_secs(at))
                    .bind(failure.to_string())
                    .execute(&self.pool)
                    .await
                    .map_err(err)?
                    .rows_affected()
            }
            Settle::Release { not_before, reason } => {
                // `attempts - 1` undoes what the claim added. An old worker
                // that meets a job kind it was built before must not spend
                // the retry budget of a job the new workers can run.
                let sql = format!(
                    "UPDATE {table} \
                        SET lease_token = NULL, \
                            claimed_by = NULL, \
                            claimed_at = NULL, \
                            available_at = now() + make_interval(secs => $3), \
                            attempts = greatest(attempts - 1, 0), \
                            last_error = $4 \
                      WHERE id = $1 AND lease_token = $2"
                );
                sqlx::query(AssertSqlSafe(sql.clone()))
                    .bind(id)
                    .bind(token)
                    .bind(delay_secs(not_before))
                    .bind(format!("released: {reason:?}"))
                    .execute(&self.pool)
                    .await
                    .map_err(err)?
                    .rows_affected()
            }
        };
        Ok(if affected >= 1 {
            LeaseState::Held
        } else {
            LeaseState::Lost
        })
    }

    async fn approx_depth(&self, queue: &str) -> Result<u64, BackendError> {
        let table = self.config.table.name();
        let sql = format!(
            "SELECT count(*) AS n FROM {table} \
              WHERE queue = $1 AND available_at <= now() AND attempts < max_attempts"
        );
        let row = sqlx::query(AssertSqlSafe(sql.clone()))
            .bind(queue)
            .fetch_one(&self.pool)
            .await
            .map_err(err)?;
        Ok(row.get::<i64, _>("n") as u64)
    }

    async fn cancel(&self, id: &JobId) -> Result<bool, BackendError> {
        let table = self.config.table.name();
        if let Some(sched) = id.as_str().strip_prefix('s') {
            let Ok(n) = sched.parse::<i64>() else {
                return Ok(false);
            };
            let done = sqlx::query("DELETE FROM queue_scheduled WHERE id = $1")
                .bind(n)
                .execute(&self.pool)
                .await
                .map_err(err)?;
            if done.rows_affected() == 1 || self.config.table != Table::Bulk {
                return Ok(done.rows_affected() == 1);
            }
            // The promoter may have moved it. The live row keeps the id it
            // had, so the id the push returned still names the job.
            let done = sqlx::query(
                "DELETE FROM queue_bulk \
                  WHERE scheduled_id = $1 \
                    AND (lease_token IS NULL OR available_at <= now())",
            )
            .bind(n)
            .execute(&self.pool)
            .await
            .map_err(err)?;
            return Ok(done.rows_affected() == 1);
        }
        let Ok(n) = id.as_str().parse::<i64>() else {
            return Ok(false);
        };
        // "Has not started" means no live lease. A job whose worker died
        // has a token and an expiry in the past, and it is cancellable.
        let sql = format!(
            "DELETE FROM {table} \
              WHERE id = $1 AND (lease_token IS NULL OR available_at <= now())"
        );
        let done = sqlx::query(AssertSqlSafe(sql.clone()))
            .bind(n)
            .execute(&self.pool)
            .await
            .map_err(err)?;
        Ok(done.rows_affected() == 1)
    }

    async fn purge(&self, queue: &str) -> Result<u64, BackendError> {
        let table = self.config.table.name();
        let a = sqlx::query(AssertSqlSafe(format!(
            "DELETE FROM {table} WHERE queue = $1"
        )))
        .bind(queue)
        .execute(&self.pool)
        .await
        .map_err(err)?;
        let b = sqlx::query("DELETE FROM queue_scheduled WHERE queue = $1")
            .bind(queue)
            .execute(&self.pool)
            .await
            .map_err(err)?;
        Ok(a.rows_affected() + b.rows_affected())
    }

    async fn sweep(&self) -> Result<(), BackendError> {
        let table = self.config.table.name();

        // 1. Promote scheduled work that is nearly due. This is what makes
        //    an unbounded delay work, here and on a backend with a ceiling.
        if self.config.table == Table::Bulk {
            //
            //    A row is deleted only when its insert went in. A key that the
            //    live table already holds makes the insert do nothing, and a
            //    delete that ran anyway would lose the job with no trace. The
            //    push refuses such a key, so this is the rare race; the row
            //    then waits here until the key is free.
            let sql = format!(
                "WITH due AS ( \
                     SELECT id, kind, queue, payload, run_at, max_attempts, \
                            unique_key, uniqueness, enqueued_at \
                       FROM queue_scheduled \
                      WHERE run_at <= now() + make_interval(secs => $1) \
                      FOR UPDATE SKIP LOCKED \
                 ), moved AS ( \
                     INSERT INTO {table} \
                         (kind, queue, payload, available_at, max_attempts, \
                          unique_key, uniqueness, enqueued_at, scheduled_id) \
                     SELECT kind, queue, payload, run_at, max_attempts, \
                            CASE WHEN uniqueness = 'until_success' \
                                 THEN unique_key ELSE NULL END, \
                            uniqueness, enqueued_at, id \
                       FROM due \
                     ON CONFLICT (unique_key) WHERE unique_key IS NOT NULL DO NOTHING \
                     RETURNING scheduled_id \
                 ) \
                 DELETE FROM queue_scheduled WHERE id IN (SELECT scheduled_id FROM moved)"
            );
            sqlx::query(AssertSqlSafe(sql.clone()))
                .bind(self.config.promote_ahead.as_secs_f64())
                .execute(&self.pool)
                .await
                .map_err(err)?;
        }

        // 2. A job whose worker died on every attempt never reaches
        //    `settle`, so nothing has moved it to the dead letter. The claim
        //    already refuses it; this is what stops it sitting there.
        //
        //    The condition is `available_at <= now()` and not
        //    `lease_token IS NULL`. An expired lease still carries the token
        //    of the worker that died: nothing clears it, because expiry is
        //    `available_at` passing and not an event anybody runs. Asking
        //    for a null token here would leave every such job in the table
        //    for ever.
        let sql = format!(
            "WITH gone AS ( \
                 DELETE FROM {table} \
                  WHERE attempts >= max_attempts \
                    AND available_at <= now() \
                 RETURNING id, kind, queue, payload, attempts, max_attempts, \
                           unique_key, last_error, enqueued_at \
             ) \
             INSERT INTO queue_dead \
                 (job_id, kind, queue, payload, attempts, max_attempts, \
                  unique_key, failure, enqueued_at, lane) \
             SELECT id, kind, queue, payload, attempts, max_attempts, unique_key, \
                    coalesce(last_error, 'the worker died on every attempt'), enqueued_at, $1 \
               FROM gone"
        );
        sqlx::query(AssertSqlSafe(sql.clone()))
            .bind(self.config.table.lane())
            .execute(&self.pool)
            .await
            .map_err(err)?;

        // 3. Expired deduplication windows.
        sqlx::query("DELETE FROM queue_dedup WHERE expires_at <= now()")
            .execute(&self.pool)
            .await
            .map_err(err)?;

        // 4. The archive's partitions, extended ahead and dropped behind.
        //
        //    This has to run on a timer and not only at boot. `migrate`
        //    creates today's partition and the next two days'; a process
        //    that stays up longer than that reaches a day with no partition
        //    to insert into, and then every archiving settle fails. A settle
        //    that does not land leaves the job to expire and run twice, so
        //    the missing partition would have turned a retention detail into
        //    duplicate execution across the whole queue.
        //
        //    Every table that archives does this, so a deployment that runs
        //    only the transactional lane still gets its partitions. Two
        //    queues on one database would race to create and drop the same
        //    partitions, so the upkeep runs under a session advisory lock,
        //    and a sweep that does not get it leaves the work to the one
        //    that did.
        if self.config.archive {
            self.archive_upkeep().await.map_err(err)?;
        }
        Ok(())
    }

    async fn bury_unclaimed(&self, req: &Unclaimed) -> Result<u64, BackendError> {
        let table = self.config.table.name();
        // `available_at` is when the row became claimable: its run time,
        // its retry time or the end of its last lease. So a row whose
        // `available_at` is older than `after` has waited that long with no
        // claim. On the claim index this is a range at its old end, which
        // is where the rows nothing claims collect.
        //
        // A claim that holds the row when this runs moves `available_at`
        // forward, and the delete then reads the new row and skips it.
        let sql = format!(
            "WITH gone AS ( \
                 DELETE FROM {table} \
                  WHERE queue = ANY($1) \
                    AND kind <> ALL($2) \
                    AND attempts < max_attempts \
                    AND available_at <= now() - make_interval(secs => $3) \
                 RETURNING id, kind, queue, payload, attempts, max_attempts, \
                           unique_key, enqueued_at \
             ) \
             INSERT INTO queue_dead \
                 (job_id, kind, queue, payload, attempts, max_attempts, \
                  unique_key, failure, enqueued_at, lane) \
             SELECT id, kind, queue, payload, attempts, max_attempts, unique_key, \
                    format($4, kind, queue), enqueued_at, $5 \
               FROM gone"
        );
        let done = sqlx::query(AssertSqlSafe(sql))
            .bind(&req.queues)
            .bind(&req.known)
            .bind(req.after.as_secs_f64())
            .bind(req.failure("%1$s", "%2$s"))
            .bind(self.config.table.lane())
            .execute(&self.pool)
            .await
            .map_err(err)?;
        Ok(done.rows_affected())
    }
}

fn parse(lease: &LeaseRef) -> Option<(i64, uuid::Uuid)> {
    let id = lease.id.as_str().parse::<i64>().ok()?;
    let token = lease.token.parse::<uuid::Uuid>().ok()?;
    Some((id, token))
}

/// The advisory lock the archive upkeep holds: `brocarch`, read the way
/// [`MIGRATION_LOCK`] is.
const ARCHIVE_LOCK: i64 = i64::from_be_bytes(*b"brocarch");

impl PgQueue {
    /// Extend the archive's partitions ahead and drop them behind, if no
    /// other sweep is doing it now.
    async fn archive_upkeep(&self) -> Result<(), sqlx::Error> {
        let mut conn = self.pool.acquire().await?;
        let got: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
            .bind(ARCHIVE_LOCK)
            .fetch_one(&mut *conn)
            .await?;
        if !got {
            return Ok(());
        }
        let result = async {
            partitions::ensure_on(&mut conn, PARTITIONS_AHEAD).await?;
            let keep_days = self.config.archive_retention.as_secs() / 86_400;
            let cutoff = Utc::now().date_naive() - chrono::Duration::days(keep_days as i64);
            partitions::drop_on(&mut conn, cutoff).await?;
            Ok::<(), sqlx::Error>(())
        }
        .await;
        let unlock = sqlx::query("SELECT pg_advisory_unlock($1)")
            .bind(ARCHIVE_LOCK)
            .execute(&mut *conn)
            .await;
        result?;
        unlock?;
        Ok(())
    }
}

/// Everything in the dead letter, newest first.
pub async fn dead_letter(pool: &PgPool, limit: i64) -> Result<Vec<DeadRow>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT kind, queue, attempts, failure, died_at FROM queue_dead \
         ORDER BY died_at DESC LIMIT $1",
    )
    .bind(limit)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| DeadRow {
            kind: r.get("kind"),
            queue: r.get("queue"),
            attempts: r.get::<i32, _>("attempts") as u32,
            failure: r.get("failure"),
            died_at: SystemTime::from(r.get::<DateTime<Utc>, _>("died_at")),
        })
        .collect())
}

/// One row of the dead letter.
#[derive(Debug, Clone)]
pub struct DeadRow {
    /// Its kind.
    pub kind: String,
    /// Its queue.
    pub queue: String,
    /// How many times it ran.
    pub attempts: u32,
    /// The last failure.
    pub failure: String,
    /// When it was given up on.
    pub died_at: SystemTime,
}

/// Wake a worker when a job is enqueued.
///
/// `PgListener` holds a connection for its whole life, so count it in
/// [`brocanth_queue::Budget`]. A notification sent while the listener is
/// reconnecting is lost, which is why this only ever shortens a poll and is
/// never the way work is found.
///
/// The listener ends when the last receiver is dropped, and its connection
/// goes back to the pool. Without that, `PgPool::close` waits for it forever
/// after the worker stops.
pub async fn wakeups(pool: &PgPool) -> Result<tokio::sync::watch::Receiver<u64>, sqlx::Error> {
    let mut listener = sqlx::postgres::PgListener::connect_with(pool).await?;
    listener.listen(NOTIFY_CHANNEL).await?;
    let (tx, rx) = tokio::sync::watch::channel(0u64);
    tokio::spawn(async move {
        let mut n = 0u64;
        loop {
            let got = tokio::select! {
                got = listener.recv() => got,
                () = tx.closed() => return,
            };
            match got {
                Ok(_) => {
                    n += 1;
                    if tx.send(n).is_err() {
                        return;
                    }
                }
                Err(_) => {
                    // The connection dropped. `recv` reconnects on the next
                    // call, and whatever was sent in between is gone. The
                    // poll interval is the backstop.
                    tokio::select! {
                        () = tokio::time::sleep(Duration::from_secs(1)) => {}
                        () = tx.closed() => return,
                    }
                }
            }
        }
    });
    Ok(rx)
}

/// Record a failure string the way the dead letter does.
pub fn failure_text(f: &JobFailure) -> String {
    f.to_string()
}
