//! `jobs` -- what `brocanth create` writes when somebody asks for a queue.
//!
//! The module is here rather than in the CLI because everything it writes is
//! a statement about this crate: that a pool opens asynchronously while the
//! lifecycle stages are not, so [`Queue::connect_lazy`](crate::Queue) builds
//! it and the readiness check migrates and checks it, that a worker needs a registry of job
//! types the project owns, that [`JobsConfig`](crate::JobsConfig) holds a
//! live queue and therefore cannot be read out of a TOML file. Those move
//! when this crate moves.
//!
//! # Why the generated plugin is not `JobsPlugin`
//!
//! Same split as the cache. [`JobsPlugin`](crate::JobsPlugin) is handed a
//! queue that is already open, because a pool is made asynchronously and
//! `Plugin::new` is not. That is right for an application that builds its
//! queue in `main` -- a shared pool, a second database, a worker process
//! with no web server. A new project has one URL in a config file, so the
//! generated plugin takes the URL, builds the pool at `before_start`, starts
//! the worker at `start` and publishes the same `Queue`. Swapping to `JobsPlugin` is a
//! change in one generated file.
//!
//! # Where the jobs live
//!
//! Two cases, one plugin file:
//!
//! * **Postgres** (`requires::<PgPool>`, so `brocanth create --jobs` adds
//!   `db`): the queue runs on a small control pool of its own, opened on
//!   the database the `db` plugin connects to (`Queue::beside`), and
//!   `[jobs]` has no `url`. Not on the `db` pool itself: job bodies use
//!   that one, and a running job must never hold the connection its own
//!   heartbeat needs.
//! * **`jobs-memory` chosen**: the queue lives in the process
//!   (`Queue::memory()`), for development and tests, and requires no
//!   pool. `brocanth check --deploy` reports it
//!   (`deploy/development-only`).
//!
//! With `admin`, the queue is the admin's `jobs` tab (RBAC resource `jobs`):
//! a contribution, on by default, that `src/modules/jobs.rs` turns off.
//!
//! Compiled only under the `scaffold` feature, which is off. See the
//! dependency comment in `Cargo.toml`.

use brocanth_scaffold::snippet::{configurable, integration, redact_secrets, settings_derive};
use brocanth_scaffold::{
    AdminPanel, AgentsSection, Category, ConfigCheck, Contribution, Dep, JobQueue, Manifest,
    Module, PgPool, Project, Scaffold, Setting, Slot, Tab, Upgrade,
};

/// Where the generated queue keeps its jobs.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Store {
    /// The database the `db` plugin opened.
    Db,
    /// The process's memory: `jobs-memory`.
    Memory,
}

impl Store {
    fn of(project: &Project) -> Self {
        if project.has("jobs-memory") {
            Store::Memory
        } else {
            Store::Db
        }
    }
}

/// Background jobs, as a choice on the `brocanth create` menu.
pub struct Jobs;

impl Module for Jobs {
    fn manifest(&self) -> Manifest {
        Manifest::new(
            "jobs",
            "a queue in Postgres with retries and a dead letter; a worker in this process",
        )
        .tables(&["brocanth_job_schedules"])
        .category(Category::Enhancer)
        .requires_unless::<PgPool>(
            &["jobs-memory"],
            "the queue's tables live in the project's database, beside the pages' pool",
        )
        .provides::<JobQueue>("the queue, on Postgres (SKIP LOCKED); in the process with `jobs-memory`")
        .contributes::<ConfigCheck>(Contribution::new("jobs", "`deploy/migrate` for `[jobs]`, while the queue is on Postgres"), true)
        .adapts_to(
            "jobs-memory",
            "the queue lives in the process, and [jobs] has no migrate",
        )
        .adapts_to(
            "observability",
            "each job run gets a span, a log line and a counter from the `Observer`",
        )
        .adapts_to(
            "observability-metrics",
            "/metrics shows the queue's depth and the age of its oldest job",
        )
        .contributes::<AdminPanel>(
            Tab::new(
                "jobs",
                "a `jobs` tab in the admin: the queues, what runs, the retries and the dead letter",
            ),
            true,
        )
        .asked_in(
            "behaviour",
            "Background jobs, with retries and a dead letter",
        )
        // 2: every process that serves runs the outbox relay, also with
        // `worker = false` (`[jobs] relay`), and AGENTS.md says so
        // (brocanth-queue DECISIONS.md Part 8).
        .revision(2)
        .upgrade(Upgrade::to(
            2,
            "every process that serves runs the outbox relay, also with `worker = false`: `[jobs] relay`, on by default",
        ))
        .contributes::<AgentsSection>(
            Contribution::new(
                "jobs",
                "where a job enqueued in a transaction waits, and which process moves it",
            ),
            true,
        )
        .recommends(
            "observability-health",
            "its readiness check, one read of the queue, is read only by /readyz; without it a deploy cannot tell that the queue is unreachable",
        )
        .krate(Dep::brocanth("brocanth-jobs").feature_with("admin", "admin"))
        // The generated job derives `Serialize` and `Deserialize`: a payload
        // is stored as JSON. The config plugin brings serde too, but only
        // when `config` is chosen, so the queue asks for its own.
        .krate(
            Dep::version("serde", "1")
                .feature("derive")
                .note("a job's payload is stored as JSON"),
        )
        .absent(
            "brocanth-jobs",
            "no queue; slow work happens inside the request that asked for it",
        )
    }

    fn contribute(&self, project: &Project, s: &mut Scaffold) {
        let store = Store::of(project);
        s.file(
            "src/plugins/jobs/mod.rs",
            redact_secrets(&plugin_rs(project, store), &settings(store)),
        );
        s.at(Slot::PluginsMod).line("pub mod jobs;");
        configurable(s, project, "jobs", "Jobs", settings(store));
        if store == Store::Db {
            s.at(Slot::AgentsSections).block(RELAY_AGENTS.to_string());
        }
        if project.collector::<AdminPanel>().is_some() {
            integration(s, "jobs", "admin", Slot::AdminPanels, ADMIN_TAB);
        }
        if store == Store::Db {
            s.at(Slot::ConfigChecks)
                .line(r#"Entry::migrates("jobs", "`Queue::schema_sql`"),"#);
        }
    }
}

/// The queue's tab, when the admin collects tabs. The admin mounts its
/// routes before a plugin opens a queue, so the tab holds a cell the admin
/// fills from the request context.
const ADMIN_TAB: &str = "// The queue the jobs plugin runs, as a tab.
let queue = late.cell(|ctx| ctx.provided::<brocanth_jobs::Queue, _>().cloned());
config = config.panel(brocanth_jobs::admin::JobsPanel::late(queue));";

/// What an agent reading AGENTS.md needs to know about the outbox relay.
const RELAY_AGENTS: &str = "## Jobs enqueued in a transaction

`queue.enqueue(job).in_tx(tx)` writes the job to the outbox, `queue_outbox`,
in your transaction. After the commit, the outbox relay moves it to the
queue. Every process that serves runs the relay, also with
`[jobs] worker = false`, so a web process moves its own jobs when no worker
runs anywhere. Set `[jobs] relay = false` only in a process that never calls
`in_tx`. A worker then runs the job. `Queue::stats` and the admin's jobs
dashboard show how many jobs wait in the outbox and the age of the oldest:
an age that grows means that no process relays. The outbox refuses writes at
100,000 rows.
";

/// `jobs-memory`: the queue in the process, for development and tests.
pub struct JobsMemory;

impl Module for JobsMemory {
    fn manifest(&self) -> Manifest {
        Manifest::new(
            "jobs-memory",
            "the queue in this process's memory; for development and tests, gone at restart",
        )
        .category(Category::Enhancer)
        .asked_in("behaviour", "")
        .part_of_but_off("jobs")
        .because("it is where the jobs module keeps its jobs")
        .provides::<JobQueue>("the queue, in this process")
        .contributes::<AgentsSection>(
            Contribution::new(
                "jobs-memory",
                "the queue is lost at restart; remove it before production",
            ),
            true,
        )
        .krate(
            Dep::brocanth("brocanth-jobs")
                .feature("memory")
                .note("the queue in memory, for development"),
        )
        // 2: the jobs plugin it shapes has the `relay` setting; in memory
        // the relay runs nothing, as there is no outbox.
        .revision(2)
        .upgrade(Upgrade::to(
            2,
            "the jobs plugin has a `relay` setting; in memory there is no outbox, so it does nothing",
        ))
        .development_only(
            "the jobs live in the process: a restart loses every waiting and every dead job, \
             and two processes do not share one queue",
        )
    }

    fn contribute(&self, _project: &Project, s: &mut Scaffold) {
        // The jobs plugin reads `project.has("jobs-memory")` and opens the
        // queue in memory. This module adds the feature and the note.
        s.at(Slot::AgentsSections).block(MEMORY_AGENTS.to_string());
    }
}

/// What an agent reading AGENTS.md needs to know about `jobs-memory`.
const MEMORY_AGENTS: &str = "## Jobs in memory

The queue lives in this process (`jobs-memory`). Jobs survive no restart,
and two processes do not share them. It is for development and tests:
`brocanth check --deploy` refuses it. Run `brocanth remove jobs-memory`
before production; the queue then uses Postgres.
";

/// The `[jobs]` section of `config/development.toml`.
///
/// `migrate` is on here and would not be in production. The generator
/// proposes and the developer commits: a new project should run, and a
/// project with reviewers should turn this off and keep the statements
/// `Queue::schema_sql` hands out in a migration somebody read.
fn settings(store: Store) -> Vec<Setting> {
    let mut out = Vec::new();
    if store != Store::Memory {
        out.push(
            Setting::bool(
                "migrate",
                true,
                "Create the queue's tables at startup if they are absent.",
            )
            .note(
                "Development only: see `Queue::schema_sql` for the statements to put in a\n\
                 migration instead.",
            ),
        );
    }
    out.extend([
        Setting::bool("worker", true, "Run a worker in this process.").note(
            "A busy application moves this to a separate deployment, so that a job\n\
             pegging a core is not pegging the core answering requests.",
        ),
        Setting::bool(
            "relay",
            true,
            "Move jobs enqueued in a transaction to the queue.",
        )
        .note(
            "Leave on in every process that enqueues with `in_tx`, also with\n\
             worker = false: with no relay running, those jobs wait in the outbox.",
        ),
        Setting::list(
            "queues",
            &["default"],
            "Which queues the worker claims from.",
        ),
        Setting::integer("concurrency", 5, "How many jobs the worker runs at once."),
    ]);
    out
}

fn plugin_rs(project: &Project, store: Store) -> String {
    let (derive, note) = settings_derive(project, "jobs");
    let (fields, defaults, open, ready, store_doc) = store_parts(store);
    let observed = observed(project);
    format!(
        r##"//! Background jobs, as this application registers them.
//!
//! A job is a struct that serialises, plus one `perform`. Enqueuing takes the
//! struct itself, so a payload a job cannot accept is a struct-literal error
//! rather than a decode failure on a worker at three in the morning.
//!
//! `brocanth-jobs` is in `Cargo.toml` because this file is here, and through
//! no other route. Delete the registration in `src/plugins/mod.rs` and
//! delete this file, and the application runs no jobs and links nothing to
//! run them with.
//!
//! # Enqueuing, and what does not work yet
//!
//! This plugin publishes the `Queue` on the per-request context, and a
//! handler reaches it through `Ctx`:
//!
//! ```ignore
//! let queue = ctx.provided::<Queue, _>().expect("a dispatched request");
//! queue.enqueue(Welcome {{ user_id: 7 }}).await?;
//! ```
//!
//! `provided` compiles only because this plugin is registered. Drop it and
//! the line stops building and names `Queue`, which is the whole reason
//! the provider list lives in the application's type.
//!
//! Anything else holding the `Queue` can enqueue too -- `src/app.rs`, a
//! command under `src/commands/`:
//!
//! ```ignore
//! queue.enqueue(Welcome {{ user_id: 7 }}).await?;
//! ```
//!
//! The note here used to say a handler could not reach it, because `Ctx`
//! carried no context. It does now.
//!
//! # Where job types go
//!
//! `Welcome` is here so that this file compiles into something that runs.
//! Move it, and whatever follows it, into `src/jobs/` once there is more
//! than one -- the only thing that must stay here is the `register` call.
//!
//! **Register every job type before anything enqueues it.** A worker claims
//! only the names it has registered, so a job whose name no worker knows
//! waits on its queue until a worker that knows it starts. During a rolling
//! deploy that means the old workers leave it alone, so ship the
//! registration before you ship the first enqueue.
//!
//! # Where the jobs live
//!
{store_doc}
//!
//! # The outbox relay
//!
//! A job enqueued with `.in_tx(tx)` goes to the outbox in your transaction,
//! and the relay moves it to the queue after the commit. This plugin starts
//! the relay in every process that serves, with a worker or without one, so
//! a web process with `worker = false` moves its own jobs. `relay = false`
//! turns it off; do that only in a process that never calls `in_tx`. The
//! relay stops last, after the requests and the worker, and drains what
//! they wrote.
//!
//! The crate also ships `JobsPlugin`, and this is not that. `JobsPlugin` is
//! handed a queue that is already open, which is what an application that
//! builds its queue in `main` wants. This one builds it from the settings.

use brocanth::plugin_api::{{Lifecycle, Plugin, PluginError}};
use brocanth::plugin_context::{{ContextBuilder, ProvidesContext}};
use brocanth::plugin_shutdown::ShutdownCx;
use brocanth_jobs::{{
    Finish, Job, JobContext, JobRegistry, Queue, RelayHandle, Worker, WorkerHandle,
}};
use serde::{{Deserialize, Serialize}};

// ---------------------------------------------------------------------------
// A job
// ---------------------------------------------------------------------------

/// Says hello, slowly, somewhere that is not a request.
#[derive(Serialize, Deserialize)]
pub struct Welcome {{
    /// Who to welcome.
    pub user_id: i64,
}}

impl Job for Welcome {{
    const NAME: &'static str = "welcome";
    /// Which queue it waits on. The worker below claims from the queues the
    /// config names, so a job on a queue nobody claims waits for ever.
    const QUEUE: &'static str = "default";
    type Error = std::io::Error;

    async fn perform(&self, _cx: &JobContext) -> Result<(), Self::Error> {{
        println!("welcome, user {{}}", self.user_id);
        Ok(())
    }}
}}

/// Every job type this application can run.
///
/// The one list that has to be kept: a worker claims a row by name and needs
/// the type to decode it. Adding a job is a type above and a line here.
fn registry() -> JobRegistry {{
    let mut registry = JobRegistry::new();
    registry.register::<Welcome>();
    registry
}}

// ---------------------------------------------------------------------------
// The plugin
// ---------------------------------------------------------------------------

/// What this plugin is built from.
///
/// {note}
{derive}
pub struct Settings {{
{fields}    /// Run a worker in this process, as well as enqueuing from it.
    pub worker: bool,
    /// Run the outbox relay in this process, which moves the jobs enqueued
    /// with `in_tx` to the queue. A worker relays anyway.
    pub relay: bool,
    /// Which queues that worker claims from.
    pub queues: Vec<String>,
    /// How many jobs it runs at once.
    pub concurrency: usize,
}}

impl Default for Settings {{
    fn default() -> Self {{
        Self {{
{defaults}            worker: true,
            relay: true,
            queues: vec!["default".to_string()],
            concurrency: 5,
        }}
    }}
}}

pub struct Jobs {{
    settings: Settings,
    /// Opened at `before_start` and not before, so this is an `Option` for
    /// exactly the length of the build.
    queue: Option<Queue>,
    /// Kept so `shutdown` can wait for the worker to give back what it
    /// holds.
    worker: Option<WorkerHandle>,
    /// This process's outbox relay, stopped last in `shutdown`.
    relay: Option<RelayHandle>,
}}

/// What the worker keeps of the grace period to give back the jobs that did
/// not finish, so they are on the queue before the process exits.
const GIVE_BACK: std::time::Duration = std::time::Duration::from_secs(2);

impl Plugin for Jobs {{
    type Config = Settings;
    type Provides = ProvidesContext<Queue>;
    const NAME: &'static str = "jobs";

    fn new(config: Settings) -> Self {{
        Self {{
            settings: config,
            queue: None,
            worker: None,
            relay: None,
        }}
    }}

    fn configure(&mut self, _lc: &mut Lifecycle<'_>) -> Result<(), PluginError> {{
        if self.settings.worker && self.settings.queues.is_empty() {{
            return Err(PluginError::new(
                "[jobs] worker is true and queues is empty, so the worker would claim nothing\n\
                 help: name a queue in `queues` under [jobs], or set worker = false",
            ));
        }}
        Ok(())
    }}

    fn before_start(&mut self, lc: &mut Lifecycle<'_>) -> Result<(), PluginError> {{
{open}{observed}
{ready}
        // In the services too, for a plugin that runs a worker of its own on
        // this queue: the mail plugin sends `deliver_later` mail that way.
        // Every `before_start` runs before any `start`, so it finds it there.
        lc.services_mut().insert(queue.clone());
        self.queue = Some(queue);
        Ok(())
    }}

    fn start(&mut self, lc: &mut Lifecycle<'_>) -> Result<(), PluginError> {{
        // Here and not in `before_start`: `serve` runs this after its
        // startup gate, so the tables exist, and inside the runtime, so the
        // worker has somewhere to spawn. A build that never serves -- a test,
        // a command -- starts no worker and no relay. On Postgres an enqueue
        // wakes the worker (`LISTEN/NOTIFY`) rather than a poll.
        let Some(queue) = &self.queue else {{
            return Ok(());
        }};
        // The relay first, and with or without a worker: a page's `in_tx`
        // needs it in this process when no worker runs anywhere.
        if self.settings.relay {{
            let relay = queue
                .relay()
                .map_err(|e| PluginError::new(format!("[jobs] starting the outbox relay: {{e}}")))?;
            self.relay = Some(relay);
        }}
        if !self.settings.worker {{
            return Ok(());
        }}
        let worker = Worker::builder(queue)
            .registry(registry())
            .queues(self.settings.queues.clone())
            .concurrency(self.settings.concurrency)
            .start()
            .map_err(|e| PluginError::new(format!("[jobs] starting the worker: {{e}}")))?;
        // At SIGTERM `serve` marks the application not ready at once, and
        // the worker stops claiming then, not after the listener drained.
        // The jobs already running have the grace period, less the time it
        // takes to give back the ones that do not finish: those go back to
        // the queue with their attempt, and another pod runs them.
        let grace = crate::plugins::shutdown_grace().map_err(PluginError::new)?;
        worker.stop_when(lc.readiness().draining(), grace.saturating_sub(GIVE_BACK));
        self.worker = Some(worker);
        Ok(())
    }}

    fn begin_shutdown(&mut self, sd: &mut ShutdownCx<'_>) -> Result<(), PluginError> {{
        // Nothing new from here, if the drain above has not stopped it yet.
        if let Some(worker) = &self.worker {{
            let grace = sd.remaining().unwrap_or(crate::app::SHUTDOWN_GRACE);
            worker.stop(grace.saturating_sub(GIVE_BACK));
        }}
        Ok(())
    }}

    fn shutdown(&mut self, sd: &mut ShutdownCx<'_>) -> Result<(), PluginError> {{
        let stopped = self.stop_worker(sd);
        // Last: the requests drained and the worker stopped, and either
        // could enqueue in a transaction on its way out. The relay drains
        // what they wrote, inside what is left of the grace.
        if let Some(relay) = self.relay.take() {{
            relay
                .stop_blocking(sd.remaining())
                .map_err(|e| PluginError::new(format!("[jobs] stopping the outbox relay: {{e}}")))?;
        }}
        stopped
    }}

    fn provide(&self, cx: &mut ContextBuilder) {{
        // `before_start` runs before the server is handed the application,
        // so the queue is here by the time any request builds a context.
        if let Some(queue) = &self.queue {{
            cx.insert(queue.clone());
        }}
    }}
}}

impl Jobs {{
    /// Waits for the worker to give back what it holds.
    fn stop_worker(&mut self, sd: &mut ShutdownCx<'_>) -> Result<(), PluginError> {{
        let Some(worker) = self.worker.take() else {{
            return Ok(());
        }};
        // Waits inside what is left of the grace. On a current-thread
        // runtime it cannot wait, and the worker stops by its own deadline.
        match worker.finish_blocking(sd.remaining()) {{
            Ok(Finish::Stopped(report)) => {{
                let (finished, returned) = (report.finished, report.returned);
                crate::plugins::say!(
                    info,
                    "[jobs] worker stopped: {{finished}} finished, {{returned}} back on the queue";
                    finished,
                    returned
                );
                Ok(())
            }}
            Ok(Finish::NotWaited) => Ok(()),
            Err(e) => Err(PluginError::new(format!("[jobs] stopping the worker: {{e}}"))),
            Ok(Finish::Deadline) => Err(PluginError::new(
                "[jobs] the worker was still giving jobs back at the deadline\n\
                 help: raise `shutdown_grace_secs` under [server], so the worker has time to give them back",
            )),
        }}
    }}
}}
"##
    )
}

/// With `observability`: the queue reports each job run to the `Observer`
/// the observability plugin published in `register`, and with
/// `observability-metrics` its depth is on `/metrics`.
fn observed(project: &Project) -> String {
    if !project.has("observability") {
        return String::new();
    }
    let watch = if project.has("observability-metrics") {
        "                // The queue's depth on `/metrics`, read when Prometheus scrapes.\n                \
         observer.watch_queue(queue.clone());\n"
    } else {
        ""
    };
    format!(
        "\n        // Observed: a span, a log line and a counter per job run. The\n        \
         // observability plugin published its `Observer` in `register`.\n        \
         let queue = match lc.services().get::<brocanth_observe::Observer>() {{\n            \
         Some(observer) => {{\n                \
         let queue = queue.with_events(observer.job_events());\n\
         {watch}                \
         queue\n            \
         }}\n            \
         None => queue,\n        \
         }};\n"
    )
}

/// The parts of the plugin file that depend on where the jobs live: the
/// settings' fields, their defaults, the opening of the queue, the
/// readiness check and the module doc.
fn store_parts(store: Store) -> (String, String, String, String, String) {
    let migrate_field = "    /// Create the queue's tables at startup if they are absent.\n    \
                         pub migrate: bool,\n";
    let migrate_default = "            migrate: true,\n";
    let migrating_ready = |what: &str| {
        format!(
            "        // Ready when {what} answers: a catalogue lookup, the same cost\n        \
             // however long the queue is. With `migrate`, the first check creates\n        \
             // the tables, and the first check is the one `serve` awaits before it\n        \
             // listens: an unreachable database stops the start there.\n        \
             lc.ready_when(queue.readiness_check(self.settings.migrate));\n"
        )
    };
    match store {
        Store::Db => (
            migrate_field.to_string(),
            migrate_default.to_string(),
            "        // On the database the `db` plugin opened, which registers before\n        \
             // this one, but on a small pool of the queue's own. Job bodies use\n        \
             // the `db` pool; if the queue's claim, heartbeat and settle shared it,\n        \
             // busy jobs could hold every connection, the heartbeats would stop and\n        \
             // every lease would expire at once. Ten connections serve one worker\n        \
             // and the enqueues of the pages; the worker refuses to start on fewer\n        \
             // than it needs. The pool spawns its upkeep task, so it needs the\n        \
             // runtime entered.\n        \
             let db = lc.require_service::<brocanth_db::Db>()?;\n        \
             let runtime = tokio::runtime::Handle::try_current().map_err(|e| {\n            \
             PluginError::new(format!(\n                \
             \"[jobs] needs a Tokio runtime at startup to open its pool ({e})\\n\\\n                 \
             help: build the application inside the runtime that serves it\"\n            \
             ))\n        \
             })?;\n        \
             let queue = {\n            \
             let _entered = runtime.enter();\n            \
             Queue::beside(db.pool(), 10)\n        \
             };\n"
                .to_string(),
            migrating_ready("the queue"),
            "//! In Postgres, on the database the `db` plugin opened, through a small\n\
             //! pool of the queue's own (ten connections): job bodies use the `db`\n\
             //! pool, and a running job never holds a connection its heartbeat needs.\n\
             //! `[db] max_connections` sizes the pages and the jobs; add ten for the queue."
                .to_string(),
        ),
        Store::Memory => (
            String::new(),
            String::new(),
            "        // In this process's memory (`jobs-memory`): for development and\n        \
             // tests only. A restart loses every job, and `brocanth check\n        \
             // --deploy` refuses it.\n        \
             let queue = Queue::memory();\n"
                .to_string(),
            "        // Ready while the queue answers, which in memory is always.\n        \
             lc.ready_when(queue.readiness_check(false));\n"
                .to_string(),
            "//! In this process's memory (`jobs-memory`), for development and tests.\n\
             //! A restart loses every job. `brocanth remove jobs-memory` moves the queue\n\
             //! to Postgres."
                .to_string(),
        ),
    }
}
