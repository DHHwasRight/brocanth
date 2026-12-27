//! `Orm::migrate_locked`: two runs at one moment apply each migration once,
//! on a pool that is read-only and has a statement timeout.
//!
//! Skipped, with a line that says so, unless `BROCANTH_MODEL_TEST_POSTGRES`
//! or `BROCANTH_TEST_DATABASE_URL` names a server. The test works in a
//! schema of its own, made at the start and dropped at the end.

#![cfg(feature = "db")]

#[path = "../fixtures/blog.rs"]
mod blog;

use std::time::{Duration, Instant};

use blog::migration::Migrator;
use brocanth_db::sqlx::{self, AssertSqlSafe};
use brocanth_db::{Db, DbConfig};
use brocanth_model::migrating::LOCK;
use brocanth_model::sea_orm_migration::{MigrationStatus, MigratorTrait};
use brocanth_model::testing::{skipped, Harness};
use brocanth_model::Orm;

#[tokio::test]
async fn two_runs_at_once_apply_each_migration_once() {
    let Some(url) = Harness::postgres_url() else {
        skipped(
            "no Postgres server; set BROCANTH_MODEL_TEST_POSTGRES or \
             BROCANTH_TEST_DATABASE_URL to run this",
        );
        return;
    };
    let schema = format!(
        "brocanth_model_migrating_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .subsec_nanos()
    );
    let admin = Db::connect(&DbConfig::new(url.clone()))
        .await
        .expect("connect");
    sqlx::query(AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
        .execute(admin.pool())
        .await
        .expect("create schema");

    // The limits a server's pool can carry: a migration must not inherit
    // them.
    let mut cfg = DbConfig::new(url);
    cfg.search_path = vec![schema.clone()];
    cfg.read_only = true;
    cfg.statement_timeout = Some(Duration::from_secs(1));
    let db = Db::connect(&cfg).await.expect("connect in the schema");
    let orm = Orm::from_db(&db);

    let run = || orm.migrate_locked(async |txn| Migrator::up(txn, None).await);
    let (a, b) = tokio::join!(run(), run());
    a.expect("first run");
    b.expect("second run");

    let status = orm
        .migrate_locked(async |txn| Migrator::get_migration_with_status(txn).await)
        .await
        .expect("status");
    assert!(!status.is_empty());
    assert!(status
        .iter()
        .all(|m| m.status() == MigrationStatus::Applied));

    // A failed run rolls back, and the next run is not blocked by a lock.
    let failed = orm
        .migrate_locked(async |_txn| -> Result<(), _> {
            Err(brocanth_model::sea_orm::DbErr::Custom("stop".into()))
        })
        .await;
    assert!(failed.is_err());
    orm.migrate_locked(async |txn| Migrator::down(txn, Some(1)).await)
        .await
        .expect("down after a failed run");

    db.close().await;
    sqlx::query(AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
        .execute(admin.pool())
        .await
        .expect("drop schema");
    admin.close().await;
}

#[tokio::test]
async fn a_run_waits_for_another_run_past_the_pool_and_lock_timeouts() {
    let Some(url) = Harness::postgres_url() else {
        skipped(
            "no Postgres server; set BROCANTH_MODEL_TEST_POSTGRES or \
             BROCANTH_TEST_DATABASE_URL to run this",
        );
        return;
    };
    let schema = format!(
        "brocanth_model_migrating_wait_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .subsec_nanos()
    );
    let admin = Db::connect(&DbConfig::new(url.clone()))
        .await
        .expect("connect");
    sqlx::query(AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
        .execute(admin.pool())
        .await
        .expect("create schema");

    // A session with a short statement_timeout and a shorter lock_timeout,
    // as a pool, a role or a database can set: neither may end the wait
    // for another run.
    let mut cfg = DbConfig::new(url);
    cfg.max_connections = 1;
    cfg.search_path = vec![schema.clone()];
    cfg.statement_timeout = Some(Duration::from_millis(200));
    cfg.application_name = Some(format!("{schema}_waiter"));
    let options = cfg
        .connect_options()
        .expect("options")
        .options([("lock_timeout", "100")]);
    let pool = cfg
        .pool_options()
        .expect("pool options")
        .connect_with(options)
        .await
        .expect("connect in the schema");
    let db = Db::from_pool(pool);
    let orm = Orm::from_db(&db);

    // Another run: a session that holds the lock.
    let mut holder = admin.pool().acquire().await.expect("acquire").detach();
    sqlx::query("SELECT pg_advisory_lock($1)")
        .bind(LOCK)
        .execute(&mut holder)
        .await
        .expect("take the lock");
    let done = std::cell::Cell::new(false);
    let run = async {
        let result = orm
            .migrate_locked(async |txn| Migrator::up(txn, None).await)
            .await;
        done.set(true);
        result
    };
    let release = async {
        // Hold the lock until the run waits for it, then well past both
        // timeouts. A run that ends first failed its wait.
        let started = Instant::now();
        loop {
            if done.get() {
                return false;
            }
            let waiting: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_locks l JOIN pg_stat_activity a USING (pid) \
                 WHERE l.locktype = 'advisory' AND NOT l.granted AND a.application_name = $1",
            )
            .bind(format!("{schema}_waiter"))
            .fetch_one(admin.pool())
            .await
            .expect("read pg_locks");
            if waiting > 0 {
                break;
            }
            assert!(
                started.elapsed() < Duration::from_secs(30),
                "the run never waited for the lock"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        tokio::time::sleep(Duration::from_millis(600)).await;
        sqlx::query("SELECT pg_advisory_unlock($1)")
            .bind(LOCK)
            .execute(&mut holder)
            .await
            .expect("release the lock");
        true
    };
    let (applied, waited) = tokio::join!(run, release);
    applied.expect("the run waits for the lock, then applies");
    assert!(waited, "the run did not wait for the lock");

    // The pool keeps its own settings: SET LOCAL ended with the run.
    let (statement, lock): (String, String) = sqlx::query_as(
        "SELECT current_setting('statement_timeout'), current_setting('lock_timeout')",
    )
    .fetch_one(db.pool())
    .await
    .expect("read the settings");
    assert_eq!((statement.as_str(), lock.as_str()), ("200ms", "100ms"));

    sqlx::Connection::close(holder).await.expect("close");
    db.close().await;
    sqlx::query(AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
        .execute(admin.pool())
        .await
        .expect("drop schema");
    admin.close().await;
}
