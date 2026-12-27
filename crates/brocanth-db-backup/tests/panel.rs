//! The `backups` tab (§8.4) and its data contract (docs/backoffice.md
//! §7.6): each call and answer survives JSON, the tab answers the same in
//! this process and over the wire, RBAC holds on both sides (read sees,
//! edit backs up now, others are refused), and the metrics read the same
//! backups (§8.5).
//!
//! The wire is `remote::Loopback`: it encodes each call as the backoffice
//! wire does, and checks it with the same `remote::authorize`. The backups
//! run over `FsBucket` with a synthetic chain, with no Postgres.

#![cfg(all(feature = "admin", feature = "metrics"))]

mod common;

use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use brocanth_admin::late::Late;
use brocanth_admin::panel::remote::{Grants, Loopback};
use brocanth_admin::policy::{policy_fn, Action, Level, Principal, Request};
use brocanth_admin::{Admin, AdminConfig, Fixture, Submission};
use brocanth_db::embedded::replication::ReplicaSlot;
use brocanth_db_backup::admin::{
    BackupNow, BackupRow, BackupsAnswer, BackupsCall, BackupsOverview, BackupsPanel, ChainPage,
    ChainQuery, ReplicaRow, ReplicasView, RunState,
};
use brocanth_db_backup::ReplicaSource;
use brocanth_db_backup::{BackupJson, Backups, BackupsHandle, BaseBackupConfig, BaseSource, Chain};
use brocanth_storage::{Bucket, FsBucket, ObjectPath, PutOptions};
use common::*;

/// A member of staff, as the loopback and the policy read their grants.
struct Who(Grants);

fn who(permissions: &[&str]) -> Who {
    Who(Grants {
        superuser: false,
        permissions: permissions.iter().map(|p| p.to_string()).collect(),
    })
}

fn grants(principal: &Principal<'_>) -> Grants {
    principal
        .downcast::<Who>()
        .map(|who| who.0.clone())
        .unwrap_or_default()
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn backup(id: &str, day: u32, start_segment: u32) -> BackupJson {
    let wal = format!("00000001000000000000000{start_segment}");
    BackupJson {
        format: 1,
        id: id.to_string(),
        label: format!("brocanth {id}"),
        object: "base.tar.zst".to_string(),
        postgres_version: "18.1".to_string(),
        system_identifier: "7441892203011542817".to_string(),
        timeline: 1,
        start_lsn: format!("0/{start_segment}000028"),
        stop_lsn: format!("0/{start_segment}000100"),
        start_wal: wal.clone(),
        stop_wal: wal,
        start_time: format!("2026-12-{day:02}T00:00:00Z"),
        stop_time: format!("2026-12-{day:02}T00:01:40Z"),
        plain_bytes: 33_000_000,
        stored_bytes: 3_800_000,
        sha256: "00".repeat(32),
        encryption: "none".to_string(),
        recipients: Vec::new(),
    }
}

/// Two base backups and WAL segments 2, 3 and 5: segment 4 is missing.
async fn chain(bucket: &dyn Bucket, chain: &Chain) {
    for b in [
        backup("20261201T000000Z", 1, 2),
        backup("20261202T000000Z", 2, 5),
    ] {
        let json = serde_json::to_vec(&b).unwrap();
        bucket
            .put(&chain.backup_json(&b.id), json.into(), PutOptions::new())
            .await
            .expect("a backup.json");
    }
    for segment in [2, 3, 5] {
        let path = ObjectPath::parse(&format!(
            "{}00000001000000000000000{segment}.zst",
            chain.wal_prefix()
        ))
        .unwrap();
        bucket
            .put(&path, b"wal".to_vec().into(), PutOptions::new())
            .await
            .expect("a segment");
    }
}

/// The backups of a serving process over a disk store: the archiver, and a
/// scheduler whose base backup sleeps until it is stopped, so "Back up
/// now" shows it running.
struct Running {
    backups: Option<Backups>,
    handle: BackupsHandle,
    _dir: tempfile::TempDir,
}

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(backups) = self.backups.take() {
            backups.stop();
        }
    }
}

fn running(runtime: &tokio::runtime::Runtime) -> Running {
    let dir = tempfile::tempdir().expect("a directory");
    let bucket: Arc<dyn Bucket> =
        Arc::new(FsBucket::open(dir.path().join("store")).expect("a bucket"));
    let spool = dir.path().join("wal-spool");
    std::fs::create_dir_all(&spool).unwrap();
    let key = age::x25519::Identity::generate();
    let (archiver, _lines) = config(&spool, "panel", &key);
    runtime.block_on(chain(&*bucket, &archiver.chain));
    let mut base = BaseBackupConfig::new(
        archiver.chain.clone(),
        1,
        archiver.encryption.clone(),
        BaseSource::command(|_| {
            let mut sleep = Command::new("sleep");
            sleep.arg("30");
            sleep
        }),
    );
    // Never due: the synthetic backups are weeks old.
    base.every = Duration::from_secs(10 * 365 * 86_400);
    base.log = archiver.log.clone();
    // Two standbys: one streams, one lost its slot to the cap (§4.2).
    base.replicas = Some(ReplicaSource::new(|| Ok(slots())));
    let backups = Backups::start(bucket, archiver, base).expect("started");
    wait_until("the scheduler's first listing", || {
        backups.base_status().is_some_and(|s| s.last.is_some())
    });
    let handle = BackupsHandle::new();
    handle.set_running(backups.monitor());
    Running {
        backups: Some(backups),
        handle,
        _dir: dir,
    }
}

fn slots() -> Vec<ReplicaSlot> {
    vec![
        ReplicaSlot {
            name: "brocanth_eu_2".to_string(),
            active: true,
            wal_status: "reserved".to_string(),
            invalidation_reason: String::new(),
            retained_bytes: Some(16_384),
            client: Some("10.0.0.6".to_string()),
            replay_lag_bytes: Some(2_048),
            replay_lag_ms: Some(3),
        },
        ReplicaSlot {
            name: "brocanth_us_1".to_string(),
            active: false,
            wal_status: "lost".to_string(),
            invalidation_reason: "wal_removed".to_string(),
            retained_bytes: None,
            client: None,
            replay_lag_bytes: None,
            replay_lag_ms: None,
        },
    ]
}

fn panel(handle: &BackupsHandle) -> BackupsPanel {
    BackupsPanel::late(Late::ready(handle.clone())).binary("my-app")
}

/// RBAC as the roles module gives it: a panel needs `<tab>.read` to look
/// and `<tab>.edit` to press a button.
fn roles() -> impl brocanth_admin::Policy {
    policy_fn(|p: &Principal<'_>, req: Request<'_>| {
        let held = grants(p);
        match req.action {
            Action::ViewIndex => true,
            Action::ViewPanel => held.holds(req.model, Level::Read),
            Action::ActOnPanel => held.holds(req.model, Level::Edit),
            _ => false,
        }
    })
}

/// The application's admin, whose tab serves itself, and the backoffice's,
/// whose tab reads it through the loopback. The backoffice's own handle
/// never starts: what its tab shows came over the wire. With `open`, the
/// backoffice's admin lets every call through, so the data side's own
/// check is what refuses.
fn both(handle: &BackupsHandle, open: bool) -> (Admin, Admin) {
    let application = AdminConfig::new().panel(panel(handle));
    let wire = application
        .panel_serves()
        .into_iter()
        .fold(Loopback::new(grants), |wire, (tab, serve)| {
            wire.panel(tab, serve)
        })
        .shared();
    let local = Admin::new(Arc::new(Fixture::blog()), application.with_policy(roles()));
    let remote = AdminConfig::new()
        .panel(panel(&BackupsHandle::new()))
        .panels_through(wire);
    let remote = match open {
        true => remote.with_policy(policy_fn(|_: &Principal<'_>, _: Request<'_>| true)),
        false => remote.with_policy(roles()),
    };
    (local, Admin::new(Arc::new(Fixture::blog()), remote))
}

async fn get(admin: &Admin, who: &Who) -> Result<(u16, Option<String>), String> {
    admin
        .dispatch(
            Principal::new(who),
            "GET",
            "/admin/backups",
            "",
            &Submission::new(),
        )
        .await
        .map(|page| (page.status(), page.html().map(str::to_string)))
        .map_err(|e| e.to_string())
}

async fn post(admin: &Admin, who: &Who) -> Result<(u16, Option<String>), String> {
    admin
        .dispatch(
            Principal::new(who),
            "POST",
            "/admin/backups/backup-now",
            "",
            &Submission::new(),
        )
        .await
        .map(|page| {
            (
                page.status(),
                page.location()
                    .map(str::to_string)
                    .or_else(|| page.html().map(str::to_string)),
            )
        })
        .map_err(|e| e.to_string())
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
}

#[test]
fn each_call_and_answer_survives_json() {
    let calls = [
        BackupsCall::Overview,
        BackupsCall::Chain(ChainQuery {
            before: Some("20261202T000000Z".into()),
            limit: 20,
        }),
        BackupsCall::BackupNow,
        BackupsCall::Replicas,
    ];
    for call in calls {
        let text = serde_json::to_string(&call).expect("it encodes");
        assert_eq!(serde_json::from_str::<BackupsCall>(&text).unwrap(), call);
    }
    let overview = BackupsOverview {
        state: RunState::Off("off in development".into()),
        chain: None,
        fenced: false,
        archiver: None,
        base: None,
        window: None,
        listing_error: None,
        facts: None,
    };
    let answers = [
        BackupsAnswer::Overview(Box::new(overview)),
        BackupsAnswer::Chain(ChainPage {
            rows: vec![BackupRow {
                id: "20261202T000000Z".into(),
                timeline: 1,
                start_time: "2026-12-02T00:00:00Z".into(),
                stop_time: "2026-12-02T00:01:40Z".into(),
                duration_secs: Some(100),
                plain_bytes: 1,
                stored_bytes: 1,
                start_lsn: "0/5000028".into(),
                stop_lsn: "0/5000100".into(),
                start_wal: "000000010000000000000005".into(),
                stop_wal: "000000010000000000000005".into(),
                encryption: "age".into(),
                recipients: vec!["0123456789abcdef".into()],
            }],
            next: Some("20261202T000000Z".into()),
            incomplete: vec!["20261203T000000Z".into()],
            damaged: vec![("x".into(), "y".into())],
        }),
        BackupsAnswer::BackupNow(BackupNow::Queued),
        BackupsAnswer::BackupNow(BackupNow::Refused("runs now".into())),
        BackupsAnswer::Replicas(ReplicasView {
            slots: slots().into_iter().map(ReplicaRow::from).collect(),
            error: Some("psql failed\nhelp: read it".into()),
        }),
    ];
    for answer in answers {
        let text = serde_json::to_string(&answer).expect("it encodes");
        assert_eq!(
            serde_json::from_str::<BackupsAnswer>(&text).unwrap(),
            answer
        );
    }
}

#[test]
fn the_tab_shows_the_window_the_gap_and_the_chain_the_same_on_both_sides() {
    let runtime = runtime();
    let backups = running(&runtime);
    let (local, remote) = both(&backups.handle, false);
    let reader = who(&["backups.read"]);
    runtime.block_on(async {
        let here = get(&local, &reader).await.expect("a page");
        let there = get(&remote, &reader).await.expect("a page");
        assert_eq!(
            here, there,
            "the same page in this process and over the wire"
        );
        let (status, html) = here;
        assert_eq!(status, 200);
        let html = html.expect("a body");
        for shown in [
            "Recovery window",
            "2026-12-01T00:01:40Z",
            // The run from segment 2 ends at 3; 4 is missing.
            "000000010000000000000003",
            "Gap: 000000010000000000000004 is missing",
            "20261202T000000Z",
            "20261201T000000Z",
            "WAL archiver",
            "my-app db-recover --to",
            "age, to ",
            "Replicas",
            "brocanth_eu_2",
            "10.0.0.6",
            "streaming",
            "invalidated (wal_removed)",
        ] {
            assert!(html.contains(shown), "{shown} is not on the page:\n{html}");
        }
        assert!(
            !html.contains("Back up now"),
            "a reader sees no button: {html}"
        );
    });
}

#[test]
fn read_sees_edit_backs_up_now_and_others_are_refused() {
    let runtime = runtime();
    let backups = running(&runtime);
    let (local, remote) = both(&backups.handle, true);
    let reader = who(&["backups.read"]);
    let editor = who(&["backups.edit"]);
    let nobody = who(&["flags.edit"]);
    runtime.block_on(async {
        // In the application: the admin's policy.
        assert_eq!(get(&local, &nobody).await.map(|p| p.0), Ok(403));
        assert_eq!(post(&local, &reader).await.map(|p| p.0), Ok(403));
        let editor_page = get(&local, &editor).await.expect("a page");
        assert!(
            editor_page
                .1
                .is_some_and(|html| html.contains("Back up now")),
            "an editor sees the button"
        );

        // Over the wire: the data side checks each call itself.
        let refused = get(&remote, &nobody).await;
        assert!(
            refused.as_ref().is_err_and(|e| e.contains("backups.read")),
            "{refused:?}"
        );
        let refused = post(&remote, &reader).await;
        assert!(
            refused.as_ref().is_err_and(|e| e.contains("backups.edit")),
            "{refused:?}"
        );
        let status = backups.backups.as_ref().unwrap().base_status().unwrap();
        assert!(
            !status.running && !status.requested,
            "a refused call queued nothing"
        );

        // An editor queues one, through the wire.
        let queued = post(&remote, &editor).await.expect("an answer");
        assert_eq!(queued, (303, Some("/admin/backups?queued=1".to_string())));
        let shown = remote
            .dispatch(
                Principal::new(&editor),
                "GET",
                "/admin/backups",
                "queued=1",
                &Submission::new(),
            )
            .await
            .expect("a page");
        assert!(shown
            .html()
            .is_some_and(|h| h.contains("A base backup is queued")));
    });
    let held = backups.backups.as_ref().unwrap();
    wait_until("the base backup asked for", || {
        held.base_status().is_some_and(|s| s.running)
    });
    // One at a time: a second press is refused, and says why.
    runtime.block_on(async {
        let (status, html) = post(&local, &editor).await.expect("an answer");
        assert_eq!(status, 200);
        let html = html.expect("the screen");
        assert!(
            html.contains("Not queued: a base backup runs now"),
            "{html}"
        );
    });
}

#[test]
fn a_tab_whose_backups_do_not_run_says_why() {
    let handle = BackupsHandle::new();
    handle.set_off("db_embedded_backup is off in development: the development server is shared");
    let (local, remote) = both(&handle, false);
    let editor = who(&["backups.edit"]);
    let runtime = runtime();
    runtime.block_on(async {
        let (status, html) = get(&remote, &editor).await.expect("a page");
        assert_eq!(status, 200);
        let html = html.expect("a body");
        assert!(html.contains("off in development"), "{html}");
        assert!(!html.contains("Back up now"), "{html}");
        let (status, html) = post(&local, &editor).await.expect("an answer");
        assert_eq!(status, 200);
        assert!(html.is_some_and(|h| h.contains("Not queued")));
    });
}

#[test]
fn the_metrics_read_the_running_backups() {
    let runtime = runtime();
    let backups = running(&runtime);
    let observer = brocanth_observe::Observer::new(brocanth_observe::ObserveConfig::new("panel"))
        .expect("an observer");
    brocanth_db_backup::metrics::register(observer.metrics(), backups.handle.clone());
    let text = runtime.block_on(observer.metrics().render(Duration::from_secs(5)));
    let value = |name: &str| -> f64 {
        text.lines()
            .find_map(|l| l.strip_prefix(&format!("{name} ")))
            .unwrap_or_else(|| panic!("no {name} in\n{text}"))
            .parse()
            .expect("a number")
    };
    assert_eq!(value("brocanth_db_archive_lag_seconds"), 0.0);
    assert_eq!(value("brocanth_db_archive_spool_bytes"), 0.0);
    assert_eq!(value("brocanth_db_archive_failures_total"), 0.0);
    assert_eq!(value("brocanth_db_archive_missing_segments"), 1.0);
    assert_eq!(value("brocanth_db_fenced"), 0.0);
    assert_eq!(
        value("brocanth_db_replica_lag_bytes{slot=\"brocanth_eu_2\"}"),
        2048.0
    );
    assert!(
        !text.contains("brocanth_us_1"),
        "an invalidated slot: {text}"
    );
    // The newest stopped on 2026-12-02 at 00:01:40 UTC.
    let stopped = brocanth_db_backup::parse_time("2026-12-02T00:01:40Z").unwrap();
    let age = std::time::SystemTime::now()
        .duration_since(stopped)
        .unwrap()
        .as_secs_f64();
    assert!((value("brocanth_db_base_backup_age_seconds") - age).abs() < 60.0);
}
