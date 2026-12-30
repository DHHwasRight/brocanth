//! The queue, as a tab in `brocanth-admin`.
//!
//! Six screens, shaped like Sidekiq's because Sidekiq settled what an
//! operator wants to see: how much is waiting, what is running, what failed
//! and will be tried again, what was scheduled, and what gave up.
//!
//! # Why this lives here and not in the admin
//!
//! `brocanth-admin` has four dependencies and no SQL driver. A jobs panel
//! written there would drag the queue into every application with a
//! backoffice. So the admin owns the seam -- [`Panel`] -- and the crate that
//! owns the data owns the screens, behind an `admin` feature that is off.
//! A worker process links none of this, not even a template.
//!
//! # What is not here
//!
//! **The graph is conditional.** Sidekiq's dashboard plots throughput over
//! time, and a queue that deletes the row when the job succeeds has no
//! history to plot. So the History tab appears only when the queue behind
//! the panel answers
//! [`has_history`](brocanth_queue::Inspect::has_history) — a seven day
//! archive, in `brocanth-queue`'s case. A queue that keeps nothing shows
//! no tab, rather than a chart of zeroes that reads like an outage.
//!
//! What it plots is **settles, not executions**. Delivery is at least
//! once, so a job that ran, had its effect, then lost its lease and was
//! retried leaves one row. It is a lower bound on what ran, and the screen
//! says so, because the wrong reading is the one somebody reaches for
//! during the incident the history exists for.
//!
//! **No pause.** Sidekiq can stop a queue being drained. Here that would
//! mean a predicate on the claim -- the hottest statement there is -- and a
//! second kind of state for a worker to misread. It is worth doing and it
//! is worth doing deliberately.
//!
//! # It does not know which queue it has
//!
//! The screens are written against [`Inspect`], the read side every queue
//! in this workspace implements, and the panel holds
//! `Arc<dyn DynInspect>`. So the same six screens serve this crate's
//! `Queue` and `brocanth-queue`, and an application that moves its jobs
//! from one to the other keeps its backoffice unchanged.
//!
//! There is no worker table behind the Busy screen, on either queue. A
//! worker is known by the jobs it holds, so one holding nothing is
//! invisible, which is correct: there is nothing to show about it and
//! nothing to do to it.
//!
//! # The data contract
//!
//! The screens read and act through [`JobsData`] (docs/backoffice.md
//! §7.6): in this process over the queue's [`Inspect`] side, or over the
//! backoffice wire ([`RemoteJobs`], answered by [`JobsServe`]). Every read
//! needs `<key>.read` on the data side; each button needs `<key>.edit`.
//!
//! # The outbox dead letter
//!
//! A job [`Enqueue::in_tx`](crate::queue::Enqueue::in_tx) wrote that the
//! relay could not deliver is in a second dead letter, `queue_outbox_dead`
//! (`brocanth-queue` DECISIONS Part 4). The Outbox tab lists it, with a
//! Retry button that puts the job back in the outbox and a Delete button.
//! The tab is there only when the panel has an outbox: a queue on the
//! memory backend has none.
//!
//! # Every button is a POST
//!
//! Retrying and deleting change something, so they are forms rather than
//! links: a crawler, a prefetching browser or a pasted URL must not be able
//! to fire them. The admin asks the policy for
//! [`Action::ActOnPanel`](brocanth_admin::policy::Action::ActOnPanel)
//! before this code runs, and a reader who may see the tab but not press
//! its buttons gets the tables with the last column missing.
//!
//! Each form also carries `dp-post`, with `dp-target="closest tr"` and
//! `dp-swap="delete"`. With dp-swap on the page, a button posts in the
//! background and its row leaves the table; the page does not reload. The
//! answer is still the 303 below, which the script does not follow for a
//! `delete` swap. With no script, the form posts and the redirect reloads
//! the screen, as before.

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use brocanth_admin::admin::AdminError;
use brocanth_admin::panel::remote::{PanelServe, PanelWire};
use brocanth_admin::panel::{Panel, PanelPage, PanelRequest};
use brocanth_admin::policy::{Level, Principal};
use brocanth_admin::view::render;
// `DynInspect` and not `Inspect`: both carry the same method names, every
// implementor has both through the blanket impl, and a panel chooses its
// queue at run time. Importing the pair makes every call ambiguous.
use brocanth_queue::{
    Backlog, Bucket, DeadId, DynInspect, DynOutboxInspect, Finished, JobId, JobRow, OutboxError,
    Page, QueueDepth, Stats, View,
};
use serde::{Deserialize, Serialize};

/// The panel's stylesheet, built from `style/panel.css`. Inlined by the
/// tab strip, which every screen draws. See `style/README.md`.
pub(crate) const STYLE: &str = include_str!("admin.css");

/// How many rows a screen shows. No paging yet: the screens that can grow
/// without bound are the dead letter and the retry set, and both are
/// ordered so the rows that matter are first.
const LIMIT: u32 = 100;

/// How long a job may be held before the Busy screen says so.
///
/// It replaces a heartbeat column, and is a weaker signal on purpose.
/// Neither queue has a worker roster to go quiet: a lease is the proof a
/// worker is alive, and a lease that runs out puts the job back on the
/// ready list by itself. So the thing left worth flagging is a job that is
/// genuinely taking too long, which no queue can tell apart from a slow
/// one — only the person reading can.
const LONG_RUNNING: Duration = Duration::from_secs(5 * 60);

/// How far back the History screen looks, and how wide its bars are.
///
/// A day in hours. Wider than the archive's retention would draw bars for
/// days that were dropped, and the chart would say the queue went quiet
/// when all that happened was a partition being deleted.
const HISTORY_WINDOW: Duration = Duration::from_secs(24 * 60 * 60);
const HISTORY_BUCKET: Bucket = Bucket::Hour;

/// What the jobs tab reads and does (docs/backoffice.md §7.6, P1).
///
/// In this process it runs on the queue's [`Inspect`](brocanth_queue::Inspect)
/// side; [`RemoteJobs`] sends it over the backoffice wire, and
/// [`JobsServe`] answers it there. `who` is the request's principal: the
/// wire turns it into the claim the data side checks.
#[async_trait]
pub trait JobsData: Send + Sync + 'static {
    /// Whether the queue keeps a history of finished jobs.
    ///
    /// # Errors
    ///
    /// The failure as text, with a `help:` line.
    async fn has_history(&self, who: &Principal<'_>) -> Result<bool, String>;

    /// The dashboard: the counts and each queue's depths.
    ///
    /// # Errors
    ///
    /// The failure as text.
    async fn overview(&self, who: &Principal<'_>) -> Result<JobsOverview, String>;

    /// The first `limit` jobs in one derived state.
    ///
    /// # Errors
    ///
    /// The failure as text.
    async fn jobs(
        &self,
        who: &Principal<'_>,
        view: View,
        limit: u32,
    ) -> Result<Vec<JobRow>, String>;

    /// The first `limit` rows of the dead letter.
    ///
    /// # Errors
    ///
    /// The failure as text.
    async fn dead(
        &self,
        who: &Principal<'_>,
        limit: u32,
    ) -> Result<Vec<brocanth_queue::DeadRow>, String>;

    /// What finished since `since`, per `bucket`.
    ///
    /// # Errors
    ///
    /// The failure as text.
    async fn finished(
        &self,
        who: &Principal<'_>,
        since: SystemTime,
        bucket: Bucket,
    ) -> Result<Vec<Finished>, String>;

    /// Presses one button.
    ///
    /// # Errors
    ///
    /// The failure as text.
    async fn act(&self, who: &Principal<'_>, act: JobsAct) -> Result<(), String>;

    /// Whether the queue has an outbox, whose dead letter the Outbox tab
    /// lists. No by default.
    ///
    /// # Errors
    ///
    /// The failure as text.
    async fn has_outbox(&self, _who: &Principal<'_>) -> Result<bool, String> {
        Ok(false)
    }

    /// The first `limit` rows of the outbox's dead letter.
    ///
    /// # Errors
    ///
    /// The failure as text. By default, that there is no outbox.
    async fn outbox_dead(
        &self,
        _who: &Principal<'_>,
        _limit: u32,
    ) -> Result<Vec<brocanth_queue::DeadRow>, String> {
        Err(NO_OUTBOX.to_string())
    }
}

/// What an outbox call answers when the queue has no outbox.
const NO_OUTBOX: &str = "this queue has no outbox\n\
                         help: the outbox is in Postgres; a queue on the memory backend has none";

/// The dashboard's numbers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobsOverview {
    /// The counts over every queue.
    pub stats: Stats,
    /// Each queue's depths.
    pub depths: Vec<QueueDepth>,
    /// What waits in the outbox for a relay. `None` when the queue has no
    /// outbox; absent on the wire from an older application.
    #[serde(default)]
    pub outbox: Option<Backlog>,
}

/// One button of the jobs tab.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum JobsAct {
    /// Runs a waiting job now.
    RunNow(JobId),
    /// Deletes a waiting job.
    Discard(JobId),
    /// Puts a dead job back on its queue.
    Requeue(DeadId),
    /// Deletes a dead job.
    Forget(DeadId),
    /// Puts a job from the outbox's dead letter back in the outbox.
    OutboxRequeue(DeadId),
    /// Deletes a job from the outbox's dead letter.
    OutboxForget(DeadId),
}

/// One call of [`JobsData`], as the wire carries it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum JobsCall {
    /// [`JobsData::has_history`]. Needs `read`.
    HasHistory,
    /// [`JobsData::overview`]. Needs `read`.
    Overview,
    /// [`JobsData::jobs`]. Needs `read`.
    Jobs {
        /// The derived state.
        view: View,
        /// The most rows.
        limit: u32,
    },
    /// [`JobsData::dead`]. Needs `read`.
    Dead {
        /// The most rows.
        limit: u32,
    },
    /// [`JobsData::finished`]. Needs `read`.
    Finished {
        /// Where the window starts.
        since: SystemTime,
        /// How wide each count is.
        bucket: Bucket,
    },
    /// [`JobsData::act`]. Needs `edit`.
    Act(JobsAct),
    /// [`JobsData::has_outbox`]. Needs `read`.
    HasOutbox,
    /// [`JobsData::outbox_dead`]. Needs `read`.
    OutboxDead {
        /// The most rows.
        limit: u32,
    },
}

impl JobsCall {
    /// The level the call needs on the tab.
    pub fn level(&self) -> Level {
        match self {
            JobsCall::Act(_) => Level::Edit,
            _ => Level::Read,
        }
    }
}

/// What a [`JobsCall`] answers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum JobsAnswer {
    /// To `HasHistory`.
    History(bool),
    /// To `Overview`.
    Overview(JobsOverview),
    /// To `Jobs`.
    Jobs(Vec<JobRow>),
    /// To `Dead` and to `OutboxDead`.
    Dead(Vec<brocanth_queue::DeadRow>),
    /// To `Finished`.
    Finished(Vec<Finished>),
    /// To `Act`.
    Done,
    /// To `HasOutbox`.
    Outbox(bool),
}

/// The queue's read side, in this process.
struct Inspected {
    queue: Arc<dyn DynInspect>,
    outbox: OutboxSide,
}

/// Where the panel finds the outbox's dead letter.
enum OutboxSide {
    /// The queue has no outbox.
    None,
    /// This one.
    Here(Arc<dyn DynOutboxInspect>),
    /// The outbox of a queue that arrives later: see [`JobsPanel::late`].
    Late(brocanth_admin::late::Late<crate::Queue>),
}

impl OutboxSide {
    fn get(&self) -> Option<Arc<dyn DynOutboxInspect>> {
        match self {
            OutboxSide::None => None,
            OutboxSide::Here(outbox) => Some(Arc::clone(outbox)),
            OutboxSide::Late(cell) => cell.get().and_then(crate::Queue::outbox_reader),
        }
    }

    fn require(&self) -> Result<Arc<dyn DynOutboxInspect>, String> {
        self.get().ok_or_else(|| NO_OUTBOX.to_string())
    }
}

fn queue_failed(e: brocanth_queue::BackendError) -> String {
    format!("the queue failed: {e}")
}

fn outbox_failed(e: OutboxError) -> String {
    format!("the outbox failed: {e}")
}

#[async_trait]
impl JobsData for Inspected {
    async fn has_history(&self, _who: &Principal<'_>) -> Result<bool, String> {
        Ok(self.queue.has_history())
    }

    async fn overview(&self, _who: &Principal<'_>) -> Result<JobsOverview, String> {
        // Two statements and not five: the counts are one aggregate and
        // the per-queue table is one grouping.
        let outbox = match self.outbox.get() {
            Some(outbox) => Some(outbox.backlog().await.map_err(outbox_failed)?),
            None => None,
        };
        Ok(JobsOverview {
            stats: self.queue.stats().await.map_err(queue_failed)?,
            depths: self.queue.depths().await.map_err(queue_failed)?,
            outbox,
        })
    }

    async fn jobs(
        &self,
        _who: &Principal<'_>,
        view: View,
        limit: u32,
    ) -> Result<Vec<JobRow>, String> {
        self.queue
            .list(view, Page::first(limit))
            .await
            .map_err(queue_failed)
    }

    async fn dead(
        &self,
        _who: &Principal<'_>,
        limit: u32,
    ) -> Result<Vec<brocanth_queue::DeadRow>, String> {
        self.queue
            .dead(Page::first(limit))
            .await
            .map_err(queue_failed)
    }

    async fn finished(
        &self,
        _who: &Principal<'_>,
        since: SystemTime,
        bucket: Bucket,
    ) -> Result<Vec<Finished>, String> {
        self.queue
            .finished(since, bucket)
            .await
            .map_err(queue_failed)
    }

    async fn act(&self, _who: &Principal<'_>, act: JobsAct) -> Result<(), String> {
        let queue = &self.queue;
        match act {
            JobsAct::RunNow(id) => queue.run_now(&id).await.map(drop).map_err(queue_failed),
            JobsAct::Discard(id) => queue.discard(&id).await.map(drop).map_err(queue_failed),
            JobsAct::Requeue(id) => queue.requeue(&id).await.map(drop).map_err(queue_failed),
            JobsAct::Forget(id) => queue.forget(&id).await.map(drop).map_err(queue_failed),
            // A second press finds nothing and is not an error, as for a
            // job: the row left on the first one.
            JobsAct::OutboxRequeue(id) => {
                let outbox = self.outbox.require()?;
                outbox.requeue(&id).await.map(drop).map_err(outbox_failed)
            }
            JobsAct::OutboxForget(id) => {
                let outbox = self.outbox.require()?;
                outbox.forget(&id).await.map(drop).map_err(outbox_failed)
            }
        }
    }

    async fn has_outbox(&self, _who: &Principal<'_>) -> Result<bool, String> {
        Ok(self.outbox.get().is_some())
    }

    async fn outbox_dead(
        &self,
        _who: &Principal<'_>,
        limit: u32,
    ) -> Result<Vec<brocanth_queue::DeadRow>, String> {
        self.outbox
            .require()?
            .dead(Page::first(limit))
            .await
            .map_err(outbox_failed)
    }
}

/// The data side of the jobs tab on the backoffice wire: decodes a
/// [`JobsCall`] and runs it on a [`JobsData`].
pub struct JobsServe(Arc<dyn JobsData>);

impl JobsServe {
    /// Serves `data`.
    pub fn new(data: Arc<dyn JobsData>) -> JobsServe {
        JobsServe(data)
    }

    /// As the wire server takes it.
    pub fn shared(self) -> Arc<dyn PanelServe> {
        Arc::new(self)
    }
}

impl std::fmt::Debug for JobsServe {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("JobsServe")
    }
}

fn decode(call: &str) -> Result<JobsCall, String> {
    serde_json::from_str(call).map_err(|e| format!("a jobs call did not decode: {e}"))
}

#[async_trait]
impl PanelServe for JobsServe {
    fn level(&self, call: &str) -> Result<Level, String> {
        decode(call).map(|call| call.level())
    }

    async fn serve(&self, who: &Principal<'_>, call: &str) -> Result<String, String> {
        let data = &self.0;
        let answer = match decode(call)? {
            JobsCall::HasHistory => JobsAnswer::History(data.has_history(who).await?),
            JobsCall::Overview => JobsAnswer::Overview(data.overview(who).await?),
            JobsCall::Jobs { view, limit } => JobsAnswer::Jobs(data.jobs(who, view, limit).await?),
            JobsCall::Dead { limit } => JobsAnswer::Dead(data.dead(who, limit).await?),
            JobsCall::Finished { since, bucket } => {
                JobsAnswer::Finished(data.finished(who, since, bucket).await?)
            }
            JobsCall::Act(act) => {
                data.act(who, act).await?;
                JobsAnswer::Done
            }
            JobsCall::HasOutbox => JobsAnswer::Outbox(data.has_outbox(who).await?),
            JobsCall::OutboxDead { limit } => JobsAnswer::Dead(data.outbox_dead(who, limit).await?),
        };
        serde_json::to_string(&answer).map_err(|e| format!("a jobs answer did not encode: {e}"))
    }
}

/// The jobs tab's data in another process, through the backoffice wire.
pub struct RemoteJobs {
    wire: Arc<dyn PanelWire>,
    tab: String,
}

impl RemoteJobs {
    /// The queue behind `wire`, for the tab at `tab`.
    pub fn new(wire: Arc<dyn PanelWire>, tab: impl Into<String>) -> RemoteJobs {
        RemoteJobs {
            wire,
            tab: tab.into(),
        }
    }

    async fn ask(&self, who: &Principal<'_>, call: &JobsCall) -> Result<JobsAnswer, String> {
        let text =
            serde_json::to_string(call).map_err(|e| format!("a jobs call did not encode: {e}"))?;
        let answer = self.wire.send(who, &self.tab, text).await?;
        serde_json::from_str(&answer).map_err(|e| format!("a jobs answer did not decode: {e}"))
    }
}

impl std::fmt::Debug for RemoteJobs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteJobs")
            .field("tab", &self.tab)
            .finish()
    }
}

fn mismatch(call: &str) -> String {
    format!("the data side did not answer `{call}` with its rows")
}

#[async_trait]
impl JobsData for RemoteJobs {
    async fn has_history(&self, who: &Principal<'_>) -> Result<bool, String> {
        match self.ask(who, &JobsCall::HasHistory).await? {
            JobsAnswer::History(history) => Ok(history),
            _ => Err(mismatch("has_history")),
        }
    }

    async fn overview(&self, who: &Principal<'_>) -> Result<JobsOverview, String> {
        match self.ask(who, &JobsCall::Overview).await? {
            JobsAnswer::Overview(overview) => Ok(overview),
            _ => Err(mismatch("overview")),
        }
    }

    async fn jobs(
        &self,
        who: &Principal<'_>,
        view: View,
        limit: u32,
    ) -> Result<Vec<JobRow>, String> {
        match self.ask(who, &JobsCall::Jobs { view, limit }).await? {
            JobsAnswer::Jobs(rows) => Ok(rows),
            _ => Err(mismatch("jobs")),
        }
    }

    async fn dead(
        &self,
        who: &Principal<'_>,
        limit: u32,
    ) -> Result<Vec<brocanth_queue::DeadRow>, String> {
        match self.ask(who, &JobsCall::Dead { limit }).await? {
            JobsAnswer::Dead(rows) => Ok(rows),
            _ => Err(mismatch("dead")),
        }
    }

    async fn finished(
        &self,
        who: &Principal<'_>,
        since: SystemTime,
        bucket: Bucket,
    ) -> Result<Vec<Finished>, String> {
        match self.ask(who, &JobsCall::Finished { since, bucket }).await? {
            JobsAnswer::Finished(rows) => Ok(rows),
            _ => Err(mismatch("finished")),
        }
    }

    async fn act(&self, who: &Principal<'_>, act: JobsAct) -> Result<(), String> {
        match self.ask(who, &JobsCall::Act(act)).await? {
            JobsAnswer::Done => Ok(()),
            _ => Err(mismatch("act")),
        }
    }

    async fn has_outbox(&self, who: &Principal<'_>) -> Result<bool, String> {
        match self.ask(who, &JobsCall::HasOutbox).await? {
            JobsAnswer::Outbox(outbox) => Ok(outbox),
            _ => Err(mismatch("has_outbox")),
        }
    }

    async fn outbox_dead(
        &self,
        who: &Principal<'_>,
        limit: u32,
    ) -> Result<Vec<brocanth_queue::DeadRow>, String> {
        match self.ask(who, &JobsCall::OutboxDead { limit }).await? {
            JobsAnswer::Dead(rows) => Ok(rows),
            _ => Err(mismatch("outbox_dead")),
        }
    }
}

/// The queue as a tab.
///
/// ```ignore
/// AdminConfig::new().panel(JobsPanel::new(Arc::new(queue.clone())))
/// ```
pub struct JobsPanel {
    data: Arc<dyn JobsData>,
    /// Whether `data` is in this process, so the wire may serve it.
    local: bool,
    key: String,
    label: String,
    /// When a running job is called out as long running. Only ever used to
    /// colour a row.
    long_running_after: Duration,
}

impl JobsPanel {
    /// The panel, at `jobs`, labelled "Background jobs".
    ///
    /// Takes any queue that implements
    /// [`Inspect`](brocanth_queue::Inspect), which is both this crate's
    /// `Queue` and `brocanth-queue`. It has no Outbox tab:
    /// [`for_queue`](Self::for_queue) and
    /// [`with_outbox`](Self::with_outbox) add one.
    pub fn new(inspect: Arc<dyn DynInspect>) -> Self {
        Self::inspecting(inspect, OutboxSide::None)
    }

    /// The panel over this crate's [`Queue`](crate::Queue), with the Outbox
    /// tab when the queue has an outbox (on Postgres).
    pub fn for_queue(queue: &crate::Queue) -> Self {
        let outbox = match queue.outbox_reader() {
            Some(outbox) => OutboxSide::Here(outbox),
            None => OutboxSide::None,
        };
        Self::inspecting(Arc::new(queue.clone()), outbox)
    }

    /// The panel over any queue and its outbox's dead letter: for a
    /// `brocanth-queue` application, `PgOutbox` beside `PgQueue`.
    pub fn with_outbox(inspect: Arc<dyn DynInspect>, outbox: Arc<dyn DynOutboxInspect>) -> Self {
        Self::inspecting(inspect, OutboxSide::Here(outbox))
    }

    fn inspecting(queue: Arc<dyn DynInspect>, outbox: OutboxSide) -> Self {
        Self::from_data(Arc::new(Inspected { queue, outbox }), true)
    }

    /// The panel over any [`JobsData`]: [`RemoteJobs`] in the backoffice
    /// binary, which reads the queue through the wire (§7.6).
    pub fn over(data: Arc<dyn JobsData>) -> Self {
        Self::from_data(data, false)
    }

    fn from_data(data: Arc<dyn JobsData>, local: bool) -> Self {
        Self {
            data,
            local,
            key: "jobs".to_string(),
            label: "Background jobs".to_string(),
            long_running_after: LONG_RUNNING,
        }
    }

    /// The panel over a queue that arrives later, in `cell`: for a
    /// generated admin, which mounts before the jobs plugin opens its
    /// queue. The admin fills the cell from the first request that carries
    /// the [`Queue`](crate::Queue). Until then each screen says so. The
    /// Outbox tab appears with the queue, when it has an outbox.
    pub fn late(cell: brocanth_admin::late::Late<crate::Queue>) -> Self {
        let outbox = OutboxSide::Late(cell.clone());
        Self::inspecting(Arc::new(LateQueue(cell)), outbox)
    }

    /// A different key, for an application that already has a `jobs` model
    /// or runs two queues.
    #[must_use]
    pub fn at(mut self, key: impl Into<String>) -> Self {
        self.key = key.into();
        self
    }

    /// A different tab label.
    #[must_use]
    pub fn labelled(mut self, label: impl Into<String>) -> Self {
        self.label = label.into();
        self
    }

    /// How long a job may run before the Busy screen calls it out.
    ///
    /// Set it above the slowest job you expect, or the screen cries wolf.
    #[must_use]
    pub fn long_running_after(mut self, after: Duration) -> Self {
        self.long_running_after = after;
        self
    }
}

#[async_trait]
impl Panel for JobsPanel {
    fn key(&self) -> &str {
        &self.key
    }

    fn label(&self) -> String {
        self.label.clone()
    }

    fn serve(&self) -> Option<Arc<dyn PanelServe>> {
        self.local
            .then(|| JobsServe::new(Arc::clone(&self.data)).shared())
    }

    fn remote(&self, wire: Arc<dyn PanelWire>) -> Option<Arc<dyn Panel>> {
        let data = Arc::new(RemoteJobs::new(wire, self.key.clone()));
        Some(Arc::new(Self {
            data,
            local: false,
            key: self.key.clone(),
            label: self.label.clone(),
            long_running_after: self.long_running_after,
        }))
    }

    async fn render(&self, r: PanelRequest<'_>) -> Result<Option<PanelPage>, AdminError> {
        if r.post {
            return self.act(&r).await;
        }
        let screens = [
            "",
            "queues",
            "busy",
            "retries",
            "scheduled",
            "dead",
            "outbox",
            "history",
        ];
        if !screens.contains(&r.path) {
            return Ok(None);
        }
        let shown = self.shown(&r).await;
        match r.path {
            "" | "queues" => self.dashboard(&r, shown).await.map(Some),
            "busy" => self.busy(&r, shown).await.map(Some),
            "retries" => self.waiting(&r, Waiting::Retries, shown).await.map(Some),
            "scheduled" => self.waiting(&r, Waiting::Scheduled, shown).await.map(Some),
            "dead" => self.dead(&r, shown).await.map(Some),
            // Neither is reachable from the tab strip when the queue has
            // none, and each is refused here too: a pasted URL must not
            // render a chart of nothing or a list nothing can fill.
            "outbox" if shown.outbox => self.outbox(&r, shown).await.map(Some),
            "history" if shown.history => self.history(&r, shown).await.map(Some),
            _ => Ok(None),
        }
    }
}

/// The tabs that depend on what the queue has.
#[derive(Clone, Copy)]
struct Shown {
    /// The History tab: the queue keeps finished jobs.
    history: bool,
    /// The Outbox tab: the queue has an outbox.
    outbox: bool,
}

/// Which half of the waiting set a screen is showing.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Waiting {
    Retries,
    Scheduled,
}

impl JobsPanel {
    // ------------------------------------------------------------ screens

    async fn dashboard(&self, r: &PanelRequest<'_>, shown: Shown) -> Result<PanelPage, AdminError> {
        // One call: the counts are one aggregate and the per-queue table is
        // one grouping. The old screen counted the retry and scheduled
        // cards by listing a hundred rows and taking the length, which
        // stopped being true at a hundred and one.
        let JobsOverview {
            stats,
            depths,
            outbox,
        } = self.data.overview(&r.principal).await.map_err(failed)?;

        let ctx = DashboardCtx {
            tabs: self.tabs(r, "", shown),
            counts: vec![
                count("Enqueued", stats.ready, r.url("queues")),
                count("Running", stats.running, r.url("busy")),
                count("Retries", stats.retrying, r.url("retries")),
                count("Scheduled", stats.scheduled, r.url("scheduled")),
                count("Dead", stats.dead, r.url("dead")),
            ],
            oldest: match stats.oldest_ready {
                Some(age) => ago(age),
                None => "nothing waiting".to_string(),
            },
            outbox: outbox.map(|b| match b.oldest {
                Some(age) if b.pending > 0 => {
                    format!("{} waiting for the relay; oldest: {}", b.pending, ago(age))
                }
                _ => "empty".to_string(),
            }),
            queues: depths
                .iter()
                .map(|q| QueueRow {
                    queue: q.queue.clone(),
                    ready: q.ready,
                    running: q.running,
                    scheduled: q.scheduled + q.retrying,
                    latency: match q.oldest_ready {
                        Some(age) => ago(age),
                        None => "—".to_string(),
                    },
                })
                .collect(),
        };
        self.page("Background jobs", &ctx, |ctx, w| {
            use rsx::Template as _;
            crate::admin_templates::dashboard::Dashboard { ctx }.render(w)
        })
    }

    async fn busy(&self, r: &PanelRequest<'_>, shown: Shown) -> Result<PanelPage, AdminError> {
        let rows = self
            .data
            .jobs(&r.principal, View::Running, LIMIT)
            .await
            .map_err(failed)?;
        let ctx = BusyCtx {
            tabs: self.tabs(r, "busy", shown),
            rows: rows.iter().map(|j| self.busy_row(j)).collect(),
        };
        self.page("Busy", &ctx, |ctx, w| {
            use rsx::Template as _;
            crate::admin_templates::busy::Busy { ctx }.render(w)
        })
    }

    async fn waiting(
        &self,
        r: &PanelRequest<'_>,
        which: Waiting,
        shown: Shown,
    ) -> Result<PanelPage, AdminError> {
        let (view, tab, title, empty) = match which {
            Waiting::Retries => (
                View::Retrying,
                "retries",
                "Retries",
                "Nothing failed and is waiting to be tried again.",
            ),
            Waiting::Scheduled => (
                View::Scheduled,
                "scheduled",
                "Scheduled",
                "Nothing is waiting for a later time.",
            ),
        };
        let rows = self
            .data
            .jobs(&r.principal, view, LIMIT)
            .await
            .map_err(failed)?;
        let ctx = WaitingCtx {
            tabs: self.tabs(r, tab, shown),
            title: title.to_string(),
            empty: empty.to_string(),
            can_act: r.can_act,
            rows: rows.iter().map(|j| waiting_row(j, r, tab)).collect(),
        };
        self.page(title, &ctx, |ctx, w| {
            use rsx::Template as _;
            crate::admin_templates::waiting::Waiting { ctx }.render(w)
        })
    }

    async fn dead(&self, r: &PanelRequest<'_>, shown: Shown) -> Result<PanelPage, AdminError> {
        let rows = self.data.dead(&r.principal, LIMIT).await.map_err(failed)?;
        let ctx = DeadCtx {
            tabs: self.tabs(r, "dead", shown),
            title: "Dead".to_string(),
            note: None,
            empty: "Nothing has run out of attempts.".to_string(),
            can_act: r.can_act,
            rows: rows.iter().map(|j| dead_row(j, r, "dead")).collect(),
        };
        self.page("Dead", &ctx, |ctx, w| {
            use rsx::Template as _;
            crate::admin_templates::dead::Dead { ctx }.render(w)
        })
    }

    /// The outbox's dead letter: the Dead screen over another table.
    async fn outbox(&self, r: &PanelRequest<'_>, shown: Shown) -> Result<PanelPage, AdminError> {
        let rows = self
            .data
            .outbox_dead(&r.principal, LIMIT)
            .await
            .map_err(failed)?;
        let ctx = DeadCtx {
            tabs: self.tabs(r, "outbox", shown),
            title: "Outbox".to_string(),
            note: Some(
                "Jobs enqueued in a transaction that the relay could not deliver. \
                 They never reached the queue. Retry puts a job back in the outbox \
                 with a new budget."
                    .to_string(),
            ),
            empty: "The relay delivered every job.".to_string(),
            can_act: r.can_act,
            rows: rows.iter().map(|j| dead_row(j, r, "outbox")).collect(),
        };
        self.page("Outbox", &ctx, |ctx, w| {
            use rsx::Template as _;
            crate::admin_templates::dead::Dead { ctx }.render(w)
        })
    }

    async fn history(&self, r: &PanelRequest<'_>, shown: Shown) -> Result<PanelPage, AdminError> {
        let now = SystemTime::now();
        let since = now - HISTORY_WINDOW;
        let rows = self
            .data
            .finished(&r.principal, since, HISTORY_BUCKET)
            .await
            .map_err(failed)?;

        let width = HISTORY_BUCKET.seconds();
        let slots = (HISTORY_WINDOW.as_secs() / width) as usize;

        // The axis is generated and then filled, rather than drawn from
        // what came back. An hour with no finished job has no row, and a
        // chart that simply omits it is a chart that reads as a quieter
        // day than it was. Both ends floor the same epoch arithmetic, so
        // the two line up whatever the database's time zone is.
        let first = HISTORY_BUCKET.floor(since);
        let mut counts = vec![0u64; slots + 1];
        let mut by_kind: std::collections::BTreeMap<String, u64> = Default::default();
        for f in &rows {
            by_kind
                .entry(f.kind.clone())
                .and_modify(|n| *n += f.count)
                .or_insert(f.count);
            if let Ok(offset) = f.at.duration_since(first) {
                let slot = (offset.as_secs() / width) as usize;
                if let Some(c) = counts.get_mut(slot) {
                    *c += f.count;
                }
            }
        }

        let tallest = counts.iter().copied().max().unwrap_or(0);
        let total: u64 = counts.iter().sum();
        let bars = counts
            .iter()
            .enumerate()
            .map(|(i, &count)| {
                let at = first + Duration::from_secs(i as u64 * width);
                let label = clock_label(at);
                Bar {
                    // Zero stays zero rather than becoming a sliver. An
                    // hour with nothing in it should look like nothing.
                    height: if tallest == 0 || count == 0 {
                        0
                    } else {
                        ((count * 100) / tallest).max(2) as u8
                    },
                    title: format!("{count} at {label}"),
                    // One label every six bars. Twenty-four of them do not
                    // fit, and dropping every other one still does not.
                    label: if i % 6 == 0 { label } else { String::new() },
                    count,
                }
            })
            .collect();

        let mut kinds: Vec<KindRow> = by_kind
            .into_iter()
            .map(|(kind, count)| KindRow {
                share: (count * 100).checked_div(total).unwrap_or(0) as u8,
                kind,
                count,
            })
            .collect();
        kinds.sort_by(|a, b| b.count.cmp(&a.count).then(a.kind.cmp(&b.kind)));

        let ctx = HistoryCtx {
            tabs: self.tabs(r, "history", shown),
            bars,
            kinds,
            total,
            window: format!("the last {}", ago(HISTORY_WINDOW)),
        };
        self.page("History", &ctx, |ctx, w| {
            use rsx::Template as _;
            crate::admin_templates::history::History { ctx }.render(w)
        })
    }

    // ------------------------------------------------------------ buttons

    /// Every POST. The admin has already asked the policy whether this
    /// person may press a button here, so what is left is which button.
    async fn act(&self, r: &PanelRequest<'_>) -> Result<Option<PanelPage>, AdminError> {
        let parts: Vec<&str> = r.path.split('/').collect();
        let back = match parts.as_slice() {
            // The id is passed through as text rather than parsed. It
            // belongs to whichever queue is behind the trait, and one of
            // them tags a row from its delayed table so the button knows
            // which table to act on. Parsing it here would throw that away.
            [screen, id, verb] => {
                if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric()) {
                    return Ok(None);
                }
                let id = (*id).to_string();
                let act = match (*screen, *verb) {
                    ("retries" | "scheduled", "run") => JobsAct::RunNow(JobId(id)),
                    ("retries" | "scheduled", "delete") => JobsAct::Discard(JobId(id)),
                    ("dead", "retry") => JobsAct::Requeue(DeadId(id)),
                    ("dead", "delete") => JobsAct::Forget(DeadId(id)),
                    ("outbox", "retry") => JobsAct::OutboxRequeue(DeadId(id)),
                    ("outbox", "delete") => JobsAct::OutboxForget(DeadId(id)),
                    _ => return Ok(None),
                };
                // A button on a screen the queue does not have is a 404,
                // as the screen is.
                if *screen == "outbox" && !self.data.has_outbox(&r.principal).await.unwrap_or(false)
                {
                    return Ok(None);
                }
                self.data.act(&r.principal, act).await.map_err(failed)?;
                *screen
            }
            _ => return Ok(None),
        };
        // Back to the screen the button was on. A redirect and not a
        // re-render, so a reload does not press it again.
        Ok(Some(PanelPage::redirect(r.url(back))))
    }

    // ------------------------------------------------------------ helpers

    /// Which of the optional tabs this queue has. A queue that cannot say
    /// has neither.
    async fn shown(&self, r: &PanelRequest<'_>) -> Shown {
        Shown {
            history: self.data.has_history(&r.principal).await.unwrap_or(false),
            outbox: self.data.has_outbox(&r.principal).await.unwrap_or(false),
        }
    }

    fn page<C>(
        &self,
        heading: &str,
        ctx: &C,
        view: impl Fn(&C, &mut rsx::Writer<'_>) -> rsx::Result + Send + Sync + 'static,
    ) -> Result<PanelPage, AdminError>
    where
        C: 'static,
    {
        Ok(PanelPage::body(heading, render(&view, ctx)?))
    }

    fn tabs(&self, r: &PanelRequest<'_>, current: &str, shown: Shown) -> TabBar {
        let mut tabs = vec![
            ("", "Dashboard"),
            ("busy", "Busy"),
            ("retries", "Retries"),
            ("scheduled", "Scheduled"),
            ("dead", "Dead"),
        ];
        if shown.outbox {
            tabs.push(("outbox", "Outbox"));
        }
        // Last, and only when there is something to plot.
        if shown.history {
            tabs.push(("history", "History"));
        }
        TabBar {
            tabs: tabs
                .iter()
                .map(|(path, label)| Tab {
                    label: (*label).to_string(),
                    href: r.url(path),
                    // "queues" is the dashboard under another name, so the
                    // first tab stays lit rather than none of them.
                    current: *path == current || (path.is_empty() && current == "queues"),
                })
                .collect(),
        }
    }

    fn busy_row(&self, j: &JobRow) -> BusyRow {
        let held = j.running_for();
        BusyRow {
            job_name: j.kind.clone(),
            queue: j.queue.clone(),
            worker: j.claimed_by.clone().unwrap_or_else(|| "—".to_string()),
            attempt: format!("{} of {}", j.attempt, j.max_attempts),
            running_for: held.map_or("—".to_string(), ago),
            // Not "the worker stopped answering": a lease is the proof a
            // worker is alive and an expired one puts the job back on the
            // ready list by itself. What is left worth flagging is a job
            // that has been held a long time.
            stale: held.is_some_and(|d| d > self.long_running_after),
        }
    }
}

fn waiting_row(j: &JobRow, r: &PanelRequest<'_>, screen: &str) -> WaitingRow {
    WaitingRow {
        job_name: j.kind.clone(),
        queue: j.queue.clone(),
        attempt: format!("{} of {}", j.attempt, j.max_attempts),
        when: in_(j.available_at),
        error: j.last_error.clone(),
        run_href: r.url(&format!("{screen}/{}/run", j.id)),
        delete_href: r.url(&format!("{screen}/{}/delete", j.id)),
    }
}

fn dead_row(j: &brocanth_queue::DeadRow, r: &PanelRequest<'_>, screen: &str) -> DeadRow {
    DeadRow {
        job_name: j.kind.clone(),
        queue: j.queue.clone(),
        attempts: match j.max_attempts {
            Some(max) => format!("{} of {}", j.attempts, max),
            // A row written before the column existed. The screen says so
            // rather than printing "3 of 0".
            None => format!("{}", j.attempts),
        },
        failed: ago(since(j.died_at)),
        error: j.failure.clone(),
        payload: truncate(&String::from_utf8_lossy(&j.payload), 120),
        retry_href: r.url(&format!("{screen}/{}/retry", j.id)),
        delete_href: r.url(&format!("{screen}/{}/delete", j.id)),
    }
}

/// How long ago an instant was, clamped at zero.
///
/// Zero rather than nothing when it is in the future: the queue stamps
/// these with the database's clock and this reads the process's, and the
/// two are not the same clock.
fn since(t: SystemTime) -> Duration {
    SystemTime::now().duration_since(t).unwrap_or_default()
}

fn count(label: &str, value: u64, href: String) -> CountCard {
    CountCard {
        label: label.to_string(),
        value,
        href,
    }
}

/// The queue's errors are not the admin's, and the admin's error type has
/// no arm for them. They arrive as a render failure carrying the text,
/// which is what a screen can actually show somebody.
fn failed(e: String) -> AdminError {
    AdminError::Render(rsx::Error::custom(e))
}

/// "4m" rather than "4 minutes 13 seconds 900 milliseconds". A column, not
/// a sentence.
fn ago(d: Duration) -> String {
    let s = d.as_secs();
    match s {
        0 => "just now".to_string(),
        1..=59 => format!("{s}s"),
        60..=3599 => format!("{}m", s / 60),
        3600..=86_399 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86_400),
    }
}

/// The same, forwards, for a job that has not run yet.
fn in_(t: SystemTime) -> String {
    match t.duration_since(SystemTime::now()) {
        Ok(d) => format!("in {}", ago(d)),
        // Due already, and waiting for a worker rather than for the clock.
        Err(_) => "now".to_string(),
    }
}

/// "14:00", in UTC.
///
/// UTC and not the server's local zone, because the buckets are epoch
/// arithmetic and a label in another zone would disagree with the bar it
/// sits under.
fn clock_label(t: SystemTime) -> String {
    let secs = t
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_secs();
    format!("{:02}:{:02}", (secs / 3600) % 24, (secs / 60) % 60)
}

fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max).collect();
    out.push('…');
    out
}

// ---------------------------------------------------------------------------
// What the templates are given
// ---------------------------------------------------------------------------
//
// Every field is already a string the screen prints. No formatting happens
// in a template, which is what lets somebody replace one without
// reimplementing the duration arithmetic above.

/// The tab strip.
pub struct TabBar {
    /// Every tab, in order.
    pub tabs: Vec<Tab>,
}

/// One tab.
pub struct Tab {
    /// What it says.
    pub label: String,
    /// Where it goes.
    pub href: String,
    /// Whether it is the screen being shown.
    pub current: bool,
}

/// One of the five numbers at the top of the dashboard.
pub struct CountCard {
    /// What it counts.
    pub label: String,
    /// How many.
    pub value: u64,
    /// The screen that lists them.
    pub href: String,
}

/// One queue's depths.
pub struct QueueRow {
    /// Its name.
    pub queue: String,
    /// Jobs that could run now.
    pub ready: u64,
    /// Jobs a worker is holding.
    pub running: u64,
    /// Jobs waiting for their time.
    pub scheduled: u64,
    /// How long the oldest runnable job has waited.
    pub latency: String,
}

/// One bar on the History chart.
pub struct Bar {
    /// The hour it covers, or empty when the axis does not label it.
    pub label: String,
    /// How many finished in it.
    pub count: u64,
    /// Its height as a percentage of the tallest bar, 0 to 100.
    pub height: u8,
    /// The whole fact, for a tooltip.
    pub title: String,
}

/// One job kind's share of the window.
pub struct KindRow {
    /// Its registered kind.
    pub kind: String,
    /// How many finished.
    pub count: u64,
    /// Its share of the total, as a percentage.
    pub share: u8,
}

/// The History screen.
pub struct HistoryCtx {
    /// The tab strip.
    pub tabs: TabBar,
    /// One bar per bucket, oldest first, with the empty ones present.
    pub bars: Vec<Bar>,
    /// What finished, by kind, most first.
    pub kinds: Vec<KindRow>,
    /// How many finished in the whole window.
    pub total: u64,
    /// How far back the screen looked, as a phrase.
    pub window: String,
}

/// The dashboard.
pub struct DashboardCtx {
    /// The tab strip.
    pub tabs: TabBar,
    /// The five numbers.
    pub counts: Vec<CountCard>,
    /// How long the oldest runnable job anywhere has waited.
    pub oldest: String,
    /// What waits in the outbox for a relay, as a sentence. `None` when
    /// the queue has no outbox.
    pub outbox: Option<String>,
    /// One row per queue.
    pub queues: Vec<QueueRow>,
}

/// One row of the busy screen.
pub struct BusyRow {
    /// The job's name.
    pub job_name: String,
    /// Its queue.
    pub queue: String,
    /// Which worker holds it.
    pub worker: String,
    /// "2 of 25".
    pub attempt: String,
    /// How long it has been running.
    pub running_for: String,
    /// Whether that worker has stopped saying it is alive.
    pub stale: bool,
}

/// The busy screen.
pub struct BusyCtx {
    /// The tab strip.
    pub tabs: TabBar,
    /// One row per running job.
    pub rows: Vec<BusyRow>,
}

/// One row of the retries or scheduled screen.
pub struct WaitingRow {
    /// The job's name.
    pub job_name: String,
    /// Its queue.
    pub queue: String,
    /// "2 of 25".
    pub attempt: String,
    /// "in 4m".
    pub when: String,
    /// Why the last attempt failed, for a retry.
    pub error: Option<String>,
    /// Where the Run now button posts.
    pub run_href: String,
    /// Where the Delete button posts.
    pub delete_href: String,
}

/// The retries or scheduled screen.
pub struct WaitingCtx {
    /// The tab strip.
    pub tabs: TabBar,
    /// "Retries" or "Scheduled".
    pub title: String,
    /// What to say when there are none.
    pub empty: String,
    /// Whether to draw the buttons.
    pub can_act: bool,
    /// The rows.
    pub rows: Vec<WaitingRow>,
}

/// One row of the dead letter.
pub struct DeadRow {
    /// The job's name.
    pub job_name: String,
    /// Its queue.
    pub queue: String,
    /// "25 of 25".
    pub attempts: String,
    /// How long ago it gave up.
    pub failed: String,
    /// The last error.
    pub error: String,
    /// The payload, shortened.
    pub payload: String,
    /// Where the Retry button posts.
    pub retry_href: String,
    /// Where the Delete button posts.
    pub delete_href: String,
}

/// The dead letter screen: the queue's, or the outbox's.
pub struct DeadCtx {
    /// The tab strip.
    pub tabs: TabBar,
    /// "Dead" or "Outbox".
    pub title: String,
    /// A line under the heading that says what the rows are.
    pub note: Option<String>,
    /// What to say when there are none.
    pub empty: String,
    /// Whether to draw the buttons.
    pub can_act: bool,
    /// The rows.
    pub rows: Vec<DeadRow>,
}

/// A queue that arrives after the admin was built, found when a screen
/// asks.
struct LateQueue(brocanth_admin::late::Late<crate::Queue>);

impl LateQueue {
    fn queue(&self) -> Result<&crate::Queue, brocanth_queue::BackendError> {
        self.0.get().ok_or_else(|| {
            brocanth_queue::BackendError::Unavailable(
                "this tab has no jobs queue yet: no request with it on its context has come\n\
                 help: register the jobs plugin, which puts its queue on the request context"
                    .to_string(),
            )
        })
    }
}

impl brocanth_queue::Inspect for LateQueue {
    fn has_history(&self) -> bool {
        self.0.get().is_some_and(|q| q.reader().has_history())
    }

    async fn stats(&self) -> Result<brocanth_queue::Stats, brocanth_queue::BackendError> {
        self.queue()?.reader().stats().await
    }

    async fn depths(
        &self,
    ) -> Result<Vec<brocanth_queue::QueueDepth>, brocanth_queue::BackendError> {
        self.queue()?.reader().depths().await
    }

    async fn list(
        &self,
        view: brocanth_queue::View,
        page: brocanth_queue::Page,
    ) -> Result<Vec<JobRow>, brocanth_queue::BackendError> {
        self.queue()?.reader().list(view, page).await
    }

    async fn job(
        &self,
        id: &brocanth_queue::JobId,
    ) -> Result<Option<JobRow>, brocanth_queue::BackendError> {
        self.queue()?.reader().job(id).await
    }

    async fn dead(
        &self,
        page: brocanth_queue::Page,
    ) -> Result<Vec<brocanth_queue::DeadRow>, brocanth_queue::BackendError> {
        self.queue()?.reader().dead(page).await
    }

    async fn dead_one(
        &self,
        id: &brocanth_queue::DeadId,
    ) -> Result<Option<brocanth_queue::DeadRow>, brocanth_queue::BackendError> {
        self.queue()?.reader().dead_one(id).await
    }

    async fn run_now(
        &self,
        id: &brocanth_queue::JobId,
    ) -> Result<bool, brocanth_queue::BackendError> {
        self.queue()?.reader().run_now(id).await
    }

    async fn discard(
        &self,
        id: &brocanth_queue::JobId,
    ) -> Result<bool, brocanth_queue::BackendError> {
        self.queue()?.reader().discard(id).await
    }

    async fn requeue(
        &self,
        id: &brocanth_queue::DeadId,
    ) -> Result<Option<brocanth_queue::JobId>, brocanth_queue::BackendError> {
        self.queue()?.reader().requeue(id).await
    }

    async fn forget(
        &self,
        id: &brocanth_queue::DeadId,
    ) -> Result<bool, brocanth_queue::BackendError> {
        self.queue()?.reader().forget(id).await
    }

    async fn finished(
        &self,
        since: SystemTime,
        bucket: Bucket,
    ) -> Result<Vec<brocanth_queue::Finished>, brocanth_queue::BackendError> {
        self.queue()?.reader().finished(since, bucket).await
    }
}
