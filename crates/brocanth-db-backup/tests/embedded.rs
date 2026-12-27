//! WAL archiving on a real embedded server: `basic_archive` into the
//! spool, the archiver into an `FsBucket`, and a restart that resumes.
//!
//! Each test skips when the Postgres archive is not on the machine, unless
//! `BROCANTH_EMBEDDED_TEST=1` lets it download it (`mise run embedded`).
//! nextest runs this binary in the `embedded-postgres` group, one test at a
//! time (`.config/nextest.toml`).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use brocanth_db::embedded::{
    archive_on_machine, fetch_archive, EmbeddedConfig, EmbeddedPostgres, Mode, WalArchiving,
    ARCHIVE_ENV, WAL_SPOOL,
};
use brocanth_db::{Db, DbConfig};
use brocanth_db_backup::{
    db_backups, decode, sha256_hex, Archiver, ArchiverConfig, ArchiverState, BaseBackup,
    BaseBackupConfig, BaseBackups, BaseSource, Chain, ChainListing, Encryption, Lsn, Retention,
    WalKind, PLAIN_SHA256,
};
use brocanth_scaffold::testing::ScratchDir;
use brocanth_storage::{Bucket, FsBucket, ObjectPath};

fn can_run(test: &str) -> bool {
    if archive_on_machine() || std::env::var_os("BROCANTH_EMBEDDED_TEST").is_some() {
        return true;
    }
    eprintln!(
        "{test}: skipped, no Postgres archive on this machine\n\
         help: set BROCANTH_EMBEDDED_TEST=1 to download it once (`mise run embedded`), \
         or set {ARCHIVE_ENV} to the archive file"
    );
    false
}

/// The test's directory under cargo's temporary target directory, with
/// everything but `server/` removed. The test deletes it when it passes,
/// and keeps it when it fails (`ScratchDir`).
fn fresh(name: &str) -> ScratchDir {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            if entry.file_name() != "server" {
                let path = entry.path();
                let _ = std::fs::remove_dir_all(&path).or_else(|_| std::fs::remove_file(&path));
            }
        }
    }
    std::fs::create_dir_all(&dir).expect("the directory");
    ScratchDir::new(dir)
}

/// A production server on `dir` with WAL archiving, from the archive file.
fn production(dir: &Path) -> EmbeddedConfig {
    let mut config = EmbeddedConfig::new(dir.join("pg"), "app");
    config.mode = Mode::Production;
    config.archive = Some(fetch_archive().unwrap_or_else(|e| panic!("{e}")));
    config.app_role = Some("app".to_string());
    config.wal_archiving = Some(WalArchiving::default());
    config
}

/// The superuser's pool on the `postgres` database: `pg_switch_wal` needs
/// it.
async fn superuser(dir: &Path, server: &EmbeddedPostgres) -> Db {
    let password = std::fs::read_to_string(dir.join("pg/password")).expect("the password");
    let url = format!(
        "postgres://postgres:{password}@localhost:{}/postgres",
        server.port()
    );
    Db::connect(&DbConfig::new(url))
        .await
        .expect("the pool connects")
}

async fn text(db: &Db, sql: &str) -> String {
    let (value,): (String,) = brocanth_db::sqlx::query_as(brocanth_db::sqlx::AssertSqlSafe(sql))
        .fetch_one(db.pool())
        .await
        .unwrap_or_else(|e| panic!("{sql}: {e}"));
    value
}

/// Writes rows, then closes the current segment. Its name.
async fn write_and_switch(db: &Db, rows: i32) -> String {
    brocanth_db::sqlx::query("CREATE TABLE IF NOT EXISTS kept (n int)")
        .execute(db.pool())
        .await
        .expect("create");
    brocanth_db::sqlx::query("INSERT INTO kept SELECT generate_series(1, $1)")
        .bind(rows)
        .execute(db.pool())
        .await
        .expect("insert");
    let segment = text(db, "SELECT pg_walfile_name(pg_current_wal_lsn())").await;
    text(db, "SELECT pg_switch_wal()::text").await;
    segment
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn config(
    spool: PathBuf,
    chain: Chain,
    timeline: u32,
    key: &age::x25519::Identity,
) -> ArchiverConfig {
    let mut config = ArchiverConfig::new(
        spool,
        chain,
        timeline,
        Encryption::Age(vec![key.to_public()]),
    );
    config.poll = Duration::from_millis(50);
    config
}

#[test]
fn a_real_server_archives_each_segment_once_and_a_restart_resumes() {
    if !can_run("a_real_server_archives_each_segment_once_and_a_restart_resumes") {
        return;
    }
    let dir = fresh("wal-archiving");
    let runtime = tokio::runtime::Runtime::new().expect("a runtime");
    let store = Arc::new(FsBucket::open(dir.join("store")).expect("a store"));
    let key = age::x25519::Identity::generate();
    let config_pg = production(&dir);

    let server = EmbeddedPostgres::start(&config_pg).expect("the server starts");
    let spool = server.wal_spool();
    assert_eq!(
        spool,
        std::fs::canonicalize(dir.join("pg"))
            .unwrap()
            .join(WAL_SPOOL)
    );
    let identity = server.cluster().expect("the identity");
    assert_eq!(identity.major, 18);
    assert_eq!(identity.timeline, 1);
    let chain = Chain::new("app", &identity).expect("a chain");
    let db = runtime.block_on(superuser(&dir, &server));
    runtime.block_on(async {
        assert_eq!(text(&db, "SHOW archive_mode").await, "on");
        assert_eq!(text(&db, "SHOW archive_library").await, "basic_archive");
        assert_eq!(text(&db, "SHOW archive_timeout").await, "1min");
        assert_eq!(
            text(&db, "SHOW basic_archive.archive_directory").await,
            spool.display().to_string()
        );
        // initdb turned data checksums on (§1.4): pg_rewind needs them.
        assert_eq!(text(&db, "SHOW data_checksums").await, "on");
        assert_eq!(
            text(
                &db,
                "SELECT system_identifier::text FROM pg_control_system()"
            )
            .await,
            identity.system_identifier.to_string()
        );
    });

    let archiver =
        Archiver::start(store.clone(), config(spool.clone(), chain.clone(), 1, &key)).unwrap();
    let first = runtime.block_on(write_and_switch(&db, 1000));
    let object = |name: &str| {
        ObjectPath::parse(&format!("{}{name}.zst.age", chain.wal_prefix())).expect("a path")
    };
    wait_for("the first segment in the store", || {
        runtime.block_on(store.head(&object(&first))).is_ok()
    });
    wait_for("an empty spool", || archiver.status().spool_files == 0);
    let status = archiver.status();
    assert_eq!(status.state, ArchiverState::Running);
    assert!(status.archived_total >= 1, "{status:?}");
    assert_eq!(status.failures_total, 0, "{status:?}");
    // The stored segment is the whole 16 MiB file, smaller after zstd (the
    // first one holds initdb's WAL).
    let stored = runtime.block_on(async {
        let got = store.get(&object(&first), None).await.expect("stored");
        let hash = got
            .head
            .metadata
            .get(PLAIN_SHA256)
            .cloned()
            .expect("a hash");
        (got.bytes().await.expect("bytes"), hash)
    });
    let plain = decode(&stored.0, true, std::slice::from_ref(&key)).expect("decode");
    assert_eq!(plain.len(), 16 << 20);
    assert_eq!(sha256_hex(&plain), stored.1);
    assert!(stored.0.len() < plain.len() / 4, "{} bytes", stored.0.len());

    // The archiver stops; the server goes on and closes another segment,
    // which waits in the spool through a restart.
    archiver.stop();
    let pending = runtime.block_on(write_and_switch(&db, 1000));
    wait_for("the second segment in the spool", || {
        spool.join(&pending).is_file()
    });
    assert!(runtime.block_on(store.head(&object(&pending))).is_err());
    runtime.block_on(db.close());
    server.stop().expect("the server stops");

    let server = EmbeddedPostgres::start(&config_pg).expect("it starts again");
    assert_eq!(server.cluster().expect("the identity"), identity);
    let archiver =
        Archiver::start(store.clone(), config(spool.clone(), chain.clone(), 1, &key)).unwrap();
    wait_for("the pending segment in the store", || {
        runtime.block_on(store.head(&object(&pending))).is_ok()
    });
    wait_for("an empty spool", || archiver.status().spool_files == 0);
    // Once each: one object per name, and the first one never rewritten.
    let listed = runtime
        .block_on(store.list(&chain.wal_prefix()))
        .expect("a listing");
    let names: Vec<&str> = listed.iter().map(|l| l.path.as_str()).collect();
    assert_eq!(
        names
            .iter()
            .filter(|n| n.ends_with(&format!("{first}.zst.age")))
            .count(),
        1
    );
    let again = runtime
        .block_on(async {
            store
                .get(&object(&first), None)
                .await
                .unwrap()
                .bytes()
                .await
        })
        .unwrap();
    assert_eq!(again, stored.0);
    archiver.stop();
    server.stop().expect("the server stops");
}

#[test]
fn a_server_setting_that_archiving_owns_is_refused_at_start() {
    if !can_run("a_server_setting_that_archiving_owns_is_refused_at_start") {
        return;
    }
    let dir = fresh("wal-archiving-owned");
    let mut config = production(&dir);
    config.server.other = vec!["archive_command = 'cp %p /elsewhere/%f'".to_string()];
    let error = EmbeddedPostgres::start(&config)
        .expect_err("refused")
        .to_string();
    assert!(
        error.contains("`archive_command` is one WAL archiving sets"),
        "{error}"
    );
    assert!(error.contains("help: "), "{error}");
    assert!(!dir.join("pg/data").exists(), "nothing started");
}

/// The base backup's tar, decrypted, written to `dir` with its manifest
/// beside it, and checked by the archive's `pg_verifybackup` (§1.4: a tar
/// backup needs `--no-parse-wal`).
fn verify_tar(pg: &Path, dir: &Path, plain: &[u8]) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("base.tar"), plain).unwrap();
    let extracted = Command::new("tar")
        .arg("-xf")
        .arg(dir.join("base.tar"))
        .arg("-C")
        .arg(dir)
        .arg("backup_manifest")
        .status()
        .expect("tar runs");
    assert!(extracted.success(), "the tar holds backup_manifest");
    let bin = pg
        .join("server")
        .join(brocanth_db::embedded::POSTGRES_VERSION)
        .join("bin");
    let out = Command::new(bin.join("pg_verifybackup"))
        .arg("--no-parse-wal")
        .arg(dir)
        .output()
        .expect("pg_verifybackup runs");
    assert!(
        out.status.success(),
        "pg_verifybackup: {}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

fn wait_long(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(180);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// The nightly test of phase 2 (§10): a chain with two base backups, and
/// retention that drops the first with the WAL before the second.
#[test]
fn two_base_backups_make_a_chain_and_retention_drops_the_first() {
    if !can_run("two_base_backups_make_a_chain_and_retention_drops_the_first") {
        return;
    }
    let dir = fresh("base-backups");
    let runtime = tokio::runtime::Runtime::new().expect("a runtime");
    let store: Arc<dyn Bucket> = Arc::new(FsBucket::open(dir.join("store")).expect("a store"));
    let key = age::x25519::Identity::generate();
    let config_pg = production(&dir);
    let server = EmbeddedPostgres::start(&config_pg).expect("the server starts");
    let identity = server.cluster().expect("the identity");
    let chain = Chain::new("app", &identity).expect("a chain");
    let db = runtime.block_on(superuser(&dir, &server));
    let archiver = Archiver::start(
        store.clone(),
        config(server.wal_spool(), chain.clone(), identity.timeline, &key),
    )
    .unwrap();
    runtime.block_on(async {
        write_and_switch(&db, 1000).await;
        // A spread checkpoint of initdb's dirty buffers takes about 100 s
        // (measured): a forced one now keeps the test short.
        brocanth_db::sqlx::query("CHECKPOINT")
            .execute(db.pool())
            .await
            .expect("a checkpoint");
    });

    let client = server.superuser_client(&config_pg).expect("a client");
    let mut base = BaseBackupConfig::new(
        chain.clone(),
        identity.timeline,
        Encryption::Age(vec![key.to_public()]),
        BaseSource::pg_basebackup(client),
    );
    base.poll = Duration::from_millis(50);
    base.check_every = Duration::from_millis(200);
    base.wal_wait = Duration::from_secs(120);
    base.retention = Retention { days: 0, min: 1 };

    // The scheduler takes the first at once: the chain has none (E13).
    let scheduler = BaseBackups::start(store.clone(), base.clone()).expect("a scheduler");
    wait_long("the first base backup", || {
        let status = scheduler.status();
        assert!(status.last_error.is_none(), "{status:?}");
        status.completed_total == 1
    });
    let first = scheduler.status().last.expect("the first");
    scheduler.stop();
    assert_eq!(
        first.system_identifier,
        identity.system_identifier.to_string()
    );
    assert_eq!(first.timeline, 1);
    assert_eq!(first.encryption, "age");
    let stored = runtime
        .block_on(async {
            store
                .get(&chain.base_object(&first.id, &base.encryption), None)
                .await?
                .bytes()
                .await
        })
        .expect("the tar");
    assert_eq!(sha256_hex(&stored), first.sha256);
    let plain = decode(&stored, true, std::slice::from_ref(&key)).expect("decode");
    assert_eq!(plain.len() as u64, first.plain_bytes);
    verify_tar(&dir.join("pg"), &dir.join("verify-first"), &plain);
    drop((stored, plain));

    // More rows, a second base backup; its ID is a later second.
    runtime.block_on(write_and_switch(&db, 1000));
    std::thread::sleep(Duration::from_millis(1100));
    let backup = BaseBackup::new(store.clone(), base);
    let second = backup.run().expect("the second base backup");
    assert!(second.id > first.id);
    assert!(Lsn::parse(&second.start_lsn) > Lsn::parse(&first.stop_lsn));

    let listing = runtime
        .block_on(ChainListing::read(&*store, &chain))
        .expect("a listing");
    assert_eq!(listing.backups, [first.clone(), second.clone()]);
    let before = listing.wal.len();
    // Every segment of each backup's range is in the store (E6).
    for b in [&first, &second] {
        for name in [&b.start_wal, &b.stop_wal] {
            assert!(
                listing.wal.iter().any(|w| w.name.as_str() == name.as_str()),
                "{name} of {}",
                b.id
            );
        }
    }

    let plan = backup.retain().expect("retention");
    assert_eq!(plan.backups, std::slice::from_ref(&first.id));
    assert!(!plan.wal.is_empty(), "{plan:?}");
    let listing = runtime
        .block_on(ChainListing::read(&*store, &chain))
        .expect("a listing");
    assert_eq!(listing.backups, std::slice::from_ref(&second));
    assert!(listing.incomplete.is_empty());
    assert!(!listing.base_objects.contains_key(&first.id));
    assert_eq!(listing.wal.len(), before - plan.wal.len());
    let floor = second.start_segment().expect("a start");
    for wal in &listing.wal {
        if wal.name.kind() != WalKind::History {
            assert!(
                wal.name.segment().unwrap() >= floor,
                "{}",
                wal.name.as_str()
            );
        }
    }
    assert!(listing
        .wal
        .iter()
        .any(|w| w.name.as_str() == second.start_wal));

    let report = db_backups(store.clone(), "app").expect("db-backups");
    assert!(report.contains(&second.id), "{report}");
    assert!(!report.contains(&first.id), "{report}");
    assert!(report.contains("recovery window: from"), "{report}");

    archiver.stop();
    runtime.block_on(db.close());
    server.stop().expect("the server stops");
}

/// A superuser pool on the `postgres` database with `password`.
async fn superuser_with(server: &EmbeddedPostgres, password: &str) -> Db {
    let url = format!(
        "postgres://postgres:{password}@localhost:{}/postgres",
        server.port()
    );
    Db::connect(&DbConfig::new(url))
        .await
        .expect("the pool connects")
}

/// The labels in `marks`, sorted.
async fn marks(db: &Db) -> Vec<String> {
    let rows: Vec<(String,)> =
        brocanth_db::sqlx::query_as("SELECT label FROM marks ORDER BY label")
            .fetch_all(db.pool())
            .await
            .expect("marks");
    rows.into_iter().map(|(label,)| label).collect()
}

async fn mark(db: &Db, label: &str) {
    brocanth_db::sqlx::query("INSERT INTO marks VALUES ($1)")
        .bind(label)
        .execute(db.pool())
        .await
        .expect("a mark");
}

/// `data/` is there, and nothing a recovery makes is left beside it.
fn untouched(pg: &Path) {
    assert!(pg.join("data/PG_VERSION").is_file(), "data/ stays");
    for scratch in [
        brocanth_db::embedded::DATA_RESTORE,
        brocanth_db_backup::RESTORE_WAL,
        brocanth_db::embedded::RECOVER_SWAP,
    ] {
        assert!(!pg.join(scratch).exists(), "{scratch} is left");
    }
}

/// The nightly test of phase 3 (§10): rows written before and after a
/// noted time, `db-recover --to` that time, and the rows match; a target
/// past the end of the archive and a wrong identity fail and leave
/// `data/`; `--latest` onto a new volume, and a swap a crash cut short;
/// `db-backup-verify` on the chain.
#[test]
fn a_recovery_to_a_time_keeps_the_rows_before_it_and_refuses_what_it_cannot_reach() {
    if !can_run("a_recovery_to_a_time_keeps_the_rows_before_it_and_refuses_what_it_cannot_reach") {
        return;
    }
    use brocanth_db_backup::{
        recover, recover_resume, verify_backup, RecoverConfig, RecoveryTarget, VerifyConfig,
    };
    use std::time::SystemTime;

    let dir = fresh("recover");
    let runtime = tokio::runtime::Runtime::new().expect("a runtime");
    let store: Arc<dyn Bucket> = Arc::new(FsBucket::open(dir.join("store")).expect("a store"));
    let key = age::x25519::Identity::generate();
    let mut config_pg = production(&dir);
    config_pg.superuser_password = Some("first-password".to_string());
    let server = EmbeddedPostgres::start(&config_pg).expect("the server starts");
    let identity = server.cluster().expect("the identity");
    let chain = Chain::new("app", &identity).expect("a chain");
    let db = runtime.block_on(superuser_with(&server, "first-password"));
    let archiver = Archiver::start(
        store.clone(),
        config(server.wal_spool(), chain.clone(), identity.timeline, &key),
    )
    .unwrap();
    runtime.block_on(async {
        brocanth_db::sqlx::query("CREATE TABLE marks (label text)")
            .execute(db.pool())
            .await
            .expect("create");
        write_and_switch(&db, 100).await;
        brocanth_db::sqlx::query("CHECKPOINT")
            .execute(db.pool())
            .await
            .expect("a checkpoint");
    });
    let client = server.superuser_client(&config_pg).expect("a client");
    let mut base = BaseBackupConfig::new(
        chain.clone(),
        identity.timeline,
        Encryption::Age(vec![key.to_public()]),
        BaseSource::pg_basebackup(client),
    );
    base.poll = Duration::from_millis(50);
    base.wal_wait = Duration::from_secs(120);
    let first = BaseBackup::new(store.clone(), base)
        .run()
        .expect("a base backup");

    // A row, the noted time, a row: each a second apart, so the target
    // falls between the two commits.
    runtime.block_on(mark(&db, "before"));
    std::thread::sleep(Duration::from_millis(1100));
    let noted = SystemTime::now();
    std::thread::sleep(Duration::from_millis(1100));
    runtime.block_on(mark(&db, "after"));
    let last = runtime.block_on(write_and_switch(&db, 1));
    let object = ObjectPath::parse(&format!("{}{last}.zst.age", chain.wal_prefix())).unwrap();
    wait_long("the last segment in the store", || {
        runtime.block_on(store.head(&object)).is_ok()
    });

    let pg = dir.join("pg");
    let to = |embedded: &EmbeddedConfig, target, identities: Vec<age::x25519::Identity>| {
        let mut config = RecoverConfig::new(embedded.clone(), "app", target, identities);
        config.log = Arc::new(|_: &str| {});
        config
    };
    // The application runs: refused before anything is read.
    let error = recover(
        store.clone(),
        &to(&config_pg, RecoveryTarget::Time(noted), vec![key.clone()]),
    )
    .expect_err("the application runs")
    .to_string();
    assert!(error.contains("a process runs the server"), "{error}");
    archiver.stop();
    runtime.block_on(db.close());
    server.stop().expect("the server stops");
    untouched(&pg);

    // A wrong identity fails at the backup's header.
    let stranger = age::x25519::Identity::generate();
    let error = recover(
        store.clone(),
        &to(&config_pg, RecoveryTarget::Time(noted), vec![stranger]),
    )
    .expect_err("a wrong identity")
    .to_string();
    assert!(
        error.contains("no identity given opens the base backup"),
        "{error}"
    );
    assert!(error.contains("help: "), "{error}");
    untouched(&pg);

    // Past the end: no commit in the archive after this time. Postgres
    // refuses to promote short of it.
    std::thread::sleep(Duration::from_millis(1100));
    let error = recover(
        store.clone(),
        &to(
            &config_pg,
            RecoveryTarget::Time(SystemTime::now()),
            vec![key.clone()],
        ),
    )
    .expect_err("past the end")
    .to_string();
    assert!(
        error.contains("the archive ends before the target"),
        "{error}"
    );
    assert!(error.contains("recovery ended before"), "{error}");
    untouched(&pg);

    // --latest onto a new volume: both rows, the binaries installed from
    // the archive, a password generated.
    let mut fresh_pg = config_pg.clone();
    fresh_pg.dir = dir.join("pg-new");
    fresh_pg.superuser_password = None;
    let latest = recover(
        store.clone(),
        &to(&fresh_pg, RecoveryTarget::Latest, vec![key.clone()]),
    )
    .expect("a recovery to the end");
    assert_eq!(latest.base, first);
    assert!(latest.before.is_none());
    assert!(
        latest.render().contains("there was no old cluster"),
        "{}",
        latest.render()
    );
    // A swap marker a crash left refuses the start, and --resume ends it.
    std::fs::write(
        dir.join("pg-new").join(brocanth_db::embedded::RECOVER_SWAP),
        r#"{"before":null,"started":"t"}"#,
    )
    .unwrap();
    let error = EmbeddedPostgres::start(&fresh_pg)
        .expect_err("a swap is pending")
        .to_string();
    assert!(error.contains("db-recover --resume"), "{error}");
    let resumed = recover_resume(&fresh_pg).expect("resumed");
    assert!(resumed.contains("finished the swap"), "{resumed}");
    let server = EmbeddedPostgres::start(&fresh_pg).expect("the new volume starts");
    let password = std::fs::read_to_string(dir.join("pg-new/password")).unwrap();
    let db = runtime.block_on(superuser_with(&server, password.trim()));
    assert_eq!(runtime.block_on(marks(&db)), ["after", "before"]);
    runtime.block_on(db.close());
    server.stop().expect("the server stops");

    // The recovery in place, with a new superuser password (E16).
    let mut second = config_pg.clone();
    second.superuser_password = Some("second-password".to_string());
    let recovered = recover(
        store.clone(),
        &to(&second, RecoveryTarget::Time(noted), vec![key.clone()]),
    )
    .expect("a recovery to the noted time");
    let report = recovered.render();
    assert_eq!(recovered.base, first);
    assert_eq!(recovered.timeline, 2, "{report}");
    let before = recovered.before.clone().expect("the old cluster");
    assert!(before.join("PG_VERSION").is_file(), "{report}");
    assert!(report.contains(&before.display().to_string()), "{report}");
    untouched(&pg);
    // The new timeline's history waits in the spool for the archiver.
    assert!(pg.join(WAL_SPOOL).join("00000002.history").is_file());
    let server = EmbeddedPostgres::start(&second).expect("it starts with the new password");
    assert_eq!(server.cluster().unwrap().timeline, 2);
    let db = runtime.block_on(superuser_with(&server, "second-password"));
    assert_eq!(runtime.block_on(marks(&db)), ["before"]);
    runtime.block_on(db.close());
    server.stop().expect("the server stops");

    // db-backup-verify restores the chain beside, checks it, and cleans up.
    let mut verify = VerifyConfig::new(second.clone(), "app", vec![key.clone()]);
    verify.work_dir = dir.join("verify");
    verify.log = Arc::new(|_: &str| {});
    let verified = verify_backup(store.clone(), &verify).expect("the chain verifies");
    let text = verified.render();
    assert_eq!(verified.base, first);
    assert!(
        verified
            .databases
            .iter()
            .any(|d| d.name == "app" && d.relations > 0),
        "{text}"
    );
    assert!(text.contains("pg_verifybackup"), "{text}");
    assert_eq!(
        std::fs::read_dir(dir.join("verify")).unwrap().count(),
        0,
        "the temporary restore is deleted"
    );
}

/// `count(*)` of `kept` on `db`.
async fn kept(db: &Db) -> i64 {
    let (n,): (i64,) = brocanth_db::sqlx::query_as("SELECT count(*) FROM kept")
        .fetch_one(db.pool())
        .await
        .expect("a count");
    n
}

/// The nightly test of phase 7 (§10): a standby cloned from the store
/// catches up from it, `db-promote` promotes it, and the old primary is
/// fenced: its archiver stops, its database stops, and the flag its
/// `/readyz` reads is set.
#[test]
fn a_standby_follows_the_store_is_promoted_and_the_old_primary_is_fenced() {
    if !can_run("a_standby_follows_the_store_is_promoted_and_the_old_primary_is_fenced") {
        return;
    }
    use brocanth_db::embedded::{cluster_role, ClusterRole, STANDBY_SIGNAL};
    use brocanth_db_backup::{
        clone_standby, promote, BackupSettings, Backups, CloneConfig, PromoteConfig, SettingsText,
        Standby, StandbyConfig,
    };
    use std::sync::atomic::{AtomicBool, Ordering};

    let dir = fresh("standby");
    let runtime = tokio::runtime::Runtime::new().expect("a runtime");
    let store: Arc<dyn Bucket> = Arc::new(FsBucket::open(dir.join("store")).expect("a store"));
    let key = age::x25519::Identity::generate();
    let quiet: brocanth_db_backup::Log = Arc::new(|_: &str| {});
    let recipients = vec![key.to_public().to_string()];
    let settings = BackupSettings::parse(&SettingsText {
        prefix: "app",
        recipients: &recipients,
        ..SettingsText::default()
    })
    .expect("the settings");
    // A standby holds the primary's passwords: both are given.
    let mut primary_pg = production(&dir);
    primary_pg.superuser_password = Some("su-password".to_string());
    primary_pg.app_password = Some("app-password".to_string());
    let primary = EmbeddedPostgres::start(&primary_pg).expect("the primary starts");
    let db = runtime.block_on(superuser_with(&primary, "su-password"));
    runtime.block_on(async {
        write_and_switch(&db, 100).await;
        brocanth_db::sqlx::query("CHECKPOINT")
            .execute(db.pool())
            .await
            .expect("a checkpoint");
    });
    let fenced = Arc::new(AtomicBool::new(false));
    let (mut archiving, mut base) = Backups::configs(
        &settings,
        primary.superuser_client(&primary_pg).unwrap(),
        quiet.clone(),
    )
    .expect("the configs");
    archiving.poll = Duration::from_millis(50);
    archiving.fence_every = Duration::from_secs(1);
    archiving.on_fence = Some(Arc::new({
        let fenced = fenced.clone();
        move |_| fenced.store(true, Ordering::Release)
    }));
    base.poll = Duration::from_millis(50);
    base.wal_wait = Duration::from_secs(120);
    let primary_backups =
        Backups::start(store.clone(), archiving, base).expect("the primary's backups");
    // The chain has no base backup: the scheduler takes one at once.
    wait_long("the first base backup", || {
        primary_backups
            .base_status()
            .is_some_and(|s| s.completed_total > 0)
    });

    // The clone: an empty dir becomes a standby, once.
    let mut standby_pg = primary_pg.clone();
    standby_pg.dir = dir.join("standby");
    let mut cloning = CloneConfig::new(standby_pg.clone(), "app", vec![key.clone()]);
    cloning.log = quiet.clone();
    let mut no_passwords = cloning.clone();
    no_passwords.embedded.superuser_password = None;
    let error = clone_standby(store.clone(), &no_passwords)
        .expect_err("the passwords are needed")
        .to_string();
    assert!(error.contains("superuser_password"), "{error}");
    let cloned = clone_standby(store.clone(), &cloning)
        .expect("the clone")
        .expect("an empty dir is cloned");
    assert!(cloned.render().contains("starts as a standby"));
    assert!(standby_pg.dir.join("data").join(STANDBY_SIGNAL).is_file());
    assert_eq!(cluster_role(&standby_pg.dir), ClusterRole::Standby);
    assert!(clone_standby(store.clone(), &cloning).unwrap().is_none());

    // The standby starts read-only, with the primary's rows.
    let standby = EmbeddedPostgres::start(&standby_pg).expect("the standby starts");
    let standby_db = runtime.block_on(superuser_with(&standby, "su-password"));
    assert_eq!(runtime.block_on(kept(&standby_db)), 100);
    let refused = runtime.block_on(
        brocanth_db::sqlx::query("INSERT INTO kept VALUES (0)").execute(standby_db.pool()),
    );
    assert!(refused.is_err(), "a standby takes no write");
    // The application role connects with the primary's password.
    let app = runtime
        .block_on(Db::connect(&DbConfig::new(standby.url().to_string())))
        .expect("the application's pool on the standby");
    // Its backups wait for the promotion.
    let (mut archiving, mut base) = Backups::configs(
        &settings,
        standby.superuser_client(&standby_pg).unwrap(),
        quiet.clone(),
    )
    .expect("the standby's configs");
    archiving.poll = Duration::from_millis(50);
    base.poll = Duration::from_millis(50);
    base.wal_wait = Duration::from_secs(120);
    let standby_backups =
        Backups::start(store.clone(), archiving, base).expect("the standby's backups");
    assert!(standby_backups.is_waiting());
    assert!(standby_backups.archiver_status().is_none());
    // The tab says why: the handle the plugin sets answers with the reason.
    let handle = brocanth_db_backup::BackupsHandle::new();
    handle.set_running(standby_backups.monitor());
    let why = handle.monitor().expect_err("off on a standby");
    assert!(why.contains("this server is a standby"), "{why}");
    assert!(why.contains("help: "), "{why}");
    let mut following = StandbyConfig::new(&standby_pg.dir, "app", vec![key.clone()]).unwrap();
    following.poll = Duration::from_millis(200);
    following.log = quiet.clone();
    let follower = Standby::start(store.clone(), following).expect("the prefetch");

    // The primary writes; the standby catches up from the store.
    runtime.block_on(write_and_switch(&db, 500));
    wait_long("the standby's catch-up", || {
        runtime.block_on(kept(&standby_db)) == 600
    });
    assert!(follower.status().fetched > 0, "{:?}", follower.status());

    // db-promote refuses what is no standby.
    let mut promoting =
        PromoteConfig::new(primary_pg.clone(), "app", vec![key.clone()], Duration::ZERO);
    promoting.log = quiet.clone();
    let error = promote(store.clone(), &promoting)
        .expect_err("the primary is no standby")
        .to_string();
    assert!(error.contains("it is no standby"), "{error}");
    // --force: the old primary still runs, for the fence.
    promoting.embedded = standby_pg.clone();
    promoting.force = true;
    let promoted = promote(store.clone(), &promoting).expect("the promotion");
    let report = promoted.render();
    assert_eq!(promoted.timeline_before, 1, "{report}");
    assert_eq!(promoted.timeline, 2, "{report}");
    assert!(report.contains("--force"), "{report}");
    assert_eq!(cluster_role(&standby_pg.dir), ClusterRole::Primary);
    wait_for("the prefetch's end", || follower.is_promoted());

    // The promoted server takes writes, archives its new timeline, and
    // starts its backups on it.
    runtime.block_on(async {
        brocanth_db::sqlx::query("INSERT INTO kept VALUES (0)")
            .execute(standby_db.pool())
            .await
            .expect("a write on the promoted server");
    });
    let history = ObjectPath::parse(&format!(
        "app/pg18-{}/wal/00000002.history.zst.age",
        primary.cluster().unwrap().system_identifier
    ))
    .unwrap();
    wait_long("the new timeline's history in the store", || {
        runtime.block_on(store.head(&history)).is_ok()
    });
    assert!(standby_backups.archiver_status().is_some());
    assert!(
        handle.monitor().is_ok(),
        "the tab reads the promoted server"
    );

    // The old primary reads timeline 2 and fences itself.
    wait_long("the fence", || primary_backups.is_fenced());
    assert!(fenced.load(Ordering::Acquire), "the readiness flag is set");
    assert!(primary_backups.base_status().is_none(), "no base backups");
    wait_long("the old primary's stop", || {
        !primary_pg.dir.join("data/postmaster.pid").exists()
    });

    follower.stop();
    standby_backups.stop();
    runtime.block_on(app.close());
    runtime.block_on(standby_db.close());
    standby.stop().expect("the promoted server stops");
    primary_backups.stop();
    runtime.block_on(db.close());
    primary
        .stop()
        .expect("the fenced primary's handle is released");
}

/// The host's outbound address: a standby that connects to it sends from
/// it, so only the streaming line of `pg_hba.conf` lets it in (E97).
fn streaming_address() -> Option<std::net::IpAddr> {
    let probe = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    probe.connect("192.0.2.1:9").ok()?;
    let ip = probe.local_addr().ok()?.ip();
    (!ip.is_loopback() && !ip.is_unspecified()).then_some(ip)
}

/// A CA and a certificate for `ip`, signed by it, under `dir`:
/// `ca.crt`, `server.crt`, `server.key` (mode 0600).
fn test_ca(dir: &Path, ip: std::net::IpAddr) -> [PathBuf; 3] {
    use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, Issuer, KeyPair, SanType};
    std::fs::create_dir_all(dir).expect("the TLS directory");
    let mut ca = CertificateParams::new(Vec::<String>::new()).expect("CA params");
    ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca.distinguished_name
        .push(DnType::CommonName, "brocanth streaming test CA");
    let ca_key = KeyPair::generate().expect("a CA key");
    let ca_cert = ca.self_signed(&ca_key).expect("the CA");
    let mut server = CertificateParams::new(vec!["localhost".to_string()]).expect("params");
    server.subject_alt_names.push(SanType::IpAddress(ip));
    let key = KeyPair::generate().expect("a key");
    let cert = server
        .signed_by(&key, &Issuer::new(ca, ca_key))
        .expect("signed");
    let files = [
        dir.join("ca.crt"),
        dir.join("server.crt"),
        dir.join("server.key"),
    ];
    std::fs::write(&files[0], ca_cert.pem()).expect("ca.crt");
    std::fs::write(&files[1], cert.pem()).expect("server.crt");
    std::fs::write(&files[2], key.serialize_pem()).expect("server.key");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&files[2], std::fs::Permissions::from_mode(0o600))
            .expect("the key's mode");
    }
    files
}

/// The WAL receiver's state on a standby: `streaming`, or empty while it
/// reads the store.
async fn receiver(db: &Db) -> String {
    let rows: Vec<(String,)> =
        brocanth_db::sqlx::query_as("SELECT status FROM pg_stat_wal_receiver")
            .fetch_all(db.pool())
            .await
            .expect("the receiver's row");
    rows.into_iter().next().map(|(s,)| s).unwrap_or_default()
}

/// The nightly test of phase 8 (§10): a standby that streams from the
/// primary over TLS, beside the store. It clones the primary with its slot,
/// streams the rows, and the primary's tab reads its lag. Stopped past the
/// slot's cap, it loses its slot: at the next start it reads the gap from
/// the store, its slot keeper makes the slot again, and it streams again.
/// `db-promote` refuses while the primary answers.
#[test]
fn a_streaming_standby_falls_back_to_the_store_when_the_cap_takes_its_slot() {
    let test = "a_streaming_standby_falls_back_to_the_store_when_the_cap_takes_its_slot";
    if !can_run(test) {
        return;
    }
    let Some(ip) = streaming_address() else {
        eprintln!("{test}: skipped, no address but loopback on this host");
        return;
    };
    use brocanth_db::embedded::replication::{SlotKeeper, PASSFILE};
    use brocanth_db::embedded::{StreamingPrimary, StreamingStandby};
    use brocanth_db_backup::{
        clone_from_primary_standby, promote, BackupSettings, Backups, CloneConfig, PromoteConfig,
        SettingsText, Standby, StandbyConfig,
    };
    use std::sync::Mutex;

    let dir = fresh("streaming");
    let runtime = tokio::runtime::Runtime::new().expect("a runtime");
    let store: Arc<dyn Bucket> = Arc::new(FsBucket::open(dir.join("store")).expect("a store"));
    let key = age::x25519::Identity::generate();
    let quiet: brocanth_db_backup::Log = Arc::new(|_: &str| {});
    let recipients = vec![key.to_public().to_string()];
    let settings = BackupSettings::parse(&SettingsText {
        prefix: "app",
        recipients: &recipients,
        archive_timeout: "1s",
        ..SettingsText::default()
    })
    .expect("the settings");
    let [ca, cert, tls_key] = test_ca(&dir.join("tls"), ip);
    let port = std::net::TcpListener::bind(("127.0.0.1", 0))
        .and_then(|l| l.local_addr())
        .expect("a free port")
        .port();
    let secret = "repl-password";
    let mut primary_pg = production(&dir);
    primary_pg.port = port;
    primary_pg.superuser_password = Some("su-password".to_string());
    primary_pg.app_password = Some("app-password".to_string());
    primary_pg.wal_archiving = Some(WalArchiving {
        timeout: Duration::from_secs(1),
    });
    let mut streaming = StreamingPrimary::new(
        ip.to_string(),
        vec![ip.to_string()],
        &cert,
        &tls_key,
        secret,
    );
    streaming.max_slot_wal_keep_size = "48MB".to_string();
    primary_pg.streaming = Some(streaming);
    let primary = EmbeddedPostgres::start(&primary_pg).expect("the primary starts");
    let db = runtime.block_on(superuser_with(&primary, "su-password"));
    runtime.block_on(write_and_switch(&db, 100));
    let (mut archiving, mut base) = Backups::configs(
        &settings,
        primary.superuser_client(&primary_pg).unwrap(),
        quiet.clone(),
    )
    .expect("the configs");
    archiving.poll = Duration::from_millis(50);
    base.poll = Duration::from_millis(50);
    base.wal_wait = Duration::from_secs(120);
    let primary_backups =
        Backups::start(store.clone(), archiving, base).expect("the primary's backups");

    // The clone: over TLS from the primary, with the slot.
    let host = if ip.is_ipv6() {
        format!("[{ip}]")
    } else {
        ip.to_string()
    };
    let stream = StreamingStandby {
        primary: format!("{host}:{port}"),
        name: "test".to_string(),
        tls_ca_file: ca.clone(),
        password: secret.to_string(),
    };
    let mut standby_pg = primary_pg.clone();
    standby_pg.dir = dir.join("standby");
    standby_pg.port = 0;
    standby_pg.streaming = None;
    standby_pg.streaming_standby = Some(stream.clone());
    let mut cloning = CloneConfig::new(standby_pg.clone(), "app", vec![key.clone()]);
    cloning.log = quiet.clone();
    let cloned = clone_from_primary_standby(&cloning, &stream)
        .expect("the clone")
        .expect("an empty dir is cloned");
    assert!(cloned.render().contains("over TLS"), "{}", cloned.render());
    assert_eq!(cloned.slot, "brocanth_test");
    assert!(!standby_pg.dir.join(PASSFILE).exists(), "no secret left");

    let lines: Arc<Mutex<Vec<String>>> = Arc::default();
    let keeper_log: brocanth_db::embedded::replication::KeeperLog = Arc::new({
        let lines = lines.clone();
        move |line: &str| lines.lock().unwrap().push(line.to_string())
    });
    let start_standby = || {
        let standby = EmbeddedPostgres::start(&standby_pg).expect("the standby starts");
        let mut following = StandbyConfig::new(&standby_pg.dir, "app", vec![key.clone()]).unwrap();
        following.poll = Duration::from_millis(200);
        following.log = quiet.clone();
        let follower = Standby::start(store.clone(), following).expect("the prefetch");
        let keeper = SlotKeeper::start(
            &standby_pg.dir,
            stream.clone(),
            Duration::from_secs(1),
            keeper_log.clone(),
        );
        (standby, follower, keeper)
    };

    // It streams: the rows arrive with no segment switch, and the
    // primary's tab reads the slot.
    let (standby, follower, keeper) = start_standby();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(standby_pg.dir.join(PASSFILE))
            .expect("the passfile while it runs")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    let standby_db = runtime.block_on(superuser_with(&standby, "su-password"));
    wait_long("streaming", || {
        runtime.block_on(receiver(&standby_db)) == "streaming"
    });
    runtime.block_on(async {
        brocanth_db::sqlx::query("INSERT INTO kept SELECT generate_series(1, 7)")
            .execute(db.pool())
            .await
            .expect("insert");
    });
    wait_for("the streamed rows", || {
        runtime.block_on(kept(&standby_db)) == 107
    });
    let monitor = primary_backups.monitor();
    let slots = runtime.block_on(monitor.replicas()).expect("the slots");
    assert_eq!(slots.len(), 1, "{slots:?}");
    assert_eq!(slots[0].name, "brocanth_test");
    assert!(slots[0].active, "{slots:?}");

    // db-promote refuses while the primary answers on its address.
    let mut promoting =
        PromoteConfig::new(standby_pg.clone(), "app", vec![key.clone()], Duration::ZERO);
    promoting.log = quiet.clone();
    let error = promote(store.clone(), &promoting)
        .expect_err("the primary answers")
        .to_string();
    assert!(error.contains("the primary still answers"), "{error}");
    assert!(error.contains("--force"), "{error}");

    // Stopped, the standby falls behind past the cap: the slot is lost.
    keeper.stop();
    follower.stop();
    runtime.block_on(standby_db.close());
    standby.stop().expect("the standby stops");
    assert!(
        !standby_pg.dir.join(PASSFILE).exists(),
        "the stop removes it"
    );
    runtime.block_on(async {
        for _ in 0..5 {
            write_and_switch(&db, 100_000).await;
            for _ in 0..4 {
                text(&db, "SELECT pg_switch_wal()::text").await;
                brocanth_db::sqlx::query("INSERT INTO kept VALUES (0)")
                    .execute(db.pool())
                    .await
                    .expect("insert");
            }
        }
        brocanth_db::sqlx::query("CHECKPOINT")
            .execute(db.pool())
            .await
            .expect("a checkpoint");
    });
    let lost = runtime.block_on(monitor.replicas()).expect("the slots");
    assert_eq!(lost[0].wal_status, "lost", "{lost:?}");
    let want = runtime.block_on(kept(&db));

    // The next start reads the gap from the store, the keeper makes the
    // slot again, and the standby streams again.
    let (standby, follower, keeper) = start_standby();
    let standby_db = runtime.block_on(superuser_with(&standby, "su-password"));
    wait_long("the catch-up from the store", || {
        runtime.block_on(kept(&standby_db)) == want
    });
    assert!(follower.status().fetched > 0, "{:?}", follower.status());
    wait_long("streaming again", || {
        runtime.block_on(receiver(&standby_db)) == "streaming"
    });
    let said = lines.lock().unwrap().join("\n");
    assert!(said.contains("made again"), "{said}");
    let again = runtime.block_on(monitor.replicas()).expect("the slots");
    assert!(again[0].active, "{again:?}");
    assert_ne!(again[0].wal_status, "lost", "{again:?}");

    keeper.stop();
    follower.stop();
    runtime.block_on(standby_db.close());
    standby.stop().expect("the standby stops");
    primary_backups.stop();
    runtime.block_on(db.close());
    primary.stop().expect("the primary stops");
}
