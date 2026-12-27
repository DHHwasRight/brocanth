//! The backups, as a tab in `brocanth-admin`
//! (`docs/embedded-postgres-operations.md` §8.4).
//!
//! One screen: the recovery window and its gaps, the newest base backup and
//! its age, the archiver (last segment, lag, spool, last error), the
//! scheduler, the fence, a page of base backups, the streaming standbys
//! (`replicas`), and the commands that restore. One button, "Back up
//! now", for `backups.edit`.
//!
//! No restore, no delete, no key and no store credential crosses (P7): a
//! restore stops the application, so it stays the command `db-recover`,
//! and the screen says how to run it. A recipient shows as its fingerprint.
//!
//! The tab reads and writes through [`BackupsData`] (docs/backoffice.md
//! §7.6): in this process over the [`BackupsHandle`] the plugin puts on the
//! request context, or over the backoffice wire ([`RemoteBackups`],
//! answered by [`BackupsServe`]). Reading needs `backups.read` on the data
//! side, and "Back up now" `backups.edit`.

use std::fmt::Write as _;
use std::sync::Arc;
use std::time::SystemTime;

use async_trait::async_trait;
use brocanth_admin::admin::AdminError;
use brocanth_admin::late::Late;
use brocanth_admin::panel::remote::{PanelServe, PanelWire};
use brocanth_admin::panel::{Panel, PanelPage, PanelRequest};
use brocanth_admin::parts::{self, escape};
use brocanth_admin::policy::{Level, Principal};
use serde::{Deserialize, Serialize};

use crate::archiver::{ArchiverState, ArchiverStatus};
use crate::base::BackupJson;
use crate::listing::bytes;
use crate::monitor::{BackupsHandle, BackupsMonitor, BackupsState};
use brocanth_db::embedded::replication::ReplicaSlot;

/// The tab's key: its RBAC resource, and its name on the backoffice wire.
pub const TAB: &str = "backups";

/// The most base backups one page of the chain holds (P7).
pub const CHAIN_PAGE_MAX: u32 = 50;

/// What the backups tab reads and writes (docs/backoffice.md §7.6, P1).
///
/// In this process it reads the [`BackupsHandle`]; [`RemoteBackups`] sends
/// it over the backoffice wire, and [`BackupsServe`] answers it there.
/// `who` is the request's principal: the wire turns it into the claim the
/// data side checks.
#[async_trait]
pub trait BackupsData: Send + Sync + 'static {
    /// The recovery window, the newest base backup, the archiver, the
    /// scheduler and the fence. Needs `read`.
    ///
    /// # Errors
    ///
    /// The failure as text, with a `help:` line.
    async fn overview(&self, who: &Principal<'_>) -> Result<BackupsOverview, String>;

    /// A page of base backups, newest first. Needs `read`.
    ///
    /// # Errors
    ///
    /// The failure as text, with a `help:` line.
    async fn chain(&self, who: &Principal<'_>, query: ChainQuery) -> Result<ChainPage, String>;

    /// Asks for one base backup now. Needs `edit`.
    ///
    /// # Errors
    ///
    /// The failure as text. A refusal by the scheduler (one runs now) is
    /// an answer, [`BackupNow::Refused`].
    async fn backup_now(&self, who: &Principal<'_>) -> Result<BackupNow, String>;

    /// The primary's replication slots, each with its standby and its lag
    /// (§4.2). Needs `read`.
    ///
    /// # Errors
    ///
    /// The failure as text, with a `help:` line. A slot query that fails
    /// is an answer, [`ReplicasView::error`].
    async fn replicas(&self, who: &Principal<'_>) -> Result<ReplicasView, String>;
}

/// The replication slots of the primary, as the tab shows them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplicasView {
    /// One row per `brocanth_*` slot.
    pub slots: Vec<ReplicaRow>,
    /// Why the slots could not be read, with a `help:` line.
    pub error: Option<String>,
}

/// One replication slot and its standby.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplicaRow {
    /// `brocanth_<standby name>`.
    pub slot: String,
    /// A standby streams from it now.
    pub active: bool,
    /// `reserved`, `extended`, `unreserved` or `lost`.
    pub wal_status: String,
    /// Why Postgres invalidated it, or empty.
    pub invalidation_reason: String,
    /// The WAL the slot keeps on the primary's disk.
    pub retained_bytes: Option<u64>,
    /// The standby's address, while it streams.
    pub client: Option<String>,
    /// The standby's replay lag, in bytes, while it streams.
    pub replay_lag_bytes: Option<u64>,
    /// The standby's replay lag, in milliseconds, while it streams.
    pub replay_lag_ms: Option<u64>,
}

impl From<ReplicaSlot> for ReplicaRow {
    fn from(slot: ReplicaSlot) -> Self {
        Self {
            slot: slot.name,
            active: slot.active,
            wal_status: slot.wal_status,
            invalidation_reason: slot.invalidation_reason,
            retained_bytes: slot.retained_bytes,
            client: slot.client,
            replay_lag_bytes: slot.replay_lag_bytes,
            replay_lag_ms: slot.replay_lag_ms,
        }
    }
}

/// The replicas `monitor` reads now.
pub async fn replicas_of(monitor: &BackupsMonitor) -> ReplicasView {
    match monitor.replicas().await {
        Ok(slots) => ReplicasView {
            slots: slots.into_iter().map(ReplicaRow::from).collect(),
            error: None,
        },
        Err(error) => ReplicasView {
            slots: Vec::new(),
            error: Some(error),
        },
    }
}

/// Where the backups of the application stand.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RunState {
    /// The plugin has not started them yet.
    Waiting,
    /// They do not run in this environment, and why (E51).
    Off(String),
    /// They run.
    Running,
    /// They stopped: the application shuts down.
    Stopped,
}

/// What the screen shows above the chain.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupsOverview {
    /// Where the backups stand. The rest is empty unless they run.
    pub state: RunState,
    /// The chain's place in the store: `<prefix>/pg<major>-<system id>`.
    pub chain: Option<String>,
    /// The fence tripped (E23): another server took the chain over.
    pub fenced: bool,
    /// The archiver.
    pub archiver: Option<ArchiverView>,
    /// The base backup scheduler; `None` once the fence stopped it.
    pub base: Option<BaseView>,
    /// The recovery window, from a listing of the store made for this call.
    pub window: Option<WindowView>,
    /// Why the store could not be listed, when it could not.
    pub listing_error: Option<String>,
    /// The settings a person reads beside the status.
    pub facts: Option<FactsView>,
}

/// The archiver, as the tab shows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiverView {
    /// `running`, `halted`, `fenced` or `stopped`.
    pub state: String,
    /// Why it halted, or the timeline that fenced it.
    pub reason: Option<String>,
    /// The server's timeline.
    pub timeline: u32,
    /// Files the store took since the start.
    pub archived_total: u64,
    /// Puts, deletions and listings that failed since the start.
    pub failures_total: u64,
    /// The last WAL file the store took.
    pub last_archived: Option<String>,
    /// How long ago, in seconds.
    pub last_archived_secs_ago: Option<u64>,
    /// The last failure, until a put succeeds.
    pub last_error: Option<String>,
    /// The age of the oldest file in the spool, in seconds.
    pub lag_secs: u64,
    /// The WAL files waiting in the spool.
    pub spool_files: u64,
    /// Their size in bytes.
    pub spool_bytes: u64,
}

/// The base backup scheduler, as the tab shows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BaseView {
    /// A base backup runs now.
    pub running: bool,
    /// One was asked for and waits for its turn.
    pub requested: bool,
    /// The newest complete base backup on the server's timeline.
    pub newest: Option<BackupRow>,
    /// The seconds since its stop.
    pub newest_age_secs: Option<u64>,
    /// How long the last one this process took ran, in seconds.
    pub last_duration_secs: Option<u64>,
    /// The last failure, until a base backup succeeds.
    pub last_error: Option<String>,
    /// Base backups this process completed.
    pub completed_total: u64,
    /// Base backups, listings and retention runs that failed.
    pub failures_total: u64,
}

/// The recovery window, as the tab shows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowView {
    /// The oldest complete base backup, by id.
    pub oldest: String,
    /// Its stop: the earliest `--to`.
    pub from: String,
    /// The last WAL segment with no gap before it.
    pub end: Option<String>,
    /// The first missing segment, when there is a gap.
    pub gap: Option<String>,
    /// How many segments are missing.
    pub missing: u64,
}

/// The settings a person reads beside the status.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FactsView {
    /// `base_backup_every`, in seconds.
    pub every_secs: u64,
    /// `retain_days`.
    pub retain_days: u32,
    /// `retain_min`.
    pub retain_min: u64,
    /// `max_archive_lag`, in seconds.
    pub max_archive_lag_secs: u64,
    /// `age` or `none`.
    pub encryption: String,
    /// The fingerprint of each recipient.
    pub recipients: Vec<String>,
}

/// One base backup, as a row of the chain.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupRow {
    /// Its id: the start time in UTC.
    pub id: String,
    /// Its timeline.
    pub timeline: u32,
    /// Its start, RFC 3339.
    pub start_time: String,
    /// Its stop, RFC 3339: where a restore from it can start.
    pub stop_time: String,
    /// From start to stop, in seconds.
    pub duration_secs: Option<u64>,
    /// The tar's size before compression.
    pub plain_bytes: u64,
    /// Its stored size.
    pub stored_bytes: u64,
    /// The start LSN.
    pub start_lsn: String,
    /// The stop LSN.
    pub stop_lsn: String,
    /// The first WAL segment it needs.
    pub start_wal: String,
    /// The last WAL segment it needs.
    pub stop_wal: String,
    /// `age` or `none`.
    pub encryption: String,
    /// The fingerprint of each recipient.
    pub recipients: Vec<String>,
}

impl BackupRow {
    fn from_json(json: &BackupJson) -> Self {
        let duration_secs = match (json.started(), json.stopped()) {
            (Some(start), Some(stop)) => stop.duration_since(start).ok().map(|d| d.as_secs()),
            _ => None,
        };
        Self {
            id: json.id.clone(),
            timeline: json.timeline,
            start_time: json.start_time.clone(),
            stop_time: json.stop_time.clone(),
            duration_secs,
            plain_bytes: json.plain_bytes,
            stored_bytes: json.stored_bytes,
            start_lsn: json.start_lsn.clone(),
            stop_lsn: json.stop_lsn.clone(),
            start_wal: json.start_wal.clone(),
            stop_wal: json.stop_wal.clone(),
            encryption: json.encryption.clone(),
            recipients: json.recipients.clone(),
        }
    }
}

/// Which page of the chain.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChainQuery {
    /// Only base backups older than this id; `None` from the newest.
    pub before: Option<String>,
    /// How many, at most [`CHAIN_PAGE_MAX`].
    pub limit: u32,
}

/// A page of base backups, newest first.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChainPage {
    /// The base backups.
    pub rows: Vec<BackupRow>,
    /// The `before` of the next page, when there is one.
    pub next: Option<String>,
    /// The directories with no `backup.json`: one that runs now, or one cut
    /// short.
    pub incomplete: Vec<String>,
    /// The ids whose `backup.json` does not read, with the reason.
    pub damaged: Vec<(String, String)>,
}

/// What "Back up now" did.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BackupNow {
    /// The scheduler takes one at once.
    Queued,
    /// The scheduler refused, with a `help:` line: one runs now, one was
    /// asked for already, or the fence tripped.
    Refused(String),
}

/// One call of [`BackupsData`], as the wire carries it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BackupsCall {
    /// [`BackupsData::overview`]. Needs `read`.
    Overview,
    /// [`BackupsData::chain`]. Needs `read`.
    Chain(ChainQuery),
    /// [`BackupsData::backup_now`]. Needs `edit`.
    BackupNow,
    /// [`BackupsData::replicas`]. Needs `read`.
    Replicas,
}

impl BackupsCall {
    /// The level the call needs on the tab.
    pub fn level(&self) -> Level {
        match self {
            BackupsCall::Overview | BackupsCall::Chain(_) | BackupsCall::Replicas => Level::Read,
            BackupsCall::BackupNow => Level::Edit,
        }
    }
}

/// What a [`BackupsCall`] answers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BackupsAnswer {
    /// To `Overview`.
    Overview(Box<BackupsOverview>),
    /// To `Chain`.
    Chain(ChainPage),
    /// To `BackupNow`.
    BackupNow(BackupNow),
    /// To `Replicas`.
    Replicas(ReplicasView),
}

// ---------------------------------------------------------------------------
// The data side in this process
// ---------------------------------------------------------------------------

/// The backups of this process, read through the handle the plugin puts on
/// the request context.
struct Local(Late<BackupsHandle>);

impl Local {
    fn handle(&self) -> Result<&BackupsHandle, String> {
        self.0.get().ok_or_else(|| {
            "this tab has no backups handle yet: no request with it on its context has come\n\
             help: register the db_embedded_backup plugin, which puts it on the request context"
                .to_string()
        })
    }

    fn monitor(&self) -> Result<BackupsMonitor, String> {
        self.handle()?.monitor()
    }
}

/// The overview of `monitor` at `now`.
pub async fn overview_of(monitor: &BackupsMonitor, now: SystemTime) -> BackupsOverview {
    let archiver = archiver_view(&monitor.archiver(), now);
    let base = monitor.base().map(|status| {
        let newest_age_secs = status
            .last
            .as_ref()
            .and_then(BackupJson::stopped)
            .and_then(|stop| now.duration_since(stop).ok())
            .map(|age| age.as_secs());
        BaseView {
            running: status.running,
            requested: status.requested,
            newest: status.last.as_ref().map(BackupRow::from_json),
            newest_age_secs,
            last_duration_secs: status.last_duration.map(|d| d.as_secs()),
            last_error: status.last_error,
            completed_total: status.completed_total,
            failures_total: status.failures_total,
        }
    });
    let (window, listing_error) = match monitor.listing().await {
        Ok(listing) => (
            listing.window().map(|w| WindowView {
                oldest: w.oldest,
                from: w.from,
                end: w.end,
                gap: w.gap,
                missing: w.missing,
            }),
            None,
        ),
        Err(e) => (None, Some(e.to_string())),
    };
    let facts = monitor.facts();
    BackupsOverview {
        state: RunState::Running,
        chain: Some(monitor.chain().root().to_string()),
        fenced: monitor.is_fenced(),
        archiver: Some(archiver),
        base,
        window,
        listing_error,
        facts: Some(FactsView {
            every_secs: facts.base_backup_every.as_secs(),
            retain_days: facts.retain_days,
            retain_min: facts.retain_min as u64,
            max_archive_lag_secs: facts.max_archive_lag.as_secs(),
            encryption: facts.encryption.clone(),
            recipients: facts.recipients.clone(),
        }),
    }
}

fn archiver_view(status: &ArchiverStatus, now: SystemTime) -> ArchiverView {
    let (state, reason) = match &status.state {
        ArchiverState::Running => ("running", None),
        ArchiverState::Halted { reason } => ("halted", Some(reason.clone())),
        ArchiverState::Fenced { timeline } => (
            "fenced",
            Some(format!("the store holds timeline {timeline}")),
        ),
        ArchiverState::Stopped => ("stopped", None),
    };
    ArchiverView {
        state: state.to_string(),
        reason,
        timeline: status.timeline,
        archived_total: status.archived_total,
        failures_total: status.failures_total,
        last_archived: status.last_archived.clone(),
        last_archived_secs_ago: status
            .last_archived_at
            .and_then(|at| now.duration_since(at).ok())
            .map(|d| d.as_secs()),
        last_error: status.last_error.clone(),
        lag_secs: status.lag.as_secs(),
        spool_files: status.spool_files as u64,
        spool_bytes: status.spool_bytes,
    }
}

/// A page of `monitor`'s chain, newest first.
async fn chain_of(monitor: &BackupsMonitor, query: ChainQuery) -> Result<ChainPage, String> {
    let listing = monitor.listing().await.map_err(|e| e.to_string())?;
    let limit = query.limit.clamp(1, CHAIN_PAGE_MAX) as usize;
    let mut newer_first: Vec<&BackupJson> = listing
        .backups
        .iter()
        .rev()
        .filter(|b| query.before.as_ref().is_none_or(|before| b.id < *before))
        .collect();
    let more = newer_first.len() > limit;
    newer_first.truncate(limit);
    let rows: Vec<BackupRow> = newer_first.into_iter().map(BackupRow::from_json).collect();
    let next = more.then(|| rows.last().map(|r| r.id.clone())).flatten();
    Ok(ChainPage {
        rows,
        next,
        incomplete: listing.incomplete,
        damaged: listing.damaged,
    })
}

#[async_trait]
impl BackupsData for Local {
    async fn overview(&self, _who: &Principal<'_>) -> Result<BackupsOverview, String> {
        let monitor = match self.handle()?.state() {
            BackupsState::Running(monitor) => monitor,
            other => {
                let state = match other {
                    BackupsState::Waiting => RunState::Waiting,
                    BackupsState::Off(why) => RunState::Off(why),
                    _ => RunState::Stopped,
                };
                return Ok(BackupsOverview {
                    state,
                    chain: None,
                    fenced: false,
                    archiver: None,
                    base: None,
                    window: None,
                    listing_error: None,
                    facts: None,
                });
            }
        };
        Ok(overview_of(&monitor, SystemTime::now()).await)
    }

    async fn chain(&self, _who: &Principal<'_>, query: ChainQuery) -> Result<ChainPage, String> {
        match self.handle()?.state() {
            BackupsState::Running(monitor) => chain_of(&monitor, query).await,
            _ => Ok(ChainPage::default()),
        }
    }

    async fn backup_now(&self, _who: &Principal<'_>) -> Result<BackupNow, String> {
        let monitor = match self.monitor() {
            Ok(monitor) => monitor,
            Err(why) => return Ok(BackupNow::Refused(why)),
        };
        Ok(match monitor.request_base_backup() {
            Ok(()) => BackupNow::Queued,
            Err(why) => BackupNow::Refused(why),
        })
    }

    async fn replicas(&self, _who: &Principal<'_>) -> Result<ReplicasView, String> {
        match self.handle()?.state() {
            BackupsState::Running(monitor) => Ok(replicas_of(&monitor).await),
            _ => Ok(ReplicasView::default()),
        }
    }
}

// ---------------------------------------------------------------------------
// The wire
// ---------------------------------------------------------------------------

/// The data side of the backups tab on the backoffice wire: decodes a
/// [`BackupsCall`] and runs it on a [`BackupsData`].
pub struct BackupsServe(Arc<dyn BackupsData>);

impl BackupsServe {
    /// Serves `data`.
    pub fn new(data: Arc<dyn BackupsData>) -> BackupsServe {
        BackupsServe(data)
    }

    /// As the wire server takes it.
    pub fn shared(self) -> Arc<dyn PanelServe> {
        Arc::new(self)
    }
}

impl std::fmt::Debug for BackupsServe {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("BackupsServe")
    }
}

fn decode(call: &str) -> Result<BackupsCall, String> {
    serde_json::from_str(call).map_err(|e| format!("a backups call did not decode: {e}"))
}

#[async_trait]
impl PanelServe for BackupsServe {
    fn level(&self, call: &str) -> Result<Level, String> {
        decode(call).map(|call| call.level())
    }

    async fn serve(&self, who: &Principal<'_>, call: &str) -> Result<String, String> {
        let answer = match decode(call)? {
            BackupsCall::Overview => BackupsAnswer::Overview(Box::new(self.0.overview(who).await?)),
            BackupsCall::Chain(query) => BackupsAnswer::Chain(self.0.chain(who, query).await?),
            BackupsCall::BackupNow => BackupsAnswer::BackupNow(self.0.backup_now(who).await?),
            BackupsCall::Replicas => BackupsAnswer::Replicas(self.0.replicas(who).await?),
        };
        serde_json::to_string(&answer).map_err(|e| format!("a backups answer did not encode: {e}"))
    }
}

/// The backups tab's data in another process, through the backoffice wire.
pub struct RemoteBackups {
    wire: Arc<dyn PanelWire>,
}

impl RemoteBackups {
    /// The backups behind `wire`.
    pub fn new(wire: Arc<dyn PanelWire>) -> RemoteBackups {
        RemoteBackups { wire }
    }

    async fn ask(&self, who: &Principal<'_>, call: &BackupsCall) -> Result<BackupsAnswer, String> {
        let text = serde_json::to_string(call)
            .map_err(|e| format!("a backups call did not encode: {e}"))?;
        let answer = self.wire.send(who, TAB, text).await?;
        serde_json::from_str(&answer).map_err(|e| format!("a backups answer did not decode: {e}"))
    }
}

impl std::fmt::Debug for RemoteBackups {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RemoteBackups")
    }
}

fn mismatched() -> String {
    "the data side answered another call\nhelp: deploy the application and the backoffice \
     from one build"
        .to_string()
}

#[async_trait]
impl BackupsData for RemoteBackups {
    async fn overview(&self, who: &Principal<'_>) -> Result<BackupsOverview, String> {
        match self.ask(who, &BackupsCall::Overview).await? {
            BackupsAnswer::Overview(view) => Ok(*view),
            _ => Err(mismatched()),
        }
    }

    async fn chain(&self, who: &Principal<'_>, query: ChainQuery) -> Result<ChainPage, String> {
        match self.ask(who, &BackupsCall::Chain(query)).await? {
            BackupsAnswer::Chain(page) => Ok(page),
            _ => Err(mismatched()),
        }
    }

    async fn backup_now(&self, who: &Principal<'_>) -> Result<BackupNow, String> {
        match self.ask(who, &BackupsCall::BackupNow).await? {
            BackupsAnswer::BackupNow(done) => Ok(done),
            _ => Err(mismatched()),
        }
    }

    async fn replicas(&self, who: &Principal<'_>) -> Result<ReplicasView, String> {
        match self.ask(who, &BackupsCall::Replicas).await? {
            BackupsAnswer::Replicas(view) => Ok(view),
            _ => Err(mismatched()),
        }
    }
}

// ---------------------------------------------------------------------------
// The tab
// ---------------------------------------------------------------------------

/// The backups as a tab.
///
/// ```ignore
/// let backups = late.cell(|ctx| ctx.provided::<BackupsHandle, _>().cloned());
/// config = config.panel(BackupsPanel::late(backups).binary(crate::app::APP));
/// ```
pub struct BackupsPanel {
    source: Source,
    binary: String,
}

enum Source {
    /// In this process.
    Local(Late<BackupsHandle>),
    /// Any data side: another process, through the wire.
    Data(Arc<dyn BackupsData>),
}

impl BackupsPanel {
    /// The tab over the handle in `cell`, which the admin fills from the
    /// first request that carries it.
    pub fn late(cell: Late<BackupsHandle>) -> Self {
        Self {
            source: Source::Local(cell),
            binary: "<app>".to_string(),
        }
    }

    /// The tab over any [`BackupsData`]: [`RemoteBackups`] in the
    /// backoffice binary (§7.6).
    pub fn over(data: Arc<dyn BackupsData>) -> Self {
        Self {
            source: Source::Data(data),
            binary: "<app>".to_string(),
        }
    }

    /// The application's binary, in the restore commands the screen shows.
    #[must_use]
    pub fn binary(mut self, name: impl Into<String>) -> Self {
        self.binary = name.into();
        self
    }

    fn data(&self) -> Arc<dyn BackupsData> {
        match &self.source {
            Source::Local(cell) => Arc::new(Local(cell.clone())),
            Source::Data(data) => Arc::clone(data),
        }
    }

    /// The screen; `refused` is what the scheduler said to "Back up now".
    async fn index(
        &self,
        r: &PanelRequest<'_>,
        refused: Option<String>,
    ) -> Result<PanelPage, AdminError> {
        let data = self.data();
        let overview = data.overview(&r.principal).await.map_err(failed)?;
        let query = ChainQuery {
            before: r.param("before").filter(|b| valid_id(b)),
            limit: 20,
        };
        let page = data.chain(&r.principal, query).await.map_err(failed)?;
        let replicas = data.replicas(&r.principal).await.map_err(failed)?;
        let notice = match refused {
            Some(why) => format!("Not queued: {why}"),
            None => notice(r),
        };
        Ok(PanelPage::body(
            "Backups",
            render_index(r, &overview, &page, &replicas, &notice, &self.binary),
        ))
    }
}

#[async_trait]
impl Panel for BackupsPanel {
    fn key(&self) -> &str {
        TAB
    }

    fn label(&self) -> String {
        "Backups".to_string()
    }

    fn serve(&self) -> Option<Arc<dyn PanelServe>> {
        match &self.source {
            Source::Local(_) => Some(BackupsServe::new(self.data()).shared()),
            Source::Data(_) => None,
        }
    }

    fn remote(&self, wire: Arc<dyn PanelWire>) -> Option<Arc<dyn Panel>> {
        Some(Arc::new(
            BackupsPanel::over(Arc::new(RemoteBackups::new(wire))).binary(self.binary.clone()),
        ))
    }

    async fn render(&self, r: PanelRequest<'_>) -> Result<Option<PanelPage>, AdminError> {
        match (r.post, r.path) {
            (false, "") => self.index(&r, None).await.map(Some),
            (true, "backup-now") => {
                let done = self.data().backup_now(&r.principal).await.map_err(failed)?;
                match done {
                    BackupNow::Queued => {
                        Ok(Some(PanelPage::redirect(format!("{}?queued=1", r.url("")))))
                    }
                    // Shown on this answer, not through the query string: a
                    // link must not put words in front of an operator.
                    BackupNow::Refused(why) => self.index(&r, Some(why)).await.map(Some),
                }
            }
            _ => Ok(None),
        }
    }
}

// ---------------------------------------------------------------------------
// The screen
// ---------------------------------------------------------------------------

/// A data side's error, as the admin shows it.
fn failed(e: String) -> AdminError {
    AdminError::Render(brocanth_admin::rsx::Error::custom(e))
}

/// A base backup id: `20261226T180308Z`, and nothing a link could smuggle.
fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 32 && id.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// What the last button did, read back off the redirect: a flag, never
/// text from the link.
fn notice(r: &PanelRequest<'_>) -> String {
    match r.param("queued") {
        Some(_) => "A base backup is queued: it starts within a second, and shows here when it \
                    is complete."
            .to_string(),
        None => String::new(),
    }
}

/// `3h 12m`, `45s`, `2d 4h`.
pub fn human_duration(secs: u64) -> String {
    let (d, h, m, s) = (secs / 86_400, secs / 3600 % 24, secs / 60 % 60, secs % 60);
    match (d, h, m) {
        (0, 0, 0) => format!("{s}s"),
        (0, 0, _) => format!("{m}m {s}s"),
        (0, _, _) => format!("{h}h {m}m"),
        _ => format!("{d}d {h}h"),
    }
}

fn card(title: &str, body: &str) -> String {
    format!(
        "<section class=\"{card}\" style=\"padding:1rem;margin-bottom:1rem\"><h2>{title}</h2>{body}</section>",
        card = parts::card(),
        title = escape(title),
    )
}

fn dl(items: &[(&str, String)]) -> String {
    let mut out = String::from("<dl>");
    for (term, value) in items {
        let _ = write!(out, "<dt>{}</dt><dd>{value}</dd>", escape(term));
    }
    out.push_str("</dl>");
    out
}

fn alert(text: &str) -> String {
    format!(
        "<p role=\"alert\" class=\"{}\">{}</p>",
        parts::muted(),
        escape(text)
    )
}

fn render_index(
    r: &PanelRequest<'_>,
    o: &BackupsOverview,
    page: &ChainPage,
    replicas: &ReplicasView,
    notice: &str,
    binary: &str,
) -> String {
    let mut html = String::new();
    if !notice.is_empty() {
        html.push_str(&format!(
            "<p role=\"status\" class=\"{}\">{}</p>",
            parts::muted(),
            escape(notice)
        ));
    }
    match &o.state {
        RunState::Running => {}
        RunState::Waiting => html.push_str(&alert(
            "The backups have not started in this process yet. They start with the application.",
        )),
        RunState::Off(why) => html.push_str(&alert(&format!("The backups do not run here: {why}"))),
        RunState::Stopped => {
            html.push_str(&alert("The backups stopped: the application shuts down."))
        }
    }
    if o.fenced {
        html.push_str(&alert(
            "Fenced: the store holds a later timeline, so another server took this chain over. \
             Archiving and base backups stopped, and /readyz fails with `fenced`. Stop this \
             instance, and rebuild it from the store with `db-recover --latest` on a new volume.",
        ));
    }
    if let Some(chain) = &o.chain {
        html.push_str(&format!(
            "<p class=\"{}\">Chain <code>{}</code></p>",
            parts::muted(),
            escape(chain)
        ));
    }

    // The recovery window.
    let window = match (&o.window, &o.listing_error) {
        (_, Some(e)) => alert(&format!("The store could not be listed: {e}")),
        (Some(w), None) => {
            let end = w.end.as_deref().unwrap_or("no segment");
            let mut body = dl(&[
                ("From", escape(&w.from)),
                ("To the end of", format!("<code>{}</code>", escape(end))),
                (
                    "Oldest base backup",
                    format!("<code>{}</code>", escape(&w.oldest)),
                ),
                ("Missing segments", w.missing.to_string()),
            ]);
            if let Some(gap) = &w.gap {
                body.push_str(&alert(&format!(
                    "Gap: {gap} is missing. A restore from {} stops before it; a restore from a \
                     later base backup reaches past it.",
                    w.oldest
                )));
            }
            body
        }
        (None, None) if o.state == RunState::Running => {
            alert("No base backup is complete yet: the application takes one at its start.")
        }
        (None, None) => String::new(),
    };
    if !window.is_empty() {
        html.push_str(&card("Recovery window", &window));
    }

    // The newest base backup and the scheduler.
    if let Some(b) = &o.base {
        let newest = match &b.newest {
            Some(n) => format!("<code>{}</code>", escape(&n.id)),
            None => "none yet".to_string(),
        };
        let age = b
            .newest_age_secs
            .map_or_else(|| "-".to_string(), human_duration);
        let state = if b.running {
            "a base backup runs now"
        } else if b.requested {
            "one is queued"
        } else {
            "waiting for the next"
        };
        let mut items = vec![
            ("Newest", newest),
            ("Age", age),
            ("Now", state.to_string()),
            (
                "Last run took",
                b.last_duration_secs
                    .map_or_else(|| "-".to_string(), human_duration),
            ),
            ("Completed since the start", b.completed_total.to_string()),
            ("Failures since the start", b.failures_total.to_string()),
        ];
        if let Some(f) = &o.facts {
            items.push(("Every", human_duration(f.every_secs)));
            items.push((
                "Retention",
                format!(
                    "{} days, at least {} base backups",
                    f.retain_days, f.retain_min
                ),
            ));
        }
        let mut body = dl(&items);
        if let Some(e) = &b.last_error {
            body.push_str(&alert(&format!("Last error: {e}")));
        }
        if r.can_act && !b.running && !b.requested {
            body.push_str(&format!(
                "<form method=\"post\" action=\"{action}\"><p class=\"{bar}\">\
                 <button class=\"{primary}\" type=\"submit\">Back up now</button></p></form>",
                action = escape(&r.url("backup-now")),
                bar = parts::bar(),
                primary = parts::button_primary(),
            ));
        }
        html.push_str(&card("Base backups", &body));
    }

    // The archiver.
    if let Some(a) = &o.archiver {
        let lag_limit = o.facts.as_ref().map(|f| f.max_archive_lag_secs);
        let lag = match lag_limit {
            Some(limit) if a.lag_secs > limit => format!(
                "{} (past max_archive_lag, {})",
                human_duration(a.lag_secs),
                human_duration(limit)
            ),
            _ => human_duration(a.lag_secs),
        };
        let last = match (&a.last_archived, a.last_archived_secs_ago) {
            (Some(name), Some(ago)) => {
                format!("<code>{}</code>, {} ago", escape(name), human_duration(ago))
            }
            (Some(name), None) => format!("<code>{}</code>", escape(name)),
            _ => "none since the start".to_string(),
        };
        let mut body = dl(&[
            ("State", escape(&a.state)),
            ("Timeline", a.timeline.to_string()),
            ("Last segment", last),
            ("Lag", escape(&lag)),
            (
                "Spool",
                format!("{} file(s), {}", a.spool_files, bytes(a.spool_bytes)),
            ),
            ("Archived since the start", a.archived_total.to_string()),
            ("Failures since the start", a.failures_total.to_string()),
        ]);
        if let Some(reason) = &a.reason {
            body.push_str(&alert(reason));
        }
        if let Some(e) = &a.last_error {
            body.push_str(&alert(&format!("Last error: {e}")));
        }
        html.push_str(&card("WAL archiver", &body));
    }

    if let Some(f) = &o.facts {
        let body = if f.encryption == "none" {
            "<p>none: the backups are not encrypted (`encryption = \"none\"`).</p>".to_string()
        } else {
            format!(
                "<p>{}</p><p class=\"{}\">Fingerprints of the recipients' public keys. The \
                 identity that decrypts stays off this host.</p>",
                escape(&format!("age, to {}", f.recipients.join(", "))),
                parts::muted()
            )
        };
        html.push_str(&card("Encryption", &body));
    }

    // The chain.
    if o.state == RunState::Running {
        html.push_str(&chain_table(r, page));
        html.push_str(&replicas_card(replicas));
    }

    // How to restore.
    html.push_str(&card(
        "Restore",
        &format!(
            "<p>A restore stops the application, so it is a command, not a button. Run it on \
             the host, where the identity file is:</p><pre class=\"{mono}\">{cmds}</pre>\
             <p class=\"{muted}\">The old cluster stays as <code>data.before-&lt;time&gt;/</code>. \
             See docs/modules/db-embedded-backup.md.</p>",
            mono = parts::mono(),
            muted = parts::muted(),
            cmds = escape(&format!(
                "{binary} db-backups\n\
                 {binary} db-recover --to <RFC 3339 time> --identity-file <file>\n\
                 {binary} db-recover --latest --identity-file <file>\n\
                 {binary} db-backup-verify --identity-file <file>"
            )),
        ),
    ));
    html
}

/// The streaming standbys: one row per slot (§4.2).
fn replicas_card(view: &ReplicasView) -> String {
    let mut body = String::new();
    if let Some(error) = &view.error {
        body.push_str(&alert(&format!("The slots could not be read: {error}")));
    } else if view.slots.is_empty() {
        body.push_str(&format!(
            "<div class=\"{}\">No streaming standby: this server has no replication slot. \
             A standby fed from the store needs none.</div>",
            parts::empty()
        ));
    } else {
        let (th, td) = (parts::th(), parts::td());
        let mut rows = String::new();
        for s in &view.slots {
            let state = if !s.invalidation_reason.is_empty() || s.wal_status == "lost" {
                format!(
                    "invalidated ({}): the standby reads from the store, and makes its slot \
                     again",
                    if s.invalidation_reason.is_empty() {
                        "lost"
                    } else {
                        &s.invalidation_reason
                    }
                )
            } else if s.active {
                "streaming".to_string()
            } else {
                "disconnected: the slot keeps its WAL".to_string()
            };
            let lag = match (s.replay_lag_bytes, s.replay_lag_ms) {
                (Some(b), Some(ms)) => format!("{} ({} ms)", bytes(b), ms),
                (Some(b), None) => bytes(b),
                _ => "-".to_string(),
            };
            let _ = write!(
                rows,
                "<tr><td class=\"{td}\"><code>{slot}</code></td><td class=\"{td}\">{client}</td>\
                 <td class=\"{td}\">{state}</td><td class=\"{td}\">{status}</td>\
                 <td class=\"{td}\">{held}</td><td class=\"{td}\">{lag}</td></tr>",
                slot = escape(&s.slot),
                client = escape(s.client.as_deref().unwrap_or("-")),
                state = escape(&state),
                status = escape(&s.wal_status),
                held = s.retained_bytes.map_or_else(|| "-".to_string(), bytes),
                lag = escape(&lag),
            );
        }
        let _ = write!(
            body,
            "<table class=\"{table}\"><thead><tr><th class=\"{th}\">Slot</th>\
             <th class=\"{th}\">Standby</th><th class=\"{th}\">State</th>\
             <th class=\"{th}\">WAL status</th><th class=\"{th}\">WAL held</th>\
             <th class=\"{th}\">Replay lag</th></tr></thead><tbody>{rows}</tbody></table>\
             <p class=\"{muted}\">A slot keeps at most <code>max_slot_wal_keep_size</code> of \
             WAL for a standby that does not read it, then Postgres invalidates it.</p>",
            table = parts::table(),
            muted = parts::muted(),
        );
    }
    card("Replicas", &body)
}

fn chain_table(r: &PanelRequest<'_>, page: &ChainPage) -> String {
    let mut body = String::new();
    if page.rows.is_empty() {
        body.push_str(&format!(
            "<div class=\"{}\">No complete base backup on this page.</div>",
            parts::empty()
        ));
    } else {
        let th = parts::th();
        let td = parts::td();
        let mut rows = String::new();
        for b in &page.rows {
            let keys = if b.encryption == "none" {
                "none".to_string()
            } else {
                b.recipients.join(", ")
            };
            let _ = write!(
                rows,
                "<tr><td class=\"{td}\"><code>{id}</code></td><td class=\"{td}\">{tl}</td>\
                 <td class=\"{td}\">{start}</td><td class=\"{td}\">{took}</td>\
                 <td class=\"{td}\">{plain} / {stored}</td>\
                 <td class=\"{td}\"><code>{slsn}</code> to <code>{elsn}</code></td>\
                 <td class=\"{td}\"><code>{keys}</code></td></tr>",
                id = escape(&b.id),
                tl = b.timeline,
                start = escape(&b.start_time),
                took = b
                    .duration_secs
                    .map_or_else(|| "-".to_string(), human_duration),
                plain = bytes(b.plain_bytes),
                stored = bytes(b.stored_bytes),
                slsn = escape(&b.start_lsn),
                elsn = escape(&b.stop_lsn),
                keys = escape(&keys),
            );
        }
        let _ = write!(
            body,
            "<table class=\"{table}\"><thead><tr><th class=\"{th}\">Base backup</th>\
             <th class=\"{th}\">Timeline</th><th class=\"{th}\">Started</th>\
             <th class=\"{th}\">Took</th><th class=\"{th}\">Size / stored</th>\
             <th class=\"{th}\">LSN range</th><th class=\"{th}\">Recipients</th></tr></thead>\
             <tbody>{rows}</tbody></table>",
            table = parts::table(),
        );
    }
    for id in &page.incomplete {
        body.push_str(&format!(
            "<p class=\"{}\">Incomplete: <code>{}</code> has no backup.json: one that runs now, \
             or one cut short; retention deletes it after the next base backup.</p>",
            parts::muted(),
            escape(id)
        ));
    }
    for (id, why) in &page.damaged {
        body.push_str(&alert(&format!(
            "Damaged: {id}: {why}; retention keeps it."
        )));
    }
    if let Some(next) = &page.next {
        body.push_str(&format!(
            "<p class=\"{bar}\"><a class=\"{action}\" href=\"{href}\">Older</a></p>",
            bar = parts::bar(),
            action = parts::action(),
            href = escape(&format!("{}?before={}", r.url(""), next)),
        ));
    }
    card("Chain", &body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_read_in_two_units() {
        assert_eq!(human_duration(45), "45s");
        assert_eq!(human_duration(125), "2m 5s");
        assert_eq!(human_duration(3 * 3600 + 12 * 60), "3h 12m");
        assert_eq!(human_duration(2 * 86_400 + 4 * 3600), "2d 4h");
    }

    #[test]
    fn a_base_backup_id_is_letters_and_digits() {
        assert!(valid_id("20261226T180308Z"));
        assert!(!valid_id(""));
        assert!(!valid_id("x\"><script>"));
    }
}
