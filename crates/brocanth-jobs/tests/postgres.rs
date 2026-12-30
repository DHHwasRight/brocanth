//! What only Postgres has: the migration race, the move from the first
//! queue's tables, the transactional enqueue and `LISTEN/NOTIFY`.
//!
//! The behaviour suite (`queue.rs`, `recurring.rs`, `panel.rs`) already runs
//! on Postgres through `common::on_every_backend!`. The tests here have no
//! memory twin.
//!
//! Skipped at run time unless `BROCANTH_JOBS_TEST_POSTGRES` or
//! `BROCANTH_TEST_DATABASE_URL` names a database:
//!
//! ```sh
//! BROCANTH_JOBS_TEST_POSTGRES=postgres://localhost/brocanth_jobs_test \
//!   cargo test -p brocanth-jobs
//! ```
//!
//! Every skip prints a line naming the test, through a write that `cargo
//! test`'s output capture does not swallow. Each test works in a schema of
//! its own.

#![cfg(feature = "postgres")]

#[macro_use]
mod common;

use std::time::Duration;

use brocanth_jobs::{Queue, Worker};
use common::{log, token, wait_for, Echo};

/// `queue_or_skip!(queue)` binds `queue` and keeps the test's schema
/// until the end of the block, where it is dropped.
macro_rules! queue_or_skip {
    ($queue:ident) => {
        let ($queue, _schema) = match common::postgres_queue().await {
            Some(found) => found,
            None => {
                common::skipped(common::NO_POSTGRES);
                return;
            }
        };
    };
}

/// `pool_or_skip!(pool)` binds `pool` and keeps the test's schema
/// until the end of the block, where it is dropped.
macro_rules! pool_or_skip {
    ($pool:ident) => {
        let ($pool, _schema) = match common::postgres_pool().await {
            Some(found) => found,
            None => {
                common::skipped(common::NO_POSTGRES);
                return;
            }
        };
    };
}

// ---------------------------------------------------------------------------
// The schema
// ---------------------------------------------------------------------------

/// `CREATE TABLE IF NOT EXISTS` racing itself.
///
/// On Postgres the catalogue check and the create are separate steps, so
/// two sessions both decide to create and the loser fails with a
/// `pg_class_relname_nsp_index` violation. It has to race against an
/// **empty** schema, because once the tables are there `IF NOT EXISTS`
/// short-circuits and there is nothing left to race.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn migrate_is_safe_from_several_connections_at_once() {
    // Eight at once, each on a connection of its own, so all eight really
    // are in flight together. (With fewer connections than racers, a racer
    // waited for a connection while the others waited for the migration
    // lock, and a loaded machine ran past the pool's 30 s acquire timeout.)
    let Some((pool, _schema)) = common::postgres_pool_of(8).await else {
        common::skipped(common::NO_POSTGRES);
        return;
    };
    let mut racers = Vec::new();
    for _ in 0..8 {
        let queue = Queue::from_pool(pool.clone());
        racers.push(tokio::spawn(async move { queue.migrate().await }));
    }
    let mut failures = Vec::new();
    for racer in racers {
        if let Err(e) = racer.await.expect("the task did not panic") {
            failures.push(e.to_string());
        }
    }
    assert!(
        failures.is_empty(),
        "concurrent migrate() must not fail: {failures:?}"
    );

    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT tablename::text FROM pg_tables \
         WHERE schemaname = current_schema() ORDER BY tablename",
    )
    .fetch_all(&pool)
    .await
    .expect("listing the tables");
    for table in [
        "brocanth_job_schedules",
        "queue_bulk",
        "queue_dead",
        "queue_outbox",
        "queue_scheduled",
    ] {
        assert!(
            tables.iter().any(|t| t == table),
            "{table} is missing from {tables:?}"
        );
    }
}

/// An application that ran the first queue has rows in `brocanth_jobs`
/// and `brocanth_dead_jobs`. `migrate` moves them into the engine's tables,
/// so nothing waiting or dead is lost in the upgrade.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn migrate_moves_the_first_queues_rows_into_the_engine() {
    pool_or_skip!(pool);
    let t = token("legacy");

    create_old_tables(&pool).await;
    let now_ms = db_now_ms(&pool).await;
    let payload = format!(r#"{{"token":"{t}","n":1}}"#);
    // One waiting job, and one a worker of the old version was running.
    for state in ["pending", "running"] {
        sqlx::query(
            "INSERT INTO brocanth_jobs (queue, job_name, payload, state, attempts, \
             max_attempts, run_at, created_at) VALUES ('default', 'echo', $1, $2, $3, 5, $4, $4)",
        )
        .bind(&payload)
        .bind(state)
        .bind(i64::from(state == "running"))
        .bind(now_ms)
        .execute(&pool)
        .await
        .expect("an old job");
    }
    sqlx::query(
        "INSERT INTO brocanth_dead_jobs (job_id, queue, job_name, payload, priority, attempts, \
         max_attempts, error, failure_kind, backtrace, enqueued_at, failed_at) \
         VALUES (9, 'default', 'echo', $1, 0, 5, 5, 'smtp refused', 'panicked', 'frame 1', $2, $2)",
    )
    .bind(&payload)
    .bind(now_ms)
    .execute(&pool)
    .await
    .expect("an old dead job");

    let queue = Queue::from_pool(pool.clone());
    queue.migrate().await.expect("migrate");

    // The waiting job is ready. The running one waits out one old lease:
    // during a rolling deploy its old worker may still be running it.
    let stats = queue.stats().await.expect("stats");
    assert_eq!(stats.ready, 1, "the waiting job is ready again: {stats:?}");
    assert_eq!(
        stats.retrying, 1,
        "the running job waits a lease: {stats:?}"
    );
    assert_eq!(stats.dead, 1);
    let dead = queue.dead_jobs(10, 0).await.expect("dead");
    assert_eq!(dead[0].kind, "echo");
    assert!(
        dead[0].failure.contains("smtp refused"),
        "{}",
        dead[0].failure
    );
    assert!(dead[0].failure.contains("frame 1"), "the backtrace travels");

    // The old tables are left, empty, and a second migrate moves nothing twice.
    queue.migrate().await.expect("migrate again");
    let again = queue.stats().await.expect("stats");
    assert_eq!(again.ready + again.retrying, 2);
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM brocanth_jobs")
        .fetch_one(&pool)
        .await
        .expect("count");
    assert_eq!(left, 0);

    // And the moved jobs run: the held one once its old lease is over,
    // which this test brings forward rather than waiting a minute.
    let worker = Worker::builder(&queue)
        .poll_interval(Duration::from_millis(10))
        .register::<Echo>()
        .start()
        .expect("start");
    wait_for("the waiting job to run", || async { log(&t).len() == 1 }).await;
    sqlx::query(
        "UPDATE queue_bulk SET available_at = now() \
         WHERE attempts > 0 AND lease_token IS NULL",
    )
    .execute(&pool)
    .await
    .expect("end the old lease");
    wait_for("both moved jobs to run", || async { log(&t).len() == 2 }).await;
    worker.shutdown(Duration::from_secs(5)).await.expect("stop");
}

/// The first queue's two tables, as its `migrate` created them.
async fn create_old_tables(pool: &sqlx::PgPool) {
    for sql in [OLD_JOBS, OLD_DEAD] {
        sqlx::query(sql).execute(pool).await.expect("an old table");
    }
}

const OLD_JOBS: &str = "CREATE TABLE brocanth_jobs (
    id BIGSERIAL PRIMARY KEY, queue TEXT NOT NULL, job_name TEXT NOT NULL,
    payload TEXT NOT NULL, priority BIGINT NOT NULL DEFAULT 0,
    state TEXT NOT NULL DEFAULT 'pending', attempts BIGINT NOT NULL DEFAULT 0,
    max_attempts BIGINT NOT NULL, run_at BIGINT NOT NULL, created_at BIGINT NOT NULL,
    unique_key TEXT, locked_by TEXT, locked_at BIGINT, heartbeat_at BIGINT,
    last_error TEXT)";

const OLD_DEAD: &str = "CREATE TABLE brocanth_dead_jobs (
    id BIGSERIAL PRIMARY KEY, job_id BIGINT NOT NULL, queue TEXT NOT NULL,
    job_name TEXT NOT NULL, payload TEXT NOT NULL, priority BIGINT NOT NULL,
    attempts BIGINT NOT NULL, max_attempts BIGINT NOT NULL, unique_key TEXT,
    error TEXT NOT NULL, failure_kind TEXT NOT NULL, backtrace TEXT,
    enqueued_at BIGINT NOT NULL, failed_at BIGINT NOT NULL)";

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

/// The database's clock, in epoch milliseconds.
///
/// A row that must be ready at once takes its time from here, not from
/// [`now_ms`]: the engine counts a row as ready when `available_at <= now()`
/// on the server. The server in a container (a VM on macOS) runs on a clock
/// of its own, and a host clock a few milliseconds ahead of it made a
/// "now" row a retry that waits.
async fn db_now_ms(pool: &sqlx::PgPool) -> i64 {
    sqlx::query_scalar("SELECT floor(extract(epoch FROM now()) * 1000)::bigint")
        .fetch_one(pool)
        .await
        .expect("the database's clock")
}

/// One old job row.
async fn old_job(
    pool: &sqlx::PgPool,
    queue: &str,
    payload: &str,
    run_at: i64,
    unique: Option<&str>,
) {
    sqlx::query(
        "INSERT INTO brocanth_jobs (queue, job_name, payload, attempts, max_attempts, \
         run_at, created_at, unique_key, last_error) \
         VALUES ($1, 'echo', $2, 2, 7, $3, $4, $5, 'flaky smtp')",
    )
    .bind(queue)
    .bind(payload)
    .bind(run_at)
    .bind(now_ms())
    .bind(unique)
    .execute(pool)
    .await
    .expect("an old job");
}

/// `migrate` on a schema that is already current changes nothing: the
/// jobs, the dead letter and the schedules are all still there.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn migrate_twice_on_a_current_schema_is_a_no_op() {
    queue_or_skip!(queue);
    let t = token("migrate-twice");

    let id = queue
        .enqueue(Echo {
            token: t.clone(),
            n: 1,
        })
        .await
        .expect("enqueue");
    queue
        .recurring("kept", "0 * * * *", common::Nightly { token: t.clone() })
        .install()
        .await
        .expect("install");
    let before = queue.stats().await.expect("stats");

    queue.migrate().await.expect("migrate again");
    queue.migrate().await.expect("and again");

    let after = queue.stats().await.expect("stats");
    assert_eq!(
        (after.ready, after.scheduled, after.running, after.dead),
        (before.ready, before.scheduled, before.running, before.dead),
    );
    assert_eq!(after.ready, 1);
    assert!(queue
        .inspect(id.id().expect("an id"))
        .await
        .expect("inspect")
        .is_some());
    // The schedule survived: removing it finds it.
    assert!(queue.remove_recurring("kept").await.expect("remove"));
}

/// An old row keeps its queue, its time, its attempts, its error and its
/// unique key. A future `run_at` stays in the future.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn migrate_keeps_what_each_old_row_said() {
    pool_or_skip!(pool);
    let t = token("legacy-fields");
    create_old_tables(&pool).await;

    let payload = format!(r#"{{"token":"{t}","n":1}}"#);
    let in_an_hour = now_ms() + 3_600_000;
    old_job(&pool, "mail", &payload, in_an_hour, Some("invoice:7")).await;

    let queue = Queue::from_pool(pool.clone());
    queue.migrate().await.expect("migrate");

    let stats = queue.stats().await.expect("stats");
    assert_eq!(stats.ready, 0, "a future job is not ready: {stats:?}");
    // It ran twice before: it lists as a retry, with its old error.
    let waiting = queue.retries(10, 0).await.expect("retries");
    assert_eq!(waiting.len(), 1, "{waiting:?}");
    let row = &waiting[0];
    assert_eq!(row.kind, "echo");
    assert_eq!(row.queue, "mail");
    assert_eq!(row.attempt, 2);
    assert_eq!(row.max_attempts, 7);
    assert_eq!(row.last_error.as_deref(), Some("flaky smtp"));
    let due = row
        .available_at
        .duration_since(std::time::SystemTime::now())
        .expect("still in the future");
    assert!(due > Duration::from_secs(3_000), "{due:?}");

    // The unique key came along: the same key folds into the moved row.
    let again = queue
        .enqueue(Echo {
            token: t.clone(),
            n: 2,
        })
        .queue("mail")
        .unique("invoice:7")
        .await
        .expect("enqueue");
    assert!(again.is_duplicate(), "the old row still holds its key");
}

/// During a rolling deploy an old worker keeps writing to the old table.
/// The next boot's `migrate` moves those rows too, and a row whose unique
/// key the engine already holds is folded, not doubled.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_later_migrate_moves_what_an_old_worker_wrote_and_folds_a_held_key() {
    queue_or_skip!(queue);
    let pool = queue_pool(&queue).await;
    let t = token("legacy-later");

    // The new version already runs, and holds `report:1`.
    queue
        .enqueue(Echo {
            token: t.clone(),
            n: 1,
        })
        .unique("report:1")
        .await
        .expect("enqueue");

    // An old worker, still up, writes two jobs to its own table.
    create_old_tables(&pool).await;
    let payload = format!(r#"{{"token":"{t}","n":9}}"#);
    let now = db_now_ms(&pool).await;
    old_job(&pool, "default", &payload, now, Some("report:1")).await;
    old_job(&pool, "default", &payload, now, None).await;

    queue.migrate().await.expect("migrate");

    assert_eq!(
        queue.stats().await.expect("stats").ready,
        2,
        "the job with the held key folded into the one already queued"
    );
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM brocanth_jobs")
        .fetch_one(&pool)
        .await
        .expect("count");
    assert_eq!(left, 0, "the old table is empty");
}

/// Only the old dead letter is left (somebody dropped `brocanth_jobs`).
/// It still moves, and a dead row with no backtrace says so by saying
/// nothing about one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn migrate_moves_an_old_dead_letter_on_its_own() {
    pool_or_skip!(pool);
    let t = token("legacy-dead");
    sqlx::query(OLD_DEAD)
        .execute(&pool)
        .await
        .expect("the old dead table");
    sqlx::query(
        "INSERT INTO brocanth_dead_jobs (job_id, queue, job_name, payload, priority, attempts, \
         max_attempts, error, failure_kind, enqueued_at, failed_at) \
         VALUES (3, 'mail', 'echo', $1, 0, 1, 1, 'still running after 30s', 'timed out', $2, $2)",
    )
    .bind(format!(r#"{{"token":"{t}","n":1}}"#))
    .bind(now_ms())
    .execute(&pool)
    .await
    .expect("an old dead job");

    let queue = Queue::from_pool(pool.clone());
    queue.migrate().await.expect("migrate");
    queue
        .migrate()
        .await
        .expect("migrate again moves nothing twice");

    let dead = queue.dead_jobs(10, 0).await.expect("dead");
    assert_eq!(dead.len(), 1);
    assert_eq!(dead[0].queue, "mail");
    assert_eq!(dead[0].failure, "timed out: still running after 30s");

    // And it can be put back, on its own queue, and run.
    let requeued = queue
        .requeue_dead(&dead[0].id)
        .await
        .expect("requeue")
        .expect("a new row");
    let row = queue.job(&requeued).await.expect("job").expect("the row");
    assert_eq!(row.queue, "mail");
    let worker = Worker::builder(&queue)
        .queues(["mail"])
        .poll_interval(Duration::from_millis(10))
        .register::<Echo>()
        .start()
        .expect("start");
    wait_for("the requeued job to run", || async {
        log(&t) == vec!["ran 1"]
    })
    .await;
    worker.shutdown(Duration::from_secs(5)).await.expect("stop");
}

// ---------------------------------------------------------------------------
// The transactional enqueue
// ---------------------------------------------------------------------------

/// A job enqueued in a transaction commits with it, and a worker's relay
/// delivers it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_job_enqueued_in_a_committed_transaction_runs() {
    queue_or_skip!(queue);
    let pool = queue_pool(&queue).await;
    let t = token("in-tx");

    let mut tx = pool.begin().await.expect("begin");
    queue
        .enqueue(Echo {
            token: t.clone(),
            n: 1,
        })
        .in_tx(&mut tx)
        .await
        .expect("enqueue in the transaction");
    assert_eq!(
        queue.stats().await.expect("stats").ready,
        0,
        "nothing is visible before the commit"
    );
    tx.commit().await.expect("commit");

    let worker = Worker::builder(&queue)
        .poll_interval(Duration::from_millis(10))
        .register::<Echo>()
        .start()
        .expect("start");
    wait_for("the relayed job to run", || async { log(&t) == ["ran 1"] }).await;
    worker.shutdown(Duration::from_secs(5)).await.expect("stop");
}

/// A rollback takes the job with it: no relay ever sees it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_rolled_back_transaction_takes_its_job_with_it() {
    queue_or_skip!(queue);
    let pool = queue_pool(&queue).await;
    let t = token("in-tx-rollback");

    let mut tx = pool.begin().await.expect("begin");
    queue
        .enqueue(Echo {
            token: t.clone(),
            n: 1,
        })
        .in_tx(&mut tx)
        .await
        .expect("enqueue in the transaction");
    tx.rollback().await.expect("rollback");

    let worker = Worker::builder(&queue)
        .poll_interval(Duration::from_millis(10))
        .register::<Echo>()
        .start()
        .expect("start");
    tokio::time::sleep(Duration::from_millis(800)).await;
    worker.shutdown(Duration::from_secs(5)).await.expect("stop");

    assert!(log(&t).is_empty(), "the job ran: {:?}", log(&t));
    let outbox: i64 = sqlx::query_scalar("SELECT count(*) FROM queue_outbox")
        .fetch_one(&pool)
        .await
        .expect("count");
    assert_eq!(outbox, 0);
    assert_eq!(queue.stats().await.expect("stats").total(), 0);
}

/// The pool a test queue runs on, for a transaction in the same schema.
async fn queue_pool(queue: &Queue) -> sqlx::PgPool {
    queue.pg_pool().expect("a Postgres queue").clone()
}

// ---------------------------------------------------------------------------
// Being told, rather than asking
// ---------------------------------------------------------------------------

/// The claim about `LISTEN`/`NOTIFY`, stated so it cannot pass by accident.
///
/// Both polls are set to an hour, far past [`common::HANG`]. A worker
/// that polls cannot start this job before `wait_for` calls the test hung,
/// so the only way the test passes is if the enqueue woke it. (The window
/// was 5 s with one-minute polls; a loaded machine ran past it.)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_enqueue_wakes_a_worker_that_would_otherwise_be_asleep() {
    queue_or_skip!(queue);
    let token = token("notify-wakes");

    let worker = Worker::builder(&queue)
        .concurrency(1)
        // An hour each. Neither is allowed to be what makes this work.
        .poll_interval(Duration::from_secs(3600))
        .safety_poll(Duration::from_secs(3600))
        .register::<Echo>()
        .start()
        .expect("the worker started");

    // Let it reach the idle branch and the listener attach before the row
    // lands, which is the case the notification exists for.
    tokio::time::sleep(Duration::from_millis(400)).await;

    let started = std::time::Instant::now();
    queue
        .enqueue(Echo {
            token: token.clone(),
            n: 1,
        })
        .await
        .expect("enqueued");

    wait_for("the job to run", || async { !log(&token).is_empty() }).await;

    let waited = started.elapsed();
    assert_eq!(log(&token), ["ran 1"]);
    assert!(
        waited < Duration::from_secs(3600),
        "woken by the enqueue, not by a poll: waited {waited:?}"
    );

    worker
        .shutdown(Duration::from_secs(5))
        .await
        .expect("the worker stopped");
}

/// With the listener off, the poll is the mechanism again.
///
/// The fallback has to work, because it is what a Postgres deployment runs
/// when its connection limit cannot spare a session per worker.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_worker_told_not_to_listen_still_finds_the_work() {
    queue_or_skip!(queue);
    let token = token("no-listen");

    let worker = Worker::builder(&queue)
        .concurrency(1)
        .listen(false)
        .poll_interval(Duration::from_millis(100))
        .register::<Echo>()
        .start()
        .expect("the worker started");

    queue
        .enqueue(Echo {
            token: token.clone(),
            n: 7,
        })
        .await
        .expect("enqueued");

    wait_for("the polled job to run", || async {
        !log(&token).is_empty()
    })
    .await;
    assert_eq!(log(&token), ["ran 7"]);

    worker
        .shutdown(Duration::from_secs(5))
        .await
        .expect("the worker stopped");
}

// ---------------------------------------------------------------------------
// The pool
// ---------------------------------------------------------------------------

/// A pool too small for the queue's own calls is refused when the worker
/// starts, with the size it needs, and not found out under load.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_worker_refuses_a_pool_its_own_calls_cannot_fit_in() {
    pool_or_skip!(pool);
    let small = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .connect_with((*pool.connect_options()).clone())
        .await
        .expect("a small pool");
    let queue = Queue::from_pool(small);
    queue.migrate().await.expect("migrate");
    let refused = Worker::builder(&queue)
        .register::<Echo>()
        .start()
        .err()
        .expect("a two-connection pool is refused");
    let text = refused.to_string();
    assert!(text.contains("too small"), "{text}");
    assert!(text.contains("help:"), "{text}");
}

/// The readiness probe reads no table, and it still fails while the
/// queue's tables are missing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_probe_fails_until_the_tables_exist() {
    pool_or_skip!(pool);
    let queue = Queue::from_pool(pool);
    let missing = queue.ping().await.expect_err("no tables yet");
    assert!(missing.to_string().contains("help:"), "{missing}");
    queue.migrate().await.expect("migrate");
    queue.ping().await.expect("the tables are there");
}

/// `in_tx` takes the connection a transaction runs on, so a raw `sqlx`
/// transaction and the connection of any other transaction type both work.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn in_tx_takes_any_transaction_s_connection() {
    queue_or_skip!(queue);
    let pool = queue.pg_pool().expect("a Postgres queue").clone();
    let t = token("in-tx-conn");
    let mut tx = pool.begin().await.expect("begin");
    let conn: &mut sqlx::PgConnection = &mut tx;
    queue
        .enqueue(Echo {
            token: t.clone(),
            n: 1,
        })
        .in_tx(conn)
        .await
        .expect("enqueue in the transaction");
    tx.commit().await.expect("commit");
    let pending: i64 = sqlx::query_scalar("SELECT count(*) FROM queue_outbox")
        .fetch_one(&pool)
        .await
        .expect("count");
    assert_eq!(pending, 1);
}

// ---------------------------------------------------------------------------
// The outbox relay in every process (DECISIONS.md Part 8)
// ---------------------------------------------------------------------------

/// Writes `n` jobs with `in_tx` in one committed transaction.
async fn in_tx_committed(queue: &Queue, t: &str, n: u32) {
    let pool = queue_pool(queue).await;
    let mut tx = pool.begin().await.expect("begin");
    for i in 0..n {
        queue
            .enqueue(Echo {
                token: t.to_string(),
                n: i,
            })
            .in_tx(&mut tx)
            .await
            .expect("enqueue in the transaction");
    }
    tx.commit().await.expect("commit");
}

/// A web process: the jobs plugin with no worker, as `JobsConfig::new`
/// builds it. Its relay moves what a page enqueued in a transaction to the
/// queue, though no worker runs anywhere.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_web_process_with_no_worker_moves_what_in_tx_wrote() {
    use brocanth::plugin_api::Plugin as _;
    queue_or_skip!(queue);
    let t = token("web-relay");
    let mut app = brocanth::plugin_app::AppBuilder::new()
        .plugin(brocanth_jobs::JobsPlugin::new(
            brocanth_jobs::JobsConfig::new(queue.clone()),
        ))
        .build()
        .expect("builds");
    app.start().expect("starts");

    in_tx_committed(&queue, &t, 3).await;
    wait_for("the outbox to reach the queue", || async {
        let stats = queue.stats().await.expect("stats");
        stats.ready == 3 && stats.outbox_pending == 0
    })
    .await;
    assert!(log(&t).is_empty(), "no worker runs here: {:?}", log(&t));

    let report = app.shutdown(
        brocanth::plugin_shutdown::ShutdownReason::Requested,
        Some(Duration::from_secs(10)),
    );
    assert!(report.failures().is_empty(), "{report}");
}

/// Two processes, each with its own relay, on one outbox. Each relay takes
/// rows with `SKIP LOCKED` under a lease, so every job reaches the queue
/// exactly once and neither relay waits for the other.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_processes_relaying_at_once_move_each_job_once() {
    queue_or_skip!(first);
    let t = token("two-relays");
    // A second process: its own pool and its own queue on the same schema.
    let other_pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(4)
        .connect_with((*queue_pool(&first).await.connect_options()).clone())
        .await
        .expect("a second pool");
    let second = Queue::from_pool(other_pool);

    in_tx_committed(&first, &t, 300).await;
    // Small batches, so both relays have work in the same moment.
    let config = brocanth_jobs::RelayConfig {
        batch: 7,
        idle: Duration::from_millis(5),
        ..brocanth_jobs::RelayConfig::default()
    };
    let a = first.relay_with(config.clone()).expect("relay a");
    let b = second.relay_with(config).expect("relay b");
    assert!(a.is_running() && b.is_running());

    wait_for("every row to reach the queue", || async {
        let stats = first.stats().await.expect("stats");
        stats.outbox_pending == 0 && stats.ready == 300
    })
    .await;
    let pool = queue_pool(&first).await;
    let (rows, distinct): (i64, i64) =
        sqlx::query_as("SELECT count(*), count(DISTINCT payload) FROM queue_bulk")
            .fetch_one(&pool)
            .await
            .expect("count");
    assert_eq!(
        (rows, distinct),
        (300, 300),
        "a job reached the queue twice"
    );
    a.stop().await;
    b.stop().await;
}

/// The claim about the wake, stated so it cannot pass by accident: the
/// relay's idle poll is an hour, far past [`common::HANG`], so the only way
/// the job reaches the queue is that `in_tx` woke the relay of its process.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn in_tx_wakes_the_relay_of_its_process() {
    queue_or_skip!(queue);
    let t = token("relay-wake");
    let relay = queue
        .relay_with(brocanth_jobs::RelayConfig {
            idle: Duration::from_millis(20),
            idle_max: Duration::from_secs(3600),
            ..brocanth_jobs::RelayConfig::default()
        })
        .expect("the relay started");
    // Let its first look find nothing and the hour-long wait begin, which
    // is the case the wake exists for.
    tokio::time::sleep(Duration::from_millis(400)).await;

    in_tx_committed(&queue, &t, 1).await;
    wait_for("the woken relay to move the job", || async {
        queue.stats().await.expect("stats").ready == 1
    })
    .await;
    relay.stop().await;
}

/// `Queue::stats` counts the outbox and dates its oldest row by the
/// database's clock, so an outbox that no relay moves is seen long before
/// the 100,000-row refusal.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stats_count_the_outbox_and_date_its_oldest_row() {
    queue_or_skip!(queue);
    let t = token("outbox-stats");
    let pool = queue_pool(&queue).await;

    let empty = queue.stats().await.expect("stats");
    assert_eq!((empty.outbox_pending, empty.outbox_oldest_age), (0, None));

    // No relay runs here.
    in_tx_committed(&queue, &t, 3).await;
    // The oldest row was written 90 s ago, by the database's clock.
    sqlx::query(
        "UPDATE queue_outbox SET enqueued_at = now() - interval '90 seconds' \
          WHERE id = (SELECT min(id) FROM queue_outbox)",
    )
    .execute(&pool)
    .await
    .expect("age the oldest row");
    let stuck = queue.stats().await.expect("stats");
    assert_eq!(stuck.outbox_pending, 3);
    let age = stuck.outbox_oldest_age.expect("an age");
    assert!(
        age >= Duration::from_secs(90) && age < Duration::from_secs(150),
        "{age:?}"
    );
    assert_eq!(stuck.total(), 0, "an outbox row is not on the queue");

    let relay = queue.relay().expect("the relay started");
    wait_for("the relay to empty the outbox", || async {
        let stats = queue.stats().await.expect("stats");
        stats.ready == 3 && stats.outbox_pending == 0 && stats.outbox_oldest_age.is_none()
    })
    .await;
    relay.stop().await;
}
