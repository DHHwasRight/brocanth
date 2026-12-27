//! The embedded server, started for real: under the feature `embedded`
//! only (`cargo test -p brocanth-db --features embedded --test embedded`).
//!
//! Each test has its own directory under cargo's temporary target
//! directory (`target/tmp`). The test deletes it when it passes, and keeps
//! it when it fails (`ScratchDir`).
//!
//! Each test skips when the archive is not on the machine, unless
//! `BROCANTH_EMBEDDED_TEST=1` lets it download it (`mise run embedded`).
#![cfg(feature = "embedded")]

use brocanth_db::embedded::{
    archive_on_machine, backup, bundled, fetch_archive, restore, EmbeddedConfig, EmbeddedError,
    EmbeddedPostgres, Listen, Mode, ARCHIVE_ENV, POSTGRES_VERSION,
};
use brocanth_db::{Db, DbConfig};
use brocanth_scaffold::testing::ScratchDir;

/// False, with a message, when the test cannot install the server offline
/// and may not download it.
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

#[test]
fn the_pool_opens_on_the_url_and_a_restart_keeps_the_rows() {
    if !can_run("the_pool_opens_on_the_url_and_a_restart_keeps_the_rows") {
        return;
    }
    let dir = temp_dir("embedded-postgres");
    let config = EmbeddedConfig::new(dir.path(), "brocanth_test");
    let runtime = tokio::runtime::Runtime::new().expect("a runtime");

    // Started inside a runtime, as a plugin hook is.
    let server = runtime.block_on(async { EmbeddedPostgres::start(&config) });
    let server = server.expect("the server starts");
    assert!(!server.redacted_url().contains(&password(&dir)));
    runtime.block_on(async {
        let db = Db::connect(&DbConfig::new(server.url()))
            .await
            .expect("the pool connects");
        // The start log stays in English on every locale: the port retry
        // reads it (docs/embedded-postgres-production.md §12).
        let (messages,): (String,) =
            brocanth_db::sqlx::query_as("SELECT current_setting('lc_messages')")
                .fetch_one(db.pool())
                .await
                .expect("lc_messages");
        assert_eq!(messages, "C");
        let mut tx = db.pool().begin().await.expect("a transaction");
        brocanth_db::sqlx::query("CREATE TABLE IF NOT EXISTS kept (n int)")
            .execute(&mut *tx)
            .await
            .expect("create");
        brocanth_db::sqlx::query("INSERT INTO kept VALUES (1)")
            .execute(&mut *tx)
            .await
            .expect("insert");
        tx.commit().await.expect("commit");
        db.close().await;
    });
    server.stop().expect("the server stops");
    assert!(!dir.join("data/postmaster.pid").exists());

    let server = EmbeddedPostgres::start(&config).expect("it starts again");
    let count: i64 = runtime.block_on(async {
        let db = Db::connect(&DbConfig::new(server.url()))
            .await
            .expect("the pool connects again");
        let (count,): (i64,) = brocanth_db::sqlx::query_as("SELECT count(*) FROM kept")
            .fetch_one(db.pool())
            .await
            .expect("count");
        db.close().await;
        count
    });
    assert!(count >= 1, "the row survived the restart");
    // A drop stops it too.
    drop(server);
    assert!(!dir.join("data/postmaster.pid").exists());
}

fn password(dir: &std::path::Path) -> String {
    std::fs::read_to_string(dir.join("password")).expect("the password file")
}

/// The port in a URL: `...@localhost:<port>/<database>`.
fn port(url: &str) -> u16 {
    let after = &url[url.rfind(':').expect("a port") + 1..];
    after[..after.find('/').expect("a database")]
        .parse()
        .expect("a number")
}

/// The test's directory under cargo's temporary target directory: deleted
/// when the test passes, kept and printed when it fails.
fn temp_dir(name: &str) -> ScratchDir {
    ScratchDir::new(std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(name))
}

async fn select_one(url: &str) -> Db {
    let db = Db::connect(&DbConfig::new(url))
        .await
        .expect("the pool connects");
    let (one,): (i32,) = brocanth_db::sqlx::query_as("SELECT 1")
        .fetch_one(db.pool())
        .await
        .expect("a query");
    assert_eq!(one, 1);
    db
}

/// Tests that build an application each, in parallel, on one `dir`: one
/// server, started once, stopped by the last handle and not before.
#[test]
fn concurrent_starts_in_one_process_share_one_server() {
    if !can_run("concurrent_starts_in_one_process_share_one_server") {
        return;
    }
    const N: usize = 8;
    let dir = temp_dir("embedded-concurrent");
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(N));
    let starts: Vec<_> = (0..N)
        .map(|i| {
            let (dir, barrier) = (dir.to_path_buf(), barrier.clone());
            std::thread::spawn(move || {
                // Two databases on one server: each start creates its own.
                let config = EmbeddedConfig::new(&dir, format!("app_{}", i % 2));
                barrier.wait();
                EmbeddedPostgres::start(&config).expect("each start succeeds")
            })
        })
        .collect();
    let mut servers: Vec<EmbeddedPostgres> = starts
        .into_iter()
        .map(|start| start.join().expect("no panic"))
        .collect();
    let first = port(servers[0].url());
    assert!(servers.iter().all(|s| port(s.url()) == first), "one port");

    let runtime = tokio::runtime::Runtime::new().expect("a runtime");
    let mut pools: Vec<Db> = runtime.block_on(async {
        let mut pools = Vec::new();
        for server in &servers {
            pools.push(select_one(server.url()).await);
        }
        pools
    });

    // Shutdown order, as the plugins run it: the pool closes, then the
    // handle is released. Every handle but the last leaves the server up.
    let last_pool = pools.pop().expect("a pool");
    let last_server = servers.pop().expect("a server");
    for (pool, server) in pools.into_iter().zip(servers) {
        runtime.block_on(pool.close());
        server.stop().expect("a release");
    }
    assert!(dir.join("data/postmaster.pid").exists(), "still running");
    runtime.block_on(async {
        brocanth_db::sqlx::query("SELECT 1")
            .execute(last_pool.pool())
            .await
            .expect("the last pool still queries");
        last_pool.close().await;
    });
    last_server.stop().expect("the last release stops it");
    assert!(!dir.join("data/postmaster.pid").exists(), "stopped");
}

/// What the child process does: `join` releases its handle as a test
/// would; `orphan` exits with the server running, as `kill -9` leaves it.
const CHILD_DIR: &str = "BROCANTH_EMBEDDED_CHILD_DIR";
const CHILD_MODE: &str = "BROCANTH_EMBEDDED_CHILD_MODE";

/// The child of the cross-process tests. It does nothing unless the parent
/// set [`CHILD_DIR`].
#[test]
fn child_process_helper() {
    let Some(dir) = std::env::var_os(CHILD_DIR) else {
        return;
    };
    let mode = std::env::var(CHILD_MODE).unwrap_or_default();
    if mode.starts_with("prod") {
        return production_child(std::path::Path::new(&dir), &mode);
    }
    let server = EmbeddedPostgres::start(&EmbeddedConfig::new(dir, "child"))
        .expect("the child starts or joins");
    let runtime = tokio::runtime::Runtime::new().expect("a runtime");
    runtime.block_on(async { select_one(server.url()).await.close().await });
    println!("embedded-port={}", port(server.url()));
    if std::env::var(CHILD_MODE).as_deref() == Ok("orphan") {
        // No destructor runs: the server stays up and the lock goes away.
        std::process::exit(0);
    }
    server.stop().expect("the child releases");
}

/// Runs [`child_process_helper`] in a new process; returns its port.
fn child(dir: &std::path::Path, mode: &str) -> u16 {
    let out = std::process::Command::new(std::env::current_exe().expect("this binary"))
        .args(["--exact", "child_process_helper", "--nocapture"])
        .env(CHILD_DIR, dir)
        .env(CHILD_MODE, mode)
        .output()
        .expect("the child runs");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "the child failed:\n{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    stdout
        .lines()
        .find_map(|line| line.strip_prefix("embedded-port="))
        .expect("the child prints its port")
        .parse()
        .expect("a port")
}

/// A second process (a second terminal, a second test binary) joins the
/// running server and leaves it running when it releases.
#[test]
fn a_second_process_joins_the_running_server() {
    if !can_run("a_second_process_joins_the_running_server") {
        return;
    }
    let dir = temp_dir("embedded-two-processes");
    let server = EmbeddedPostgres::start(&EmbeddedConfig::new(dir.path(), "parent"))
        .expect("the parent starts");
    assert_eq!(child(&dir, "join"), port(server.url()), "same server");
    assert!(dir.join("data/postmaster.pid").exists(), "still running");
    let runtime = tokio::runtime::Runtime::new().expect("a runtime");
    runtime.block_on(async { select_one(server.url()).await.close().await });
    server.stop().expect("the parent stops it");
    assert!(!dir.join("data/postmaster.pid").exists(), "stopped");
}

/// A process that died with the server running (`kill -9`) leaves an
/// orphan and no lock: the next start stops it and starts again.
#[test]
fn a_start_after_a_killed_process_recovers() {
    if !can_run("a_start_after_a_killed_process_recovers") {
        return;
    }
    let dir = temp_dir("embedded-orphan");
    child(&dir, "orphan");
    assert!(dir.join("data/postmaster.pid").exists(), "the orphan runs");
    let server = EmbeddedPostgres::start(&EmbeddedConfig::new(dir.path(), "parent"))
        .expect("the start recovers");
    let runtime = tokio::runtime::Runtime::new().expect("a runtime");
    runtime.block_on(async { select_one(server.url()).await.close().await });
    server.stop().expect("it stops");
    assert!(!dir.join("data/postmaster.pid").exists(), "stopped");
}

// Production mode. Each test runs in a directory of its own. "Fresh"
// removes everything but `server/`, so the binaries are extracted once per
// directory; the offline test removes `server/` too.

/// A production config on `dir`, installed from the archive file, connected
/// as the application role `app`.
fn production(dir: &std::path::Path, archive: Option<std::path::PathBuf>) -> EmbeddedConfig {
    let mut config = EmbeddedConfig::new(dir, "app");
    config.mode = Mode::Production;
    config.archive = archive;
    config.app_role = Some("app".to_string());
    config
}

/// The archive file, downloaded once when the machine has none.
fn archive() -> std::path::PathBuf {
    fetch_archive().unwrap_or_else(|e| panic!("{e}"))
}

/// `dir` with everything but `server/` removed.
fn fresh(name: &str) -> ScratchDir {
    let dir = temp_dir(name);
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            if entry.file_name() != "server" {
                let path = entry.path();
                let _ = std::fs::remove_dir_all(&path).or_else(|_| std::fs::remove_file(&path));
            }
        }
    }
    std::fs::create_dir_all(&dir).expect("the directory");
    dir
}

async fn count(db: &Db) -> i64 {
    let (n,): (i64,) = brocanth_db::sqlx::query_as("SELECT count(*) FROM kept")
        .fetch_one(db.pool())
        .await
        .expect("count");
    n
}

async fn insert_rows(url: &str, n: i32) -> Db {
    let db = select_one(url).await;
    brocanth_db::sqlx::query("CREATE TABLE IF NOT EXISTS kept (n int)")
        .execute(db.pool())
        .await
        .expect("create");
    brocanth_db::sqlx::query("INSERT INTO kept SELECT generate_series(1, $1)")
        .bind(n)
        .execute(db.pool())
        .await
        .expect("insert");
    db
}

/// A fresh directory, no `server/`, the archive file only: the start needs
/// no network and no cache. The pool connects as a role that is not the
/// superuser and owns the database; the server listens on localhost; the
/// secrets are private files.
#[test]
fn production_starts_offline_from_an_archive_file_as_the_application_role() {
    if !can_run("production_starts_offline_from_an_archive_file_as_the_application_role") {
        return;
    }
    let dir = temp_dir("prod-offline");
    let _ = std::fs::remove_dir_all(&dir);
    let server = EmbeddedPostgres::start(&production(&dir, Some(archive())))
        .unwrap_or_else(|e| panic!("{e}"));
    assert!(
        server.url().starts_with("postgresql://app:"),
        "{}",
        server.redacted_url()
    );
    let runtime = tokio::runtime::Runtime::new().expect("a runtime");
    runtime.block_on(async {
        let db = insert_rows(server.url(), 3).await;
        let (superuser, bypass, owner, listen): (bool, bool, String, String) =
            brocanth_db::sqlx::query_as(
                "SELECT r.rolsuper, r.rolbypassrls, \
                 pg_get_userbyid(d.datdba)::text, current_setting('listen_addresses') \
                 FROM pg_roles r, pg_database d \
                 WHERE r.rolname = current_user AND d.datname = current_database()",
            )
            .fetch_one(db.pool())
            .await
            .expect("the role");
        assert!(
            !superuser && !bypass,
            "the application role is not privileged"
        );
        assert_eq!(owner, "app", "the role owns the database");
        assert_eq!(listen, "localhost");
        db.close().await;
    });
    #[cfg(unix)]
    for file in ["password", "app_password"] {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.join(file))
            .expect(file)
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "{file}: {mode:o}");
    }
    let hba = std::fs::read_to_string(dir.join("data/pg_hba.conf")).expect("pg_hba.conf");
    assert!(
        hba.contains("scram-sha-256")
            && !hba
                .lines()
                .any(|l| !l.starts_with('#') && l.trim_end().ends_with(" password")),
        "{hba}"
    );
    server.stop().expect("it stops");

    // Installed now: a start with no archive at all reads none.
    let server = EmbeddedPostgres::start(&production(&dir, None)).unwrap_or_else(|e| panic!("{e}"));
    server.stop().expect("it stops");
}

/// With no archive bundled, named or installed, production refuses to
/// start rather than download, and says how to give it one. With the
/// archive bundled (`BROCANTH_POSTGRES_BUNDLE` at build time), the same
/// start succeeds from the bytes in the binary.
#[test]
fn production_never_downloads() {
    if std::env::var_os(ARCHIVE_ENV).is_some() {
        eprintln!("production_never_downloads: skipped, {ARCHIVE_ENV} is set");
        return;
    }
    let dir = temp_dir("prod-no-archive");
    let _ = std::fs::remove_dir_all(&dir);
    let started = EmbeddedPostgres::start(&production(&dir, None));
    if bundled() {
        let server = started.unwrap_or_else(|e| panic!("bundled: {e}"));
        server.stop().expect("it stops");
        return;
    }
    let text = started.expect_err("no source").to_string();
    assert!(text.contains("never downloads"), "{text}");
    assert!(
        text.contains("help:") && text.contains("--db_embedded.archive="),
        "{text}"
    );
    assert!(
        !dir.join("server").join(POSTGRES_VERSION).exists(),
        "nothing installed"
    );
}

/// An archive that does not match the pin is refused before extraction.
#[test]
fn production_refuses_a_tampered_archive() {
    let dir = temp_dir("prod-tampered");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("the directory");
    let tampered = dir.join("tampered.tar.gz");
    let mut bytes = match brocanth_db::embedded::local_archive() {
        Some(file) => std::fs::read(file).expect("the archive"),
        None => b"not the release archive".to_vec(),
    };
    let last = bytes.len() - 1;
    bytes[last] ^= 0xff;
    std::fs::write(&tampered, &bytes).expect("written");
    let refused = EmbeddedPostgres::start(&production(&dir, Some(tampered)));
    if bundled() {
        // The bundled archive comes first, and it matches.
        refused.expect("bundled").stop().expect("it stops");
        return;
    }
    let text = refused.expect_err("tampered").to_string();
    assert!(
        text.contains("SHA-256") && text.contains("nothing was extracted"),
        "{text}"
    );
    assert!(
        !dir.join("server").join(POSTGRES_VERSION).exists(),
        "nothing installed"
    );
}

/// A data directory of another major version is refused at start, with the
/// steps, before anything is installed or started.
#[test]
fn production_refuses_a_cluster_of_another_major_version() {
    let dir = fresh("prod-major");
    std::fs::create_dir_all(dir.join("data")).expect("data");
    std::fs::write(dir.join("data/PG_VERSION"), "17\n").expect("written");
    std::fs::write(dir.join("data/postgresql.conf"), "").expect("written");
    let refused = EmbeddedPostgres::start(&production(&dir, None)).expect_err("17");
    assert!(matches!(refused, EmbeddedError::Config { .. }), "{refused}");
    let text = refused.to_string();
    assert!(
        text.contains("Postgres 17 cluster") && text.contains("help:"),
        "{text}"
    );
}

/// One process owns a production server: a second start in the same
/// process, and a second process, are refused with a help line.
#[test]
fn production_refuses_a_second_owner() {
    if !can_run("production_refuses_a_second_owner") {
        return;
    }
    let dir = fresh("prod-owner");
    let config = production(&dir, Some(archive()));
    let server = EmbeddedPostgres::start(&config).unwrap_or_else(|e| panic!("{e}"));
    let again = EmbeddedPostgres::start(&config).expect_err("a second start");
    assert!(again.to_string().contains("one process owns it"), "{again}");
    let out = child_output(&dir, "prod-second");
    assert!(out.contains("refused=") && out.contains("help:"), "{out}");
    let runtime = tokio::runtime::Runtime::new().expect("a runtime");
    runtime.block_on(async { select_one(server.url()).await.close().await });
    server.stop().expect("it stops");
}

/// What a production child does: `prod-second` tries to start and prints
/// the refusal; `prod-kill` starts, writes rows and waits to be killed.
fn production_child(dir: &std::path::Path, mode: &str) {
    let archive = std::env::var_os("BROCANTH_EMBEDDED_CHILD_ARCHIVE").map(Into::into);
    let mut config = production(dir, archive);
    match mode {
        "prod-settings" => {
            config.server.shared_buffers = Some("32MB".to_string());
            config.server.max_connections = Some(30);
            config.server.work_mem = Some("8MB".to_string());
            config.server.log_rotation_size = Some("1MB".to_string());
            config.server.other = vec![
                "effective_cache_size = 256MB".to_string(),
                "log_line_prefix = '%m [%p] '".to_string(),
            ];
            let server = EmbeddedPostgres::start(&config).unwrap_or_else(|e| panic!("{e}"));
            let runtime = tokio::runtime::Runtime::new().expect("a runtime");
            let line = runtime.block_on(async {
                let db = select_one(server.url()).await;
                let mut values = Vec::new();
                for name in [
                    "shared_buffers",
                    "max_connections",
                    "work_mem",
                    "effective_cache_size",
                    "log_line_prefix",
                    "logging_collector",
                    "log_rotation_size",
                ] {
                    let (value,): (String,) =
                        brocanth_db::sqlx::query_as("SELECT current_setting($1)")
                            .bind(name)
                            .fetch_one(db.pool())
                            .await
                            .expect("a setting");
                    values.push(value);
                }
                db.close().await;
                // A rotation, as the superuser, into a file of a later
                // second; then a line the follower must take from it.
                tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
                let password = std::fs::read_to_string(dir.join("password")).expect("password");
                let admin = format!(
                    "postgresql://postgres:{}@localhost:{}/postgres",
                    password.trim(),
                    server.port()
                );
                let admin = select_one(&admin).await;
                brocanth_db::sqlx::query("SELECT pg_rotate_logfile()")
                    .execute(admin.pool())
                    .await
                    .expect("a rotation");
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                brocanth_db::sqlx::raw_sql(brocanth_db::sqlx::AssertSqlSafe(
                    "DO $$ BEGIN RAISE LOG 'after-rotation-marker'; END $$",
                ))
                .execute(admin.pool())
                .await
                .expect("a log line");
                admin.close().await;
                values.join("|")
            });
            println!("settings={line}");
            server.stop().expect("it stops");
        }
        "prod-second" => match EmbeddedPostgres::start(&config) {
            Ok(_) => println!("started"),
            Err(e) => println!("refused={}", e.to_string().replace('\n', " ")),
        },
        "prod-kill" => {
            let server = EmbeddedPostgres::start(&config).expect("the child starts");
            let runtime = tokio::runtime::Runtime::new().expect("a runtime");
            runtime.block_on(async {
                let db = insert_rows(server.url(), 5).await;
                db.close().await;
            });
            println!("ready");
            use std::io::Write;
            std::io::stdout().flush().expect("flushed");
            loop {
                std::thread::sleep(std::time::Duration::from_secs(60));
            }
        }
        _ => panic!("unknown mode {mode}"),
    }
}

fn child_command(dir: &std::path::Path, mode: &str) -> std::process::Command {
    let mut command = std::process::Command::new(std::env::current_exe().expect("this binary"));
    command
        .args(["--exact", "child_process_helper", "--nocapture"])
        .env(CHILD_DIR, dir)
        .env(CHILD_MODE, mode)
        .env("BROCANTH_EMBEDDED_CHILD_ARCHIVE", archive());
    command
}

fn child_output(dir: &std::path::Path, mode: &str) -> String {
    let out = child_command(dir, mode).output().expect("the child runs");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// SIGKILL of the owning process, then of the postmaster itself: the next
/// start recovers (orphan logic, then Postgres's WAL replay) and the
/// committed rows are there.
#[cfg(unix)]
#[test]
fn production_survives_sigkill_with_rows_intact() {
    use std::io::BufRead;
    if !can_run("production_survives_sigkill_with_rows_intact") {
        return;
    }
    let dir = fresh("prod-kill");
    let mut child = child_command(&dir, "prod-kill")
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("the child runs");
    let stdout = child.stdout.take().expect("stdout");
    let ready = std::io::BufReader::new(stdout)
        .lines()
        .map_while(Result::ok)
        .any(|line| line == "ready");
    assert!(ready, "the child wrote its rows");
    child.kill().expect("SIGKILL");
    child.wait().expect("reaped");
    let pid = std::fs::read_to_string(dir.join("data/postmaster.pid")).expect("the orphan runs");
    let pid = pid.lines().next().expect("a pid").trim().to_string();
    let killed = std::process::Command::new("kill")
        .args(["-KILL", &pid])
        .status()
        .expect("kill");
    assert!(killed.success(), "the postmaster is killed");
    std::thread::sleep(std::time::Duration::from_millis(500));

    let server = EmbeddedPostgres::start(&production(&dir, Some(archive())))
        .unwrap_or_else(|e| panic!("the start recovers: {e}"));
    let runtime = tokio::runtime::Runtime::new().expect("a runtime");
    let n = runtime.block_on(async {
        let db = select_one(server.url()).await;
        let n = count(&db).await;
        db.close().await;
        n
    });
    assert_eq!(n, 5, "the committed rows survived");
    server.stop().expect("it stops");
}

/// A backup taken while the server runs, rows deleted, the server stopped,
/// the restore run: the rows are back, owned by the application role.
#[test]
fn production_backup_and_restore_round_trip() {
    if !can_run("production_backup_and_restore_round_trip") {
        return;
    }
    let dir = fresh("prod-backup");
    let config = production(&dir, Some(archive()));
    let file = dir.join("app.dump");
    let server = EmbeddedPostgres::start(&config).unwrap_or_else(|e| panic!("{e}"));
    let runtime = tokio::runtime::Runtime::new().expect("a runtime");
    let db = runtime.block_on(insert_rows(server.url(), 4));
    backup(&config, &file).unwrap_or_else(|e| panic!("the backup: {e}"));
    assert!(file.is_file() && !file.with_extension("partial").exists());
    runtime.block_on(async {
        brocanth_db::sqlx::query("DELETE FROM kept")
            .execute(db.pool())
            .await
            .expect("delete");
        assert_eq!(count(&db).await, 0);
    });
    let refused = restore(&config, &file).expect_err("the server runs");
    assert!(
        refused.to_string().contains("stop the application"),
        "{refused}"
    );
    runtime.block_on(db.close());
    server.stop().expect("it stops");

    restore(&config, &file).unwrap_or_else(|e| panic!("the restore: {e}"));
    let server = EmbeddedPostgres::start(&config).unwrap_or_else(|e| panic!("{e}"));
    runtime.block_on(async {
        let db = select_one(server.url()).await;
        assert_eq!(count(&db).await, 4, "the rows are back");
        let (owner,): (String,) = brocanth_db::sqlx::query_as(
            "SELECT tableowner::text FROM pg_tables WHERE tablename = 'kept'",
        )
        .fetch_one(db.pool())
        .await
        .expect("the owner");
        assert_eq!(owner, "app");
        db.close().await;
    });
    server.stop().expect("it stops");
    // With the server stopped, the backup starts it for the dump.
    backup(&config, &dir.join("again.dump")).unwrap_or_else(|e| panic!("{e}"));
    assert!(!dir.join("data/postmaster.pid").exists(), "stopped again");
}

/// `listen = "socket"` with the superuser password read from a file, as
/// `--db_embedded.superuser_password_file` reads it: no TCP port is open,
/// the pool, the readiness query, the backup and the restore go through
/// the socket, and no `password` file is written. A later start without the
/// password, or with another one, is refused.
#[cfg(unix)]
#[test]
fn production_listens_on_a_socket_only_with_the_superuser_password_from_a_file() {
    if !can_run("production_listens_on_a_socket_only_with_the_superuser_password_from_a_file") {
        return;
    }
    let dir = fresh("prod-socket");
    // Short: the path under the target directory may pass the limit.
    let socket = std::path::PathBuf::from(format!("/tmp/brocanth-sock-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&socket);
    let secret = dir.join("superuser.secret");
    std::fs::write(&secret, "s3cr@t/with:chars%\n").expect("written");
    let from_file = std::fs::read_to_string(&secret).expect("the secret");
    let mut config = production(&dir, Some(archive()));
    config.listen = Listen::Socket;
    config.socket_dir = Some(socket.clone());
    config.superuser_password = Some(from_file.trim_end_matches(['\n', '\r']).to_string());

    let server = EmbeddedPostgres::start(&config).unwrap_or_else(|e| panic!("{e}"));
    assert!(
        server.url().contains("?host=%2Ftmp%2Fbrocanth-sock-"),
        "{}",
        server.redacted_url()
    );
    assert!(
        std::net::TcpStream::connect(("127.0.0.1", server.port())).is_err(),
        "no TCP port is open"
    );
    assert!(!dir.join("password").exists() && !dir.join("password.initdb").exists());
    let runtime = tokio::runtime::Runtime::new().expect("a runtime");
    let db = runtime.block_on(async {
        let db = insert_rows(server.url(), 5).await;
        let (listen, addr): (String, Option<String>) = brocanth_db::sqlx::query_as(
            "SELECT current_setting('listen_addresses'), inet_server_addr()::text",
        )
        .fetch_one(db.pool())
        .await
        .expect("the settings");
        assert_eq!(listen, "", "no TCP listener");
        assert_eq!(addr, None, "the pool is on the socket");
        // `/readyz` runs `Db::ping`.
        db.ping().await.expect("the readiness check");
        db
    });
    let file = dir.join("socket.dump");
    backup(&config, &file).unwrap_or_else(|e| panic!("the backup: {e}"));
    runtime.block_on(async {
        brocanth_db::sqlx::query("DELETE FROM kept")
            .execute(db.pool())
            .await
            .expect("delete");
        db.close().await;
    });
    server.stop().expect("it stops");
    restore(&config, &file).unwrap_or_else(|e| panic!("the restore: {e}"));

    let mut without = config.clone();
    without.superuser_password = None;
    let text = EmbeddedPostgres::start(&without)
        .expect_err("no password")
        .to_string();
    assert!(text.contains("superuser_password_file"), "{text}");
    assert!(!dir.join("password").exists(), "no new password was made");

    let mut wrong = config.clone();
    wrong.superuser_password = Some("another".to_string());
    let text = EmbeddedPostgres::start(&wrong)
        .expect_err("another password")
        .to_string();
    assert!(text.contains("superuser_password"), "{text}");

    let server = EmbeddedPostgres::start(&config).unwrap_or_else(|e| panic!("{e}"));
    runtime.block_on(async {
        let db = select_one(server.url()).await;
        assert_eq!(count(&db).await, 5, "the rows are back");
        db.close().await;
    });
    server.stop().expect("it stops");
    let _ = std::fs::remove_dir_all(&socket);
}

/// The superuser password of an existing cluster changes on the next start
/// when the old one is given as `superuser_password_previous`, or when the
/// generated `<dir>/password` holds it. A restart with the new one alone
/// works. With the old one lost, the start is refused and the `help:` line
/// names the single-user recovery, which works. No password reaches the
/// server's log.
#[cfg(unix)]
#[test]
fn production_changes_the_superuser_password_of_an_existing_cluster() {
    if !can_run("production_changes_the_superuser_password_of_an_existing_cluster") {
        return;
    }
    let dir = fresh("prod-rotate");
    let runtime = tokio::runtime::Runtime::new().expect("a runtime");
    let started = |config: &EmbeddedConfig| {
        let server = EmbeddedPostgres::start(config).unwrap_or_else(|e| panic!("{e}"));
        runtime.block_on(async { select_one(server.url()).await.close().await });
        server.stop().expect("it stops");
    };

    // Generated first: the given one replaces it, and the file goes.
    let mut config = production(&dir, Some(archive()));
    started(&config);
    assert!(dir.join("password").is_file());
    config.superuser_password = Some("first-secret".to_string());
    started(&config);
    assert!(!dir.join("password").exists(), "the stale file is removed");
    started(&config);

    // Given to given: refused without the old one, then changed with it.
    let second = "second's \\ secret@%";
    config.superuser_password = Some(second.to_string());
    let text = EmbeddedPostgres::start(&config)
        .expect_err("the old one is not given")
        .to_string();
    assert!(text.contains("superuser_password_previous_file"), "{text}");
    config.superuser_password_previous = Some("first-secret".to_string());
    started(&config);
    started(&config);
    config.superuser_password_previous = None;
    started(&config);
    backup(&config, &dir.join("rotated.dump")).unwrap_or_else(|e| panic!("{e}"));

    // Lost: neither the given nor the previous one is the cluster's.
    config.superuser_password = Some("third-secret".to_string());
    config.superuser_password_previous = Some("not-the-old-one".to_string());
    let text = EmbeddedPostgres::start(&config)
        .expect_err("lost")
        .to_string();
    assert!(
        text.contains("help:") && text.contains("--single"),
        "{text}"
    );
    // The recovery the help line names, with the server stopped.
    let postgres = dir
        .join("server")
        .join(POSTGRES_VERSION)
        .join("bin/postgres");
    let mut single = std::process::Command::new(postgres)
        .arg("--single")
        .arg("-D")
        .arg(dir.join("data"))
        .arg("postgres")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .spawn()
        .expect("single-user mode");
    {
        use std::io::Write;
        let mut stdin = single.stdin.take().expect("stdin");
        stdin
            .write_all(b"ALTER ROLE postgres PASSWORD 'third-secret';\n")
            .expect("written");
    }
    assert!(single.wait().expect("it ends").success());
    config.superuser_password_previous = None;
    started(&config);

    let log = std::fs::read_to_string(dir.join("data/start.log")).expect("the log");
    for secret in ["first-secret", second, "third-secret", "not-the-old-one"] {
        assert!(!log.contains(secret), "the server log holds a password");
    }
}

/// The application role's password from a secret store: given, the start
/// sets it on the role and keeps no `<dir>/app_password`; changed, the next
/// start sets the new one; unset, the start generates the file again.
#[test]
fn production_takes_the_application_password_from_a_secret_store() {
    if !can_run("production_takes_the_application_password_from_a_secret_store") {
        return;
    }
    let dir = fresh("prod-app-password");
    let runtime = tokio::runtime::Runtime::new().expect("a runtime");
    let url_of = |config: &EmbeddedConfig| {
        let server = EmbeddedPostgres::start(config).unwrap_or_else(|e| panic!("{e}"));
        let url = server.url().to_string();
        runtime.block_on(async { select_one(&url).await.close().await });
        server.stop().expect("it stops");
        url
    };
    let mut config = production(&dir, Some(archive()));
    url_of(&config);
    assert!(dir.join("app_password").is_file(), "generated");

    let first = "app's p@ss/w:rd%";
    config.app_password = Some(first.to_string());
    let url = url_of(&config);
    assert!(url.starts_with("postgresql://app:app%27s%20p%40ss%2Fw%3Ard%25@"));
    assert!(!dir.join("app_password").exists(), "no copy on the volume");

    config.app_password = Some("rotated-app-secret".to_string());
    assert!(url_of(&config).starts_with("postgresql://app:rotated-app-secret@"));

    config.app_password = None;
    let url = url_of(&config);
    let generated = std::fs::read_to_string(dir.join("app_password")).expect("generated again");
    assert!(url.contains(generated.trim()));

    config.app_password = Some("two\nlines".to_string());
    let text = EmbeddedPostgres::start(&config)
        .expect_err("a line break")
        .to_string();
    assert!(
        text.contains("`app_password`") && text.contains("help:"),
        "{text}"
    );

    let log = std::fs::read_to_string(dir.join("data/start.log")).expect("the log");
    assert!(!log.contains(first) && !log.contains("rotated-app-secret"));
}

/// With no server setting, every Postgres default stays. With the typed
/// settings, a free-form one and log rotation, the server runs with them,
/// the collector writes `data/log/`, and production still copies each line
/// of the server log to stderr.
#[test]
fn production_passes_server_settings_and_rotates_its_log() {
    if !can_run("production_passes_server_settings_and_rotates_its_log") {
        return;
    }
    let dir = fresh("prod-settings");
    let server = EmbeddedPostgres::start(&production(&dir, Some(archive())))
        .unwrap_or_else(|e| panic!("{e}"));
    let runtime = tokio::runtime::Runtime::new().expect("a runtime");
    runtime.block_on(async {
        let db = select_one(server.url()).await;
        let (buffers, collector): (String, String) = brocanth_db::sqlx::query_as(
            "SELECT current_setting('shared_buffers'), current_setting('logging_collector')",
        )
        .fetch_one(db.pool())
        .await
        .expect("the settings");
        assert_eq!((buffers.as_str(), collector.as_str()), ("128MB", "off"));
        db.close().await;
    });
    server.stop().expect("it stops");

    let out = child_command(&dir, "prod-settings")
        .output()
        .expect("the child runs");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}\n{stderr}");
    assert!(
        stdout.contains("settings=32MB|30|8MB|256MB|%m [%p] |on|1MB"),
        "{stdout}"
    );
    assert!(
        stderr
            .lines()
            .any(|l| l.starts_with("postgres: ") && l.contains("ready to accept connections")),
        "the collector's lines reach stderr:\n{stderr}"
    );
    assert!(
        stderr
            .lines()
            .any(|l| l.starts_with("postgres: ") && l.contains("after-rotation-marker")),
        "the follower takes the file after a rotation:\n{stderr}"
    );
    let files = std::fs::read_dir(dir.join("data/log"))
        .expect("the collector's directory")
        .count();
    assert!(files >= 2, "a file per rotation");
}

/// A socket path over the system's limit is refused at start, before
/// anything is installed, with a `help:` line.
#[cfg(unix)]
#[test]
fn a_socket_path_over_the_limit_is_refused_at_start() {
    let dir = fresh("prod-socket-long");
    let mut config = production(&dir, None);
    config.listen = Listen::Socket;
    config.socket_dir = Some(dir.join("d".repeat(110)));
    let text = EmbeddedPostgres::start(&config)
        .expect_err("too long")
        .to_string();
    assert!(text.contains("help: set `socket_dir`"), "{text}");
    assert!(!dir.join("server").join(POSTGRES_VERSION).exists());
}

// The major upgrade from the previous major (docs/embedded-postgres-operations.md
// §5, §8.6): real archives of both majors, the previous one checked against
// its pin before use.

/// The previous release's binaries, under `dir/server/<version>/`, with
/// the system's `tar`: the cluster an older brocanth made.
fn install_previous(dir: &std::path::Path) -> std::path::PathBuf {
    use brocanth_db::embedded::{fetch_previous_archive, PREVIOUS_VERSION};
    let archive = fetch_previous_archive().unwrap_or_else(|e| panic!("{e}"));
    let target = dir.join("server").join(PREVIOUS_VERSION);
    std::fs::create_dir_all(&target).expect("the directory");
    run(std::process::Command::new("tar")
        .arg("xzf")
        .arg(&archive)
        .arg("-C")
        .arg(&target)
        .arg("--strip-components=1"));
    target.join("bin")
}

/// Runs `command` and returns its stdout; a failure fails the test.
fn run(command: &mut std::process::Command) -> String {
    let out = command.output().expect("the command runs");
    assert!(
        out.status.success(),
        "{:?}: {}\n{}",
        command,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// A server of `bin` on `dir/data`, on a socket in a short private
/// directory, started and stopped by `pg_ctl` (its own session).
struct OldServer {
    bin: std::path::PathBuf,
    data: std::path::PathBuf,
    socket: std::path::PathBuf,
    password: String,
}

impl OldServer {
    fn start(bin: &std::path::Path, dir: &std::path::Path) -> Self {
        let socket =
            std::path::PathBuf::from(format!("/tmp/brocanth-up-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&socket);
        std::fs::create_dir(&socket).expect("the socket directory");
        let server = Self {
            bin: bin.to_path_buf(),
            data: dir.join("data"),
            socket,
            password: password(dir),
        };
        run(std::process::Command::new(server.bin.join("pg_ctl"))
            .arg("-D")
            .arg(&server.data)
            .arg("-l")
            .arg(dir.join("old-server.log"))
            .arg("-o")
            .arg(format!(
                "-c listen_addresses= -c unix_socket_directories={} -c port=5432",
                server.socket.display()
            ))
            .args(["-w", "start"]));
        server
    }

    fn psql(&self, database: &str, sql: &str) -> String {
        run(std::process::Command::new(self.bin.join("psql"))
            .env("PGPASSWORD", &self.password)
            .args(["-X", "-A", "-t", "-q", "-v", "ON_ERROR_STOP=1", "-h"])
            .arg(&self.socket)
            .args(["-p", "5432", "-U", "postgres", "-d", database, "-c", sql]))
        .trim()
        .to_string()
    }
}

impl Drop for OldServer {
    fn drop(&mut self) {
        let _ = std::process::Command::new(self.bin.join("pg_ctl"))
            .arg("-D")
            .arg(&self.data)
            .args(["-m", "fast", "-w", "stop"])
            .output();
        let _ = std::fs::remove_dir_all(&self.socket);
    }
}

fn pg_version(dir: &std::path::Path) -> String {
    std::fs::read_to_string(dir.join("data/PG_VERSION"))
        .expect("PG_VERSION")
        .trim()
        .to_string()
}

/// The rows of `kept`, through the production server's pool, with
/// `pg_trgm` working.
fn rows_on_the_new_server(config: &EmbeddedConfig) -> i64 {
    let server = EmbeddedPostgres::start(config).unwrap_or_else(|e| panic!("{e}"));
    let runtime = tokio::runtime::Runtime::new().expect("a runtime");
    let n = runtime.block_on(async {
        let db = select_one(server.url()).await;
        let (similar,): (f32,) = brocanth_db::sqlx::query_as("SELECT similarity('kept', 'kept')")
            .fetch_one(db.pool())
            .await
            .expect("pg_trgm works on the new server");
        assert!((similar - 1.0).abs() < f32::EPSILON);
        let n = count(&db).await;
        db.close().await;
        n
    });
    server.stop().expect("the server stops");
    n
}

/// From a Postgres 17 cluster with rows and `pg_trgm`: a failed check
/// changes nothing; `--check` passes; the upgrade installs the old binaries
/// from the pinned archive, backs up, clones or copies, swaps, and keeps
/// the old spool; the new server serves the rows and runs the statistics
/// pass; `--rollback` leaves the old cluster usable; `upgrade = "on-start"`
/// upgrades at start; a link upgrade refuses a rollback, and `--forget-old`
/// deletes the old cluster and binaries.
#[cfg(unix)]
#[test]
fn production_upgrades_a_cluster_of_the_previous_major() {
    use brocanth_db::embedded::upgrade::{forget_old, rollback, upgrade, UpgradeOptions};
    use brocanth_db::embedded::{
        fetch_previous_archive, previous_archive_on_machine, UpgradeMode, UpgradeTrigger,
        PREVIOUS_VERSION,
    };
    let test = "production_upgrades_a_cluster_of_the_previous_major";
    if !can_run(test) {
        return;
    }
    if !previous_archive_on_machine() && std::env::var_os("BROCANTH_EMBEDDED_TEST").is_none() {
        eprintln!(
            "{test}: skipped, no {PREVIOUS_VERSION} archive in the cache\n\
             help: set BROCANTH_EMBEDDED_TEST=1 to download it once (`mise run embedded`)"
        );
        return;
    }
    let dir = temp_dir("prod-upgrade");
    if let Ok(entries) = std::fs::read_dir(&*dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let _ = std::fs::remove_dir_all(&path).or_else(|_| std::fs::remove_file(&path));
        }
    }
    std::fs::create_dir_all(&*dir).expect("the directory");
    let config = production(&dir, Some(archive()));

    // The cluster an older brocanth made: initdb's arguments of
    // postgresql_embedded, scram in pg_hba.conf, a generated password.
    let old_bin = install_previous(&dir);
    std::fs::write(dir.join("password"), "old-cluster-password").expect("written");
    run(std::process::Command::new(old_bin.join("initdb"))
        .arg("-D")
        .arg(dir.join("data"))
        .args(["-U", "postgres", "--auth=password", "-E", "UTF8"])
        .arg(format!("--pwfile={}", dir.join("password").display())));
    std::fs::write(
        dir.join("data/pg_hba.conf"),
        "local all all scram-sha-256\nhost all all 127.0.0.1/32 scram-sha-256\n\
         host all all ::1/128 scram-sha-256\n",
    )
    .expect("written");
    {
        let old = OldServer::start(&old_bin, &dir);
        // The application role, as a start of the old binary made it.
        old.psql("postgres", "CREATE ROLE app LOGIN");
        old.psql("postgres", "CREATE DATABASE app OWNER app");
        old.psql(
            "app",
            "CREATE EXTENSION pg_trgm; CREATE TABLE kept (n int); \
             INSERT INTO kept SELECT generate_series(1, 100); \
             ALTER TABLE kept OWNER TO app; CREATE TABLE refused (p regproc)",
        );
    }
    assert_eq!(pg_version(&dir), "17");
    let refused = EmbeddedPostgres::start(&config)
        .expect_err("an older major")
        .to_string();
    assert!(refused.contains("db-upgrade"), "{refused}");

    // A check that fails (a `regproc` column) changes nothing.
    let check = UpgradeOptions {
        check_only: true,
        ..UpgradeOptions::default()
    };
    let failed = upgrade(&config, &check).expect_err("regproc").to_string();
    assert!(failed.contains("reg"), "{failed}");
    assert!(failed.contains("nothing changed"), "{failed}");
    assert_eq!(pg_version(&dir), "17");
    assert!(!dir.join("data.next").exists());
    assert!(!dir.join("upgrade.json").exists());
    assert!(!dir.join("pre-upgrade-17.dump").exists());
    OldServer::start(&old_bin, &dir).psql("app", "DROP TABLE refused");

    // The check alone.
    let checked = upgrade(&config, &check).unwrap_or_else(|e| panic!("{e}"));
    assert!(checked.check_only);
    assert!(checked.render().contains("nothing changed"));
    assert_eq!(pg_version(&dir), "17");
    assert!(!dir.join("data.next").exists());

    // The upgrade, with the old binaries from the pinned archive, and a
    // spool file the store does not have yet.
    std::fs::remove_dir_all(dir.join("server").join(PREVIOUS_VERSION)).expect("removed");
    std::fs::create_dir_all(dir.join("wal-spool")).expect("spool");
    std::fs::write(dir.join("wal-spool/000000010000000000000009"), "old wal").expect("written");
    let mut with_archive = config.clone();
    with_archive.upgrade_archive = Some(fetch_previous_archive().expect("the archive"));
    let done = upgrade(&with_archive, &UpgradeOptions::default()).unwrap_or_else(|e| panic!("{e}"));
    eprintln!("{}", done.render());
    assert!(done.mode.keeps_old(), "clone or copy by default");
    assert_eq!(done.old_version, PREVIOUS_VERSION);
    assert_eq!(pg_version(&dir), "18");
    let old_version = std::fs::read_to_string(dir.join("data.pg17/PG_VERSION")).expect("old");
    assert_eq!(old_version.trim(), "17");
    assert!(dir
        .join("wal-spool.pg17/000000010000000000000009")
        .is_file());
    assert!(dir.join("pre-upgrade-17.dump").is_file());
    assert!(!dir.join("data.next").exists());
    assert!(!dir.join("delete_old_cluster.sh").exists());

    // The new server serves the rows; the statistics pass ends and says so.
    let server = EmbeddedPostgres::start(&config).unwrap_or_else(|e| panic!("{e}"));
    let busy = rollback(&config).expect_err("the server runs").to_string();
    assert!(busy.contains("stop the application"), "{busy}");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
    while std::fs::read_to_string(dir.join("upgrade.json"))
        .expect("the record")
        .contains("\"stats_pending\": true")
    {
        assert!(
            std::time::Instant::now() < deadline,
            "the statistics pass ends"
        );
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    server.stop().expect("the server stops");
    assert_eq!(rows_on_the_new_server(&config), 100);

    // The rollback: the old cluster, its spool, and the old binaries work.
    let back = rollback(&config).unwrap_or_else(|e| panic!("{e}"));
    eprintln!("{}", back.render());
    assert_eq!(pg_version(&dir), "17");
    assert!(back.upgraded_aside.join("PG_VERSION").is_file());
    assert!(dir.join("wal-spool/000000010000000000000009").is_file());
    assert!(!dir.join("upgrade.json").exists());
    let old_bin = dir.join("server").join(PREVIOUS_VERSION).join("bin");
    let rows = OldServer::start(&old_bin, &dir).psql("app", "SELECT count(*) FROM kept");
    assert_eq!(rows, "100");

    // `upgrade = "on-start"`: the start upgrades, then serves.
    let mut on_start = config.clone();
    on_start.upgrade = UpgradeTrigger::OnStart;
    assert_eq!(rows_on_the_new_server(&on_start), 100);
    assert_eq!(pg_version(&dir), "18");
    rollback(&config).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(pg_version(&dir), "17");

    // Link mode, typed: no rollback but the backup; --forget-old.
    let link = UpgradeOptions {
        mode: Some(UpgradeMode::Link),
        ..UpgradeOptions::default()
    };
    let linked = upgrade(&config, &link).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(linked.mode, UpgradeMode::Link);
    let refused = rollback(&config).expect_err("link").to_string();
    assert!(refused.contains("pre-upgrade-17.dump"), "{refused}");
    let forgotten = forget_old(&config).unwrap_or_else(|e| panic!("{e}"));
    eprintln!("{}", forgotten.render());
    assert!(!dir.join("data.pg17").exists());
    assert!(!dir.join("server").join(PREVIOUS_VERSION).exists());
    assert!(!dir.join("upgrade.json").exists());
    assert!(dir.join("pre-upgrade-17.dump").is_file());
    assert_eq!(rows_on_the_new_server(&config), 100);
}

/// Starts a server on `data` with `pg_ctl`, which detaches it from this
/// process's group, as `pg_upgrade` does: what a SIGKILL of `db-upgrade`
/// leaves running. Its socket is in `socket`.
fn detached_server(dir: &std::path::Path, data: &std::path::Path, socket: &std::path::Path) {
    let _ = std::fs::remove_dir_all(socket);
    std::fs::create_dir(socket).expect("the socket directory");
    run(
        std::process::Command::new(brocanth_db::embedded::binary(dir, "pg_ctl"))
            .arg("-D")
            .arg(data)
            .arg("-l")
            .arg(dir.join("left-server.log"))
            .arg("-o")
            .arg(format!(
                "-c listen_addresses= -c unix_socket_directories={} -c port=5432",
                socket.display()
            ))
            .args(["-w", "start"]),
    );
    assert!(data.join("postmaster.pid").is_file(), "the server runs");
}

/// The follow-up of phase 6: a `db-upgrade` cut by a SIGKILL while
/// `pg_upgrade` ran can leave a server on `data/` and on `data.next/`.
/// The next `db-upgrade` stops both, by their paths, before it deletes
/// `data.next/`; `--resume` stops one too.
#[test]
fn a_cut_upgrade_leaves_no_server_running() {
    if !can_run("a_cut_upgrade_leaves_no_server_running") {
        return;
    }
    use brocanth_db::embedded::upgrade::{self, UpgradeOptions, DATA_NEXT, UPGRADE_RECORD};
    let dir = fresh("upgrade-cut");
    let mut config = production(&dir, Some(archive()));
    config.superuser_password = Some("su-password".to_string());
    EmbeddedPostgres::start(&config)
        .expect("a cluster")
        .stop()
        .expect("stopped");
    // The two clusters of a cut upgrade, each with a server left on it.
    run(std::process::Command::new("cp")
        .arg("-R")
        .arg(dir.join("data"))
        .arg(dir.join(DATA_NEXT)));
    let sockets = [
        std::path::PathBuf::from(format!("/tmp/brocanth-cut-a-{}", std::process::id())),
        std::path::PathBuf::from(format!("/tmp/brocanth-cut-b-{}", std::process::id())),
    ];
    detached_server(&dir, &dir.join("data"), &sockets[0]);
    detached_server(&dir, &dir.join(DATA_NEXT), &sockets[1]);
    std::fs::write(
        dir.join(UPGRADE_RECORD),
        r#"{"format":1,"state":"upgrading","mode":"clone","old_version":"17.12.0",
            "new_version":"18.7.0","old_data":"data.pg17","spool_aside":null,
            "backup":"/nowhere/pre-upgrade-17.dump","started":"20261227_101500",
            "renames":[],"extensions_pending":true,"stats_pending":true}"#,
    )
    .unwrap();

    // The next db-upgrade: both servers stop, then the cut clone upgrade
    // is cleared; this cluster is no older major, so nothing upgrades.
    let error = upgrade::upgrade(&config, &UpgradeOptions::default())
        .expect_err("nothing older to upgrade")
        .to_string();
    assert!(error.contains("no cluster older"), "{error}");
    assert!(!dir.join("data/postmaster.pid").exists(), "data/ stopped");
    assert!(
        !dir.join(DATA_NEXT).exists(),
        "data.next/ stopped and deleted"
    );
    assert!(!dir.join(UPGRADE_RECORD).exists());
    assert!(dir.join("data/PG_VERSION").is_file(), "data/ stays");

    // --resume stops a server left on data/ too, and says so.
    detached_server(&dir, &dir.join("data"), &sockets[0]);
    let text = upgrade::resume(&config).expect("the left server is stopped");
    assert!(
        text.contains("stopped the server a cut upgrade left"),
        "{text}"
    );
    assert!(!dir.join("data/postmaster.pid").exists(), "data/ stopped");
    // The cluster starts again after it.
    EmbeddedPostgres::start(&config)
        .expect("the cluster starts")
        .stop()
        .expect("stopped");
    for socket in sockets {
        let _ = std::fs::remove_dir_all(socket);
    }
}

// Streaming replication, the primary's side (docs/embedded-postgres-operations.md
// §4.2, §8.6): TLS with a test CA made here, the hba lines, the role, the
// slot and its cap. The standby is a raw server on a second directory: the
// module's standby lives in brocanth-db-backup.

/// The address the primary streams on: 127.0.0.2 where the system has it
/// (Linux), else this host's outbound address (macOS has 127.0.0.1 only).
/// Not a loopback line of `pg_hba.conf`, so only the streaming line lets a
/// standby in. `None`: no such address, and the test skips.
fn streaming_address() -> Option<std::net::IpAddr> {
    let second: std::net::IpAddr = "127.0.0.2".parse().expect("an address");
    if std::net::TcpListener::bind((second, 0)).is_ok() {
        return Some(second);
    }
    // A UDP connect sends nothing: it picks the interface of the route.
    let probe = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    probe.connect("192.0.2.1:9").ok()?;
    let ip = probe.local_addr().ok()?.ip();
    (!ip.is_loopback() && !ip.is_unspecified()).then_some(ip)
}

/// A CA and a certificate for `localhost` and `ip`, signed by it, under
/// `dir`: `ca.crt`, `server.crt`, `server.key` (mode 0600).
fn test_ca(dir: &std::path::Path, ip: std::net::IpAddr) -> [std::path::PathBuf; 3] {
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
    server
        .distinguished_name
        .push(DnType::CommonName, "brocanth streaming test primary");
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

/// A raw standby on `dir/data`, started by `pg_ctl` on a private socket.
struct RawStandby {
    bin: std::path::PathBuf,
    data: std::path::PathBuf,
    socket: std::path::PathBuf,
    password: String,
}

impl RawStandby {
    fn start(dir: &std::path::Path, conninfo: &str, slot: &str, password: &str) -> Self {
        let socket =
            std::path::PathBuf::from(format!("/tmp/brocanth-stream-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&socket);
        std::fs::create_dir(&socket).expect("the socket directory");
        let data = dir.join("data");
        std::fs::write(data.join("standby.signal"), "").expect("standby.signal");
        let standby = Self {
            bin: dir.join("server").join(POSTGRES_VERSION).join("bin"),
            data,
            socket,
            password: password.to_string(),
        };
        run(std::process::Command::new(standby.bin.join("pg_ctl"))
            .arg("-D")
            .arg(&standby.data)
            .arg("-l")
            .arg(dir.join("standby.log"))
            .arg("-o")
            .arg(format!(
                "-c listen_addresses= -c unix_socket_directories={} -c port=5432 \
                 -c hot_standby=on -c primary_slot_name={slot} -c primary_conninfo='{conninfo}'",
                standby.socket.display()
            ))
            .args(["-w", "start"]));
        standby
    }

    fn psql(&self, sql: &str) -> String {
        run(std::process::Command::new(self.bin.join("psql"))
            .env("PGPASSWORD", &self.password)
            .args(["-X", "-A", "-t", "-q", "-v", "ON_ERROR_STOP=1", "-h"])
            .arg(&self.socket)
            .args(["-p", "5432", "-U", "postgres", "-d", "app", "-c", sql]))
        .trim()
        .to_string()
    }

    fn stop(&self) {
        let _ = std::process::Command::new(self.bin.join("pg_ctl"))
            .arg("-D")
            .arg(&self.data)
            .args(["-m", "fast", "-w", "stop"])
            .output();
    }
}

impl Drop for RawStandby {
    fn drop(&mut self) {
        self.stop();
        let _ = std::fs::remove_dir_all(&self.socket);
    }
}

/// Waits up to 60 s for `check`; the failure names `what`.
fn wait_for(what: &str, mut check: impl FnMut() -> bool) {
    let start = std::time::Instant::now();
    while !check() {
        assert!(
            start.elapsed() < std::time::Duration::from_secs(60),
            "timed out: {what}"
        );
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
}

/// A primary with streaming on: a standby clones it over TLS with its
/// certificate checked, streams through its slot, and the primary reads its
/// lag. Plain text, a wrong CA and other roles are refused on the streaming
/// address. A stopped standby past `max_slot_wal_keep_size` loses its slot,
/// and `ensure_slot` makes it again. Without streaming the lines go and the
/// role loses `LOGIN`.
#[test]
fn production_streams_to_a_standby_over_tls() {
    use brocanth_db::embedded::replication::{
        clone_from_primary, ensure_slot, replication_slots, write_passfile, SlotRepair,
    };
    use brocanth_db::embedded::{install_binaries, StreamingPrimary, StreamingStandby};
    let test = "production_streams_to_a_standby_over_tls";
    if !can_run(test) {
        return;
    }
    let Some(ip) = streaming_address() else {
        eprintln!("{test}: skipped, no address but loopback on this host");
        return;
    };
    let dir = fresh("stream-primary");
    let standby_dir = fresh("stream-standby");
    let [ca, cert, key] = test_ca(&dir.join("tls"), ip);
    let port = std::net::TcpListener::bind(("127.0.0.1", 0))
        .and_then(|l| l.local_addr())
        .expect("a free port")
        .port();
    // A `:` and a `\` in the password: the passfile escapes both.
    let secret = r"repl:pa\ss";
    let mut config = production(&dir, Some(archive()));
    config.port = port;
    let mut streaming =
        StreamingPrimary::new(ip.to_string(), vec![ip.to_string()], &cert, &key, secret);
    streaming.max_slot_wal_keep_size = "48MB".to_string();
    config.streaming = Some(streaming);
    let server = EmbeddedPostgres::start(&config).unwrap_or_else(|e| panic!("{e}"));
    let runtime = tokio::runtime::Runtime::new().expect("a runtime");
    let db = runtime.block_on(insert_rows(server.url(), 3));
    let hba = std::fs::read_to_string(dir.join("data/pg_hba.conf")).expect("pg_hba.conf");
    let line = format!("hostssl replication     brocanth_replicator     {ip}/");
    assert!(hba.contains(&line), "{hba}");

    // The standby: binaries, the passfile, a clone over TLS with its slot.
    let standby_config = production(&standby_dir, Some(archive()));
    install_binaries(&standby_config).unwrap_or_else(|e| panic!("{e}"));
    let host = if ip.is_ipv6() {
        format!("[{ip}]")
    } else {
        ip.to_string()
    };
    let standby = StreamingStandby {
        primary: format!("{host}:{port}"),
        name: "test".to_string(),
        tls_ca_file: ca.clone(),
        password: secret.to_string(),
    };
    write_passfile(&standby_dir, secret).unwrap_or_else(|e| panic!("{e}"));
    clone_from_primary(&standby_dir, &standby_dir.join("data"), &standby)
        .unwrap_or_else(|e| panic!("{e}"));
    // A second clone with the same name finds the slot taken.
    let taken = clone_from_primary(&standby_dir, &standby_dir.join("data.second"), &standby)
        .expect_err("the slot exists")
        .to_string();
    assert!(
        taken.contains("give each standby its own `name`"),
        "{taken}"
    );
    let _ = std::fs::remove_dir_all(standby_dir.join("data.second"));

    // Refused on the streaming address: plain text, a wrong CA, the
    // superuser.
    let psql = standby_dir
        .join("server")
        .join(POSTGRES_VERSION)
        .join("bin")
        .join("psql");
    let refused = |conninfo: String| {
        let out = std::process::Command::new(&psql)
            .env("PGPASSWORD", secret)
            .args(["-X", "-A", "-t", "-d", &conninfo, "-c", "IDENTIFY_SYSTEM"])
            .output()
            .expect("psql runs");
        assert!(!out.status.success(), "{conninfo} was let in");
        String::from_utf8_lossy(&out.stderr).into_owned()
    };
    let plain = refused(format!(
        "host={ip} port={port} user=brocanth_replicator sslmode=disable replication=true"
    ));
    assert!(plain.contains("no pg_hba.conf entry"), "{plain}");
    let wrong_ca = refused(format!(
        "host={ip} port={port} user=brocanth_replicator sslmode=verify-full sslrootcert={} \
         replication=true",
        cert.display()
    ));
    assert!(wrong_ca.contains("certificate"), "{wrong_ca}");
    let superuser = refused(format!(
        "host={ip} port={port} user=postgres dbname=app sslmode=verify-full sslrootcert={}",
        ca.display()
    ));
    assert!(superuser.contains("no pg_hba.conf entry"), "{superuser}");

    // It streams: the rows reach it, over TLS, and the primary sees its lag.
    let conninfo = standby.conninfo(&standby_dir).expect("conninfo");
    let raw = RawStandby::start(&standby_dir, &conninfo, "brocanth_test", &password(&dir));
    let client = server.superuser_client(&config).expect("a client");
    runtime.block_on(async {
        brocanth_db::sqlx::query("INSERT INTO kept SELECT generate_series(1, 4)")
            .execute(db.pool())
            .await
            .expect("insert");
    });
    wait_for("the rows on the standby", || {
        raw.psql("SELECT count(*) FROM kept") == "7"
    });
    let slots = replication_slots(&client).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(slots.len(), 1, "{slots:?}");
    assert_eq!(slots[0].name, "brocanth_test");
    assert!(slots[0].active, "{slots:?}");
    assert_eq!(slots[0].client, Some(ip.to_string()));
    wait_for("a lag of zero", || {
        replication_slots(&client).expect("slots")[0].lag_bytes() == Some(0)
    });
    let sql = |database: &str, statement: &str| {
        run(client
            .command("psql")
            .args(["-X", "-A", "-t", "-d", database, "-c", statement]))
        .trim()
        .to_string()
    };
    assert_eq!(
        sql(
            "postgres",
            "SELECT ssl FROM pg_stat_ssl JOIN pg_stat_replication USING (pid)"
        ),
        "t",
        "the walsender runs over TLS"
    );
    assert_eq!(
        ensure_slot(&standby_dir, &standby).unwrap_or_else(|e| panic!("{e}")),
        SlotRepair::Kept
    );

    // The cap: a stopped standby's slot past 48 MB is invalidated at a
    // checkpoint, and `ensure_slot` makes it again.
    raw.stop();
    for _ in 0..5 {
        sql("app", "INSERT INTO kept SELECT generate_series(1, 100000)");
        for _ in 0..4 {
            sql("app", "SELECT pg_switch_wal()");
            sql("app", "INSERT INTO kept VALUES (0)");
        }
    }
    sql("app", "CHECKPOINT");
    let lost = replication_slots(&client).expect("slots");
    assert_eq!(lost[0].wal_status, "lost", "{lost:?}");
    assert_eq!(lost[0].invalidation_reason, "wal_removed", "{lost:?}");
    assert_eq!(lost[0].lag_bytes(), None);
    assert_eq!(
        ensure_slot(&standby_dir, &standby).unwrap_or_else(|e| panic!("{e}")),
        SlotRepair::Recreated
    );
    let again = replication_slots(&client).expect("slots");
    assert_eq!(again[0].wal_status, "reserved", "{again:?}");
    sql("app", "SELECT pg_drop_replication_slot('brocanth_test')");
    assert_eq!(
        ensure_slot(&standby_dir, &standby).unwrap_or_else(|e| panic!("{e}")),
        SlotRepair::Created
    );
    drop(raw);
    runtime.block_on(db.close());
    server.stop().unwrap_or_else(|e| panic!("{e}"));

    // Streaming off: the lines go, and the role loses `LOGIN`.
    config.streaming = None;
    let server = EmbeddedPostgres::start(&config).unwrap_or_else(|e| panic!("{e}"));
    let hba = std::fs::read_to_string(dir.join("data/pg_hba.conf")).expect("pg_hba.conf");
    assert!(!hba.contains("brocanth_replicator"), "{hba}");
    let client = server.superuser_client(&config).expect("a client");
    let login = run(client.command("psql").args([
        "-X",
        "-A",
        "-t",
        "-d",
        "postgres",
        "-c",
        "SELECT rolcanlogin FROM pg_roles WHERE rolname = 'brocanth_replicator'",
    ]));
    assert_eq!(login.trim(), "f");
    server.stop().unwrap_or_else(|e| panic!("{e}"));
}
