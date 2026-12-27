//! `db-promote` (`docs/embedded-postgres-operations.md` §4.3, phase 7):
//! the standby becomes the primary, by hand (E22).
//!
//! It runs beside the standby's serving process, which owns the server, and
//! connects to it as the superuser. Each step reads what it needs and
//! [`promote_step`] says what comes next:
//!
//! 1. Refuse what is no standby, and a standby whose server does not run.
//! 2. Watch the store for `archive_timeout` and 10 s more: a new WAL file
//!    means the old primary still archives, and the promotion is refused
//!    unless `--force` is typed (E84). A store fed by two primaries is the
//!    split brain E22 forbids.
//! 3. Download every file the store holds past the standby, and wait until
//!    the server replayed the newest one: a promotion loses no write the
//!    store holds.
//! 4. `SELECT pg_promote()`. The server takes a new timeline and archives
//!    its history file; the old primary's fence reads it (E23).

use std::sync::Arc;
use std::time::{Duration, Instant};

use brocanth_db::embedded::replication::primary_answers;
use brocanth_db::embedded::{
    cluster_identity, cluster_role, running_client, ClusterRole, EmbeddedConfig, SuperuserClient,
};
use brocanth_storage::Bucket;

use crate::archiver::Log;
use crate::base::on_own_runtime;
use crate::chain::{Lsn, WalName};
use crate::error::BackupError;
use crate::recover::absolute;
use crate::standby::{Prefetch, StandbyConfig};

/// What `db-promote` needs.
#[derive(Clone)]
pub struct PromoteConfig {
    /// The standby's embedded config: its `dir` and its superuser password.
    pub embedded: EmbeddedConfig,
    /// `prefix` under [db_embedded_backup].
    pub prefix: String,
    /// The `age` identities, to decrypt the last files.
    pub identities: Vec<age::x25519::Identity>,
    /// `--force`: promote while the store still gets WAL, with no watch.
    pub force: bool,
    /// How long the store is watched for the old primary: the primary's
    /// `archive_timeout` and 10 s more (70 s with the defaults).
    pub watch: Duration,
    /// The longest the replay may take to reach the end of the store.
    pub catch_up: Duration,
    /// The pace of each look: 1 s.
    pub poll: Duration,
    /// Where progress lines go.
    pub log: Log,
}

impl std::fmt::Debug for PromoteConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PromoteConfig")
            .field("embedded", &self.embedded)
            .field("prefix", &self.prefix)
            .field("identities", &self.identities.len())
            .field("force", &self.force)
            .field("watch", &self.watch)
            .field("catch_up", &self.catch_up)
            .finish_non_exhaustive()
    }
}

impl PromoteConfig {
    /// The defaults, with the primary's `archive_timeout`.
    pub fn new(
        embedded: EmbeddedConfig,
        prefix: impl Into<String>,
        identities: Vec<age::x25519::Identity>,
        archive_timeout: Duration,
    ) -> Self {
        Self {
            embedded,
            prefix: prefix.into(),
            identities,
            force: false,
            watch: archive_timeout + Duration::from_secs(10),
            catch_up: Duration::from_secs(600),
            poll: Duration::from_secs(1),
            log: Arc::new(|line: &str| eprintln!("{line}")),
        }
    }
}

/// What the store says of the old primary, while it is watched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Archiving {
    /// The watch runs.
    Watching,
    /// No new WAL file for the whole watch.
    Quiet,
    /// A new WAL file arrived: the old primary archives.
    Seen,
}

/// What `db-promote` sees at one step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromoteView {
    /// The cluster under `dir`, from the disk.
    pub role: ClusterRole,
    /// Whether a process runs its server.
    pub running: bool,
    /// Whether this run called `pg_promote()` already.
    pub promoted: bool,
    /// The files the store holds that the standby has not downloaded.
    pub missing: usize,
    /// The newest segment the store holds, as a segment number.
    pub newest_stored: Option<u64>,
    /// The segment of the last position the server replayed.
    pub replayed: Option<u64>,
    /// Whether that position stayed the same since the last look.
    pub settled: bool,
    /// The watch for the old primary.
    pub archiving: Archiving,
    /// `--force`.
    pub force: bool,
    /// Whether the catch-up took longer than allowed.
    pub timed_out: bool,
}

/// Why `db-promote` refuses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// `dir` holds no cluster.
    NoCluster,
    /// The cluster takes writes already.
    NotAStandby,
    /// No process runs the standby's server.
    NotRunning,
    /// The old primary still archives to the store.
    PrimaryArchives,
    /// The primary of a streaming standby still answers on its replication
    /// address (§4.3).
    PrimaryAnswers,
    /// The replay did not reach the end of the store in time.
    CatchUpTimeout,
}

/// The next step of `db-promote`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromoteStep {
    /// Stop with this refusal; nothing changed.
    Refuse(Refusal),
    /// Download what the store holds past the standby.
    Fetch,
    /// Look again after [`PromoteConfig::poll`].
    Wait,
    /// Call `pg_promote()`.
    Promote,
    /// The standby is the primary.
    Done,
}

/// The step that follows `view`: a pure function, so each state has one
/// answer.
pub fn promote_step(view: &PromoteView) -> PromoteStep {
    match view.role {
        ClusterRole::Primary if view.promoted => return PromoteStep::Done,
        ClusterRole::Primary => return PromoteStep::Refuse(Refusal::NotAStandby),
        ClusterRole::Empty => return PromoteStep::Refuse(Refusal::NoCluster),
        ClusterRole::Standby => {}
    }
    if !view.running {
        return PromoteStep::Refuse(Refusal::NotRunning);
    }
    if view.promoted {
        // `pg_promote()` returned, and `standby.signal` is not gone yet.
        return PromoteStep::Wait;
    }
    if !view.force && view.archiving == Archiving::Seen {
        return PromoteStep::Refuse(Refusal::PrimaryArchives);
    }
    if view.missing > 0 {
        return PromoteStep::Fetch;
    }
    let caught_up = view.settled
        && match (view.newest_stored, view.replayed) {
            (None, _) => true,
            (Some(newest), Some(replayed)) => replayed >= newest,
            (Some(_), None) => false,
        };
    if !caught_up {
        if view.timed_out {
            return PromoteStep::Refuse(Refusal::CatchUpTimeout);
        }
        return PromoteStep::Wait;
    }
    if !view.force && view.archiving == Archiving::Watching {
        return PromoteStep::Wait;
    }
    PromoteStep::Promote
}

/// What `db-promote` did.
#[derive(Debug, Clone)]
pub struct Promoted {
    /// `<dir>/data`.
    pub data: std::path::PathBuf,
    /// The chain it followed.
    pub chain: String,
    /// The timeline it followed.
    pub timeline_before: u32,
    /// Its own timeline now.
    pub timeline: u32,
    /// The WAL position it promoted at.
    pub lsn: String,
    /// The files it downloaded before the promotion.
    pub fetched: usize,
    /// Whether `--force` skipped the watch.
    pub forced: bool,
    /// The time it took.
    pub took: Duration,
}

impl Promoted {
    /// The text `db-promote` prints.
    pub fn render(&self) -> String {
        let watch = if self.forced {
            "  --force: the store was not watched for the old primary\n"
        } else {
            "  the store got no WAL from another server during the watch\n"
        };
        format!(
            "db-promote: {} takes writes now, on timeline {} (it followed timeline {} of {}) \
             at {}, after {} more WAL file(s), in {:.1} s\n{watch}help: point DNS or the load \
             balancer at this instance: its /readyz turns green, and it takes a base backup of \
             the new timeline at once; set `role = \"primary\"` under [db_embedded_replica]. \
             The old primary fences itself (it stops its database and fails /readyz) when it \
             reads timeline {} in the store; rebuild it as a standby on an empty dir\n",
            self.data.display(),
            self.timeline,
            self.timeline_before,
            self.chain,
            self.lsn,
            self.fetched,
            self.took.as_secs_f64(),
            self.timeline,
        )
    }
}

/// `db-promote`: promotes the standby of `config.embedded.dir`, which its
/// serving process runs, after the watch and the catch-up of the module
/// text. It runs on a runtime of its own.
///
/// # Errors
///
/// [`BackupError`], with a `help:` line, for each [`Refusal`], a store
/// that cannot be read, and a server that refuses the superuser password
/// or the promotion.
pub fn promote(bucket: Arc<dyn Bucket>, config: &PromoteConfig) -> Result<Promoted, BackupError> {
    let config = config.clone();
    on_own_runtime(move |runtime| run_promote(runtime, &*bucket, &config))
}

fn run_promote(
    runtime: &tokio::runtime::Runtime,
    bucket: &dyn Bucket,
    config: &PromoteConfig,
) -> Result<Promoted, BackupError> {
    let began = Instant::now();
    let dir = absolute(&config.embedded.dir)?;
    let role = cluster_role(&dir);
    if role != ClusterRole::Standby {
        return Err(refusal(
            if role == ClusterRole::Empty {
                Refusal::NoCluster
            } else {
                Refusal::NotAStandby
            },
            &dir,
            config,
        ));
    }
    let Some(client) = running_client(&config.embedded)? else {
        return Err(refusal(Refusal::NotRunning, &dir, config));
    };
    // A streaming standby knows its primary's address: a primary that
    // answers there is alive (§4.3). The store watch follows.
    if let Some(stream) = &config.embedded.streaming_standby {
        if !config.force && primary_answers(stream, Duration::from_secs(3)) {
            return Err(refusal(Refusal::PrimaryAnswers, &dir, config));
        }
    }
    let timeline_before = cluster_identity(&dir)?.timeline;
    let mut standby = StandbyConfig::new(&dir, &config.prefix, config.identities.clone())?;
    standby.log = config.log.clone();
    let prefetch = Prefetch {
        bucket,
        config: &standby,
    };
    let mut fetched = 0;
    // The newest segment of the first listing: a newer one during the watch
    // is the old primary's.
    let mut first_newest: Option<Option<String>> = None;
    let mut archiving = if config.force {
        Archiving::Quiet
    } else {
        Archiving::Watching
    };
    let mut last_replayed: Option<Lsn> = None;
    let mut promoted = false;
    (config.log)(&format!(
        "db-promote: following {} on timeline {timeline_before}; {}",
        standby.chain.root(),
        if config.force {
            "--force: no watch for the old primary".to_string()
        } else {
            format!(
                "watching the store {} s for the old primary",
                config.watch.as_secs()
            )
        }
    ));
    loop {
        let mut view = PromoteView {
            role: cluster_role(&dir),
            running: running_client(&config.embedded)?.is_some(),
            promoted,
            missing: 0,
            newest_stored: None,
            replayed: None,
            settled: false,
            archiving,
            force: config.force,
            timed_out: began.elapsed() >= config.catch_up,
        };
        if view.role == ClusterRole::Standby && view.running && !promoted {
            let report = runtime.block_on(prefetch.pass())?;
            fetched += report.fetched.len();
            let newest = report
                .newest_stored
                .as_ref()
                .map(|n| n.as_str().to_string());
            match &first_newest {
                None => first_newest = Some(newest.clone()),
                Some(first) if newest > *first && archiving == Archiving::Watching => {
                    archiving = Archiving::Seen;
                }
                Some(_) => {}
            }
            if archiving == Archiving::Watching && began.elapsed() >= config.watch {
                archiving = Archiving::Quiet;
            }
            let replayed = replay_lsn(&client)?;
            view.missing = report.fetched.len();
            view.newest_stored = report.newest_stored.as_ref().and_then(WalName::segment);
            view.replayed = replayed.map(Lsn::segment);
            view.settled = replayed.is_some() && replayed == last_replayed;
            view.archiving = archiving;
            last_replayed = replayed;
        }
        match promote_step(&view) {
            PromoteStep::Refuse(why) => return Err(refusal(why, &dir, config)),
            PromoteStep::Fetch => {}
            PromoteStep::Wait => std::thread::sleep(config.poll),
            PromoteStep::Promote => {
                (config.log)("db-promote: the standby replayed the whole store; promoting");
                let answer = psql(&client, "SELECT pg_promote(true, 60)")?;
                if answer.trim() != "t" {
                    return Err(BackupError::Recovery {
                        message: "pg_promote() did not finish in 60 s".to_string(),
                        log: answer,
                        help: "read the server's log on the standby's stderr, and run db-promote \
                               again"
                            .to_string(),
                    });
                }
                promoted = true;
            }
            PromoteStep::Done => break,
        }
    }
    let position = psql(
        &client,
        "SELECT pg_walfile_name(pg_current_wal_lsn()) || ' ' || pg_current_wal_lsn()",
    )?;
    let (file, lsn) = position.trim().split_once(' ').unwrap_or(("", ""));
    let timeline = WalName::parse(file).map_or(timeline_before + 1, |w| w.timeline());
    Ok(Promoted {
        data: dir.join("data"),
        chain: standby.chain.root().to_string(),
        timeline_before,
        timeline,
        lsn: lsn.to_string(),
        fetched,
        forced: config.force,
        took: began.elapsed(),
    })
}

/// `pg_last_wal_replay_lsn()`: `None` before the first replay.
fn replay_lsn(client: &SuperuserClient) -> Result<Option<Lsn>, BackupError> {
    let text = psql(client, "SELECT pg_last_wal_replay_lsn()")?;
    Ok(Lsn::parse(text.trim()))
}

/// One statement on the `postgres` database, through `psql` as the
/// superuser; its unaligned output.
fn psql(client: &SuperuserClient, sql: &str) -> Result<String, BackupError> {
    let mut command = client.command("psql");
    command
        .env("PGCONNECT_TIMEOUT", "10")
        .args(["-X", "-A", "-t", "-q", "-v", "ON_ERROR_STOP=1"])
        .args(["--dbname", "postgres", "--command", sql])
        .stdin(std::process::Stdio::null());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let out = command.output().map_err(|e| BackupError::Io {
        message: format!("could not run psql: {e}"),
        help: "check that the binaries are installed under `dir`".to_string(),
    })?;
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
    }
    Err(BackupError::Recovery {
        message: format!("psql failed ({})", out.status),
        log: String::from_utf8_lossy(&out.stderr).trim().to_string(),
        help: "give the primary's superuser password, the one the standby starts with \
               (--db_embedded.superuser_password_file=PATH or _env=VAR)"
            .to_string(),
    })
}

fn refusal(why: Refusal, dir: &std::path::Path, config: &PromoteConfig) -> BackupError {
    let data = dir.join("data");
    let (message, help) = match why {
        Refusal::NoCluster => (
            format!("{} holds no cluster", data.display()),
            "pass the `dir` the standby runs on (`--db_embedded.dir`)".to_string(),
        ),
        Refusal::NotAStandby => (
            format!("{} takes writes already: it is no standby", data.display()),
            "nothing to promote; a standby has `standby.signal` in its data directory".to_string(),
        ),
        Refusal::NotRunning => (
            format!("no process runs the standby of {}", dir.display()),
            "start the standby (`serve` with `role = \"standby\"`) and let it catch up, then run \
             db-promote again"
                .to_string(),
        ),
        Refusal::PrimaryArchives => (
            "the store got a new WAL file during the watch: the old primary still archives"
                .to_string(),
            "stop the old primary first, then run db-promote again; `--force` promotes anyway, \
             and the old primary's writes after the promotion are lost when its fence trips"
                .to_string(),
        ),
        Refusal::PrimaryAnswers => (
            format!(
                "the primary still answers on {}",
                config
                    .embedded
                    .streaming_standby
                    .as_ref()
                    .map_or("its replication address", |s| s.primary.as_str())
            ),
            "stop the old primary first, then run db-promote again; `--force` promotes anyway, \
             and the old primary's writes after the promotion are lost when its fence trips"
                .to_string(),
        ),
        Refusal::CatchUpTimeout => (
            format!(
                "the standby did not replay the end of the store in {} s",
                config.catch_up.as_secs()
            ),
            "read the standby's log (stderr): a file it cannot replay names the cause; run \
             db-promote again once it caught up"
                .to_string(),
        ),
    };
    BackupError::config(message, help)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view() -> PromoteView {
        PromoteView {
            role: ClusterRole::Standby,
            running: true,
            promoted: false,
            missing: 0,
            newest_stored: Some(10),
            replayed: Some(10),
            settled: true,
            archiving: Archiving::Quiet,
            force: false,
            timed_out: false,
        }
    }

    #[test]
    fn a_caught_up_standby_with_a_quiet_store_is_promoted_then_done() {
        assert_eq!(promote_step(&view()), PromoteStep::Promote);
        let after = PromoteView {
            promoted: true,
            ..view()
        };
        assert_eq!(promote_step(&after), PromoteStep::Wait);
        let done = PromoteView {
            role: ClusterRole::Primary,
            ..after
        };
        assert_eq!(promote_step(&done), PromoteStep::Done);
    }

    #[test]
    fn what_is_no_running_standby_is_refused() {
        for (role, why) in [
            (ClusterRole::Empty, Refusal::NoCluster),
            (ClusterRole::Primary, Refusal::NotAStandby),
        ] {
            let v = PromoteView { role, ..view() };
            assert_eq!(promote_step(&v), PromoteStep::Refuse(why));
        }
        let stopped = PromoteView {
            running: false,
            ..view()
        };
        assert_eq!(
            promote_step(&stopped),
            PromoteStep::Refuse(Refusal::NotRunning)
        );
    }

    #[test]
    fn an_old_primary_that_archives_refuses_unless_forced() {
        let seen = PromoteView {
            archiving: Archiving::Seen,
            ..view()
        };
        assert_eq!(
            promote_step(&seen),
            PromoteStep::Refuse(Refusal::PrimaryArchives)
        );
        let forced = PromoteView {
            force: true,
            ..seen
        };
        assert_eq!(promote_step(&forced), PromoteStep::Promote);
        let watching = PromoteView {
            archiving: Archiving::Watching,
            ..view()
        };
        assert_eq!(promote_step(&watching), PromoteStep::Wait);
    }

    #[test]
    fn the_standby_fetches_then_waits_for_its_replay() {
        let missing = PromoteView {
            missing: 2,
            ..view()
        };
        assert_eq!(promote_step(&missing), PromoteStep::Fetch);
        let behind = PromoteView {
            replayed: Some(9),
            ..view()
        };
        assert_eq!(promote_step(&behind), PromoteStep::Wait);
        let moving = PromoteView {
            settled: false,
            ..view()
        };
        assert_eq!(promote_step(&moving), PromoteStep::Wait);
        let late = PromoteView {
            timed_out: true,
            ..behind
        };
        assert_eq!(
            promote_step(&late),
            PromoteStep::Refuse(Refusal::CatchUpTimeout)
        );
        let empty_store = PromoteView {
            newest_stored: None,
            replayed: None,
            settled: true,
            ..view()
        };
        assert_eq!(promote_step(&empty_store), PromoteStep::Promote);
    }

    #[test]
    fn each_refusal_says_what_to_do() {
        let config = PromoteConfig::new(
            EmbeddedConfig::new("/v", "app"),
            "",
            Vec::new(),
            Duration::from_secs(60),
        );
        assert_eq!(config.watch, Duration::from_secs(70));
        for why in [
            Refusal::NoCluster,
            Refusal::NotAStandby,
            Refusal::NotRunning,
            Refusal::PrimaryArchives,
            Refusal::CatchUpTimeout,
        ] {
            let text = refusal(why, std::path::Path::new("/v"), &config).to_string();
            assert!(text.contains("\nhelp: "), "{why:?}: {text}");
        }
    }
}
