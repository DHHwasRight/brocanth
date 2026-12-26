//! `mail` -- what `brocanth create` writes when somebody asks to send mail.
//!
//! Compiled only under the `scaffold` feature, which is off. The module
//! writes text and never names this crate's types, so the CLI links none of
//! the runtime.
//!
//! # What the project gets
//!
//! One file, `src/plugins/mail/mod.rs`, with a plugin that builds a
//! [`Mail`](crate::Mail) from `[mail]` and puts an `Outbox` on the request
//! context. A page sends with `outbox.send(&message)` or queues with
//! `outbox.deliver_later(message)`.
//!
//! # Decisions
//!
//! * **The transport is a setting, and the default is `log`.** A
//!   development configuration that is copied to production then sends no
//!   mail to real people. Reason: a mail that went to a customer from a
//!   laptop cannot be called back; a mail that went to the log can be sent
//!   again.
//! * **Outside development, `log` and `folder` stop the start.** Both
//!   write the whole message, reset and verification links included, to
//!   the log or the disk. In development that is the point; in production
//!   it is a credential in the log. So the start refuses them unless
//!   `$<APP>_ENV` is `development`, with a `help:` line that names
//!   `[mail] transport = "smtp"`.
//! * **A queued message that runs out of attempts is not kept.** The job's
//!   payload is the whole message, links included. A delivered job's row is
//!   deleted, and the last failed attempt logs the recipients and the
//!   subject and ends the job, so no message waits in the dead letter or in
//!   its backups.
//! * **The SMTP password is a secret.** It has no flag, because every user on
//!   the host can read a process's arguments. It comes from the file or from
//!   `$<APP>_MAIL__SMTP_PASSWORD`.
//! * **`deliver_later` with `jobs` is a job on a queue of its own, `mail`,
//!   run by a worker this plugin starts.** The jobs module owns its registry
//!   in its own file, and a module cannot write into another module's file.
//!   So the mail job registers with a second worker, which takes the
//!   `Queue` that the jobs plugin publishes in the services. A slow relay
//!   then does not hold up the application's other jobs either.
//! * **Without `jobs`, `deliver_later` sends at once.** A page is written
//!   once, and works in both shapes: adding `jobs` later moves the send off
//!   the request with no change to the page.

use brocanth_scaffold::snippet::{configurable, module_ref, redact_secrets, settings_derive};
use brocanth_scaffold::{
    AgentsSection, Category, Contribution, Dep, JobQueue, Manifest, Module, MountRole, Opt, PgPool,
    Project, Scaffold, Setting, Slot, Upgrade,
};

/// Mail, as a choice on the `brocanth create` menu.
pub struct Mail;

impl Module for Mail {
    fn manifest(&self) -> Manifest {
        Manifest::new(
            "mail",
            "send mail through SMTP, or to the log or a folder in development",
        )
        // `PgPending` creates it on first use, when the project has a pool.
        .tables(&["brocanth_mail_pending"])
        .category(Category::Enhancer)
        // The mail preview: three development-only routes.
        .category(Category::Routes)
        // 2: the layout around each letter, `[mail] footer`, and the
        // preview at `preview_at`.
        .revision(2)
        .upgrade(Upgrade::to(2, "every mail gets the project layout and a /_dev/mail preview"))
        .option(
            Opt::mount(
                "preview_at",
                "/_dev/mail",
                "Where the mail preview answers, in development only.",
            )
            // Not a page for visitors and not the backoffice: never
            // crawled, counted or localised.
            .role(MountRole::Machine),
        )
        .uses::<JobQueue>(
            "`deliver_later` puts the message on the `mail` queue and a worker sends it",
        )
        .uses::<PgPool>(
            "a queued message waits in a Postgres table; the test that starts the application is left out",
        )
        .asked_in("behaviour", "Send mail")
        .contributes::<AgentsSection>(
            Contribution::new(
                "mail",
                "how a page sends mail, and never through `Smtp` itself",
            ),
            true,
        )
        .krate(
            Dep::brocanth("brocanth-mail")
                .feature("smtp")
                .feature("serde")
                .feature_with("db", "postgres")
                .note("the `Outbox` in src/plugins/mail, and SMTP with rustls"),
        )
        .absent(
            "brocanth-mail",
            "no mail; a password reset or a verification link cannot leave the server",
        )
    }

    fn contribute(&self, project: &Project, s: &mut Scaffold) {
        s.file(
            "src/plugins/mail/mod.rs",
            redact_secrets(&plugin_rs(project), &settings(project)),
        );
        s.file("src/plugins/mail/layout.rs", LAYOUT_RS.to_string());
        s.file("src/plugins/mail/preview.rs", PREVIEW_RS.to_string());
        s.at(Slot::PluginsMod).line("pub mod mail;");
        let at = module_ref("mail", "preview_at");
        s.at(Slot::RouterMounts).line(format!(
            "    crate::plugins::mail::preview::mount(routes, {at})?;"
        ));
        // Expressions that read `preview_at`, so a moved preview needs no
        // edit in the route table test.
        s.at(Slot::PagesRoutes).line(format!("{at}.to_string()"));
        for route in ["{}/sample/{{key}}", "{}/sent/{{id}}"] {
            s.at(Slot::PagesRoutes)
                .line(format!("format!(\"{route}\", {at})"));
        }
        // Where the `folder` transport writes. Mail holds reset links, and a
        // reset link in git is a password in git.
        s.at(Slot::GitIgnore).line("/tmp/mail");
        configurable(s, project, "mail", "MailPlugin", settings(project));
        s.at(Slot::AgentsSections).block(AGENTS.to_string());
    }
}

/// The default of `[mail] footer`.
fn footer(project: &Project) -> String {
    format!("Sent by {}.", project.title)
}

/// `src/plugins/mail/layout.rs`: the developer's frame around each mail.
const LAYOUT_RS: &str = r#"//! The frame around every mail this application sends. Yours: change it
//! here, and every mail changes with it.
//!
//! `Standard` writes the sender's name above each mail and `[mail] footer`
//! below it, in the text part and in an HTML part made from the text. For
//! markup of your own, write a type that implements `brocanth_mail::Layout`
//! and return it from `layout`. Keep the HTML to tables and `style`
//! attributes: many mail clients drop a `<style>` block and every linked
//! stylesheet.

use std::sync::Arc;

use brocanth_mail::{Layout, Standard};

use super::Settings;

/// The layout `Outbox::letter` puts around each mail.
pub fn layout(settings: &Settings) -> Arc<dyn Layout> {
    Arc::new(Standard::new(&settings.from_name).footer(&settings.footer))
}
"#;

/// `src/plugins/mail/preview.rs`: the development-only routes.
const PREVIEW_RS: &str = r#"//! The mail preview: each mail a module declared, drawn from its sample
//! data, and each mail sent since this server started.
//!
//! Development only. `mount` adds no route unless `$<APP>_ENV` is
//! `development`, and the mail plugin keeps the lists only then, so a route
//! mounted by mistake answers 404. A sent mail holds reset links and
//! sign-in codes: never serve this page anywhere else.

use std::sync::Arc;

use brocanth::routing::{BuildError, RouterBuilder, Verb};
use brocanth_mail::preview::{index_page, message_page, CSP};
use brocanth_mail::Address;

use super::{Outbox, Preview};
use crate::pages::{page, Ctx, Error, Handler, Response};

/// The address each sample is drawn for.
const SAMPLE_TO: &str = "ada@example.com";

/// The preview's three routes under `prefix`, in development only.
pub fn mount(routes: &mut RouterBuilder<Handler>, prefix: &str) -> Result<(), BuildError> {
    mount_in(routes, prefix, &super::environment())
}

fn mount_in(
    routes: &mut RouterBuilder<Handler>,
    prefix: &str,
    environment: &str,
) -> Result<(), BuildError> {
    if environment != "development" {
        return Ok(());
    }
    let prefix: Arc<str> = prefix.trim_end_matches('/').into();
    let at = Arc::clone(&prefix);
    routes.route(&prefix, Verb::Get, page(move |ctx| index(ctx, &at)))?;
    let at = Arc::clone(&prefix);
    routes.route(
        &format!("{prefix}/sample/{{key}}"),
        Verb::Get,
        page(move |ctx| sample(ctx, &at)),
    )?;
    let at = Arc::clone(&prefix);
    routes.route(
        &format!("{prefix}/sent/{{id}}"),
        Verb::Get,
        page(move |ctx| sent(ctx, &at)),
    )?;
    Ok(())
}

/// The outbox and its lists, or a 404 outside development.
fn lists(ctx: &Ctx) -> Result<(&Outbox, &Preview), Error> {
    let outbox = ctx
        .provided::<Outbox, _>()
        .ok_or_else(|| Error::new(404, "not found"))?;
    let preview = outbox
        .preview()
        .ok_or_else(|| Error::new(404, "not found"))?;
    Ok((outbox, preview))
}

/// A preview page: no cache, and nothing loaded from outside.
fn answer(html: String) -> Response {
    Response::ok(html)
        .with_header("content-security-policy", CSP)
        .with_header("cache-control", "no-store")
}

fn index(ctx: &mut Ctx, prefix: &str) -> Result<Response, Error> {
    let (_, preview) = lists(ctx)?;
    let html = index_page(prefix, &preview.samples.list(), &preview.sent.sent());
    Ok(answer(html))
}

fn sample(ctx: &mut Ctx, prefix: &str) -> Result<Response, Error> {
    let (outbox, preview) = lists(ctx)?;
    let key = ctx.require("key")?;
    let sample = preview
        .samples
        .get(key)
        .ok_or_else(|| Error::new(404, format!("no mail sample `{key}`")))?;
    let message = outbox
        .letter(&sample.letter())
        .to(Address::parse(SAMPLE_TO)?)
        .build()?;
    let heading = format!(
        "A sample from `{}`, drawn with sample data. Nothing was sent.",
        sample.module()
    );
    Ok(answer(message_page(prefix, &heading, &message)))
}

fn sent(ctx: &mut Ctx, prefix: &str) -> Result<Response, Error> {
    let (_, preview) = lists(ctx)?;
    let id = ctx.require("id")?;
    let captured = id
        .parse()
        .ok()
        .and_then(|id| preview.sent.get(id))
        .ok_or_else(|| Error::new(404, format!("no sent mail `{id}`")))?;
    let heading = format!("Sent by this server, number {}.", captured.id);
    Ok(answer(message_page(prefix, &heading, &captured.message)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A sent mail holds reset links: outside development there is no
    /// route at all.
    #[test]
    fn the_preview_is_mounted_in_development_only() {
        for (environment, count) in [("development", 3), ("production", 0), ("test", 0)] {
            let mut routes = RouterBuilder::new();
            mount_in(&mut routes, "/_dev/mail", environment).expect("the routes");
            let table = routes.build().expect("a table");
            assert_eq!(table.len(), count, "{environment}");
        }
    }
}
"#;

/// The settings of `[mail]`.
///
/// The development file says `log`, so a new project prints each message
/// and sends nothing.
fn settings(project: &Project) -> Vec<Setting> {
    let mut out = vec![
        Setting::text(
            "transport",
            "log",
            "Where mail goes: `smtp`, `log` or `folder`.",
        )
        .note(
            "`log` writes each message to the log and sends nothing. `folder` writes\n\
             each one as an .eml file into `folder`. Only `smtp` delivers.",
        ),
        Setting::text(
            "from",
            "no-reply@example.com",
            "The address every message comes from.",
        ),
        Setting::text(
            "from_name",
            project.title,
            "The name shown beside that address.",
        ),
        Setting::text(
            "footer",
            &footer(project),
            "The line under every mail, in both parts. Empty for none.",
        ),
        Setting::text(
            "folder",
            "tmp/mail",
            "Where `folder` writes its .eml files.",
        ),
        Setting::text("smtp_host", "localhost", "The SMTP relay."),
        Setting::integer("smtp_port", 587, "The relay's port."),
        Setting::text(
            "smtp_security",
            "starttls",
            "`tls`, `starttls`, or `plain` for a local catcher only.",
        ),
        Setting::text(
            "smtp_username",
            "",
            "The relay's user name. Empty for none.",
        ),
        Setting::text("smtp_password", "", "The relay's password. Empty for none.")
            .note(
                "A secret: no flag sets it. Put it in $<APP>_MAIL__SMTP_PASSWORD rather\n\
             than in a file that is in git.",
            )
            .secret(),
    ];
    if queued(project) {
        out.push(Setting::bool(
            "worker",
            true,
            "Run the worker that sends queued mail in this process.",
        ));
    }
    out
}

/// What the generated `AGENTS.md` says about mail.
const AGENTS: &str = "\n\
    ## Mail\n\
    \n\
    `src/plugins/mail/mod.rs` registers the mail plugin. A page reads the\n\
    `Outbox` with `ctx.provided::<crate::plugins::mail::Outbox, _>()` and\n\
    builds a message with `outbox.message()`, which sets `From`.\n\
    \n\
    Use `outbox.deliver_later(message)` in a request, not `send`: with the\n\
    `jobs` module the message goes on a queue and a slow relay does not hold\n\
    the response. Never build an `Smtp` in a page, and never put the SMTP\n\
    password in a file that is in git or on a command line.\n\
    \n\
    Build a mail with `outbox.letter(&brocanth_mail::Letter::new(subject,\n\
    text))`: it puts the text inside the layout of\n\
    `src/plugins/mail/layout.rs` and makes the HTML part from it. Change the\n\
    frame of every mail there, not in a page. A module that sends a mail\n\
    adds a sample of it to `brocanth_mail::Samples` in its `before_start`,\n\
    from the function its page calls.\n\
    \n\
    In development `[mail] transport` is `log`: each message is in the log,\n\
    and nothing is sent. The preview at `/_dev/mail` shows each sample and\n\
    each mail sent since the start. Outside development only `smtp` starts,\n\
    and the preview is not mounted.\n";

fn plugin_rs(project: &Project) -> String {
    let (derive, note) = settings_derive(project, "mail");
    let jobs = queued(project);
    // `{:?}`: the title is free text, and a quote or a backslash in it
    // must not end the string literal.
    let mut text = PLUGIN
        .replace("@DERIVE@", &derive)
        .replace("@NOTE@", &note)
        .replace("@TITLE@", &format!("{:?}", project.title))
        .replace("@FOOTER@", &format!("{:?}", footer(project)));
    for (marker, with, without) in JOBS_EDITS {
        assert!(text.contains(marker), "the mail scaffold lost `{marker}`");
        text = text.replace(marker, if jobs { with } else { without });
    }
    // When the application has the shared pool, a build needs a database:
    // that test is left out. A queue in Postgres requires the pool, so this
    // is the one question; a memory queue (`jobs-memory`) brings none.
    let postgres = project.provider::<PgPool>().is_some();
    text.replace("@APP_TEST@", if postgres { "" } else { APP_TEST })
        .replace(
            "@PENDING_NEW@\n",
            if postgres {
                PENDING_POSTGRES
            } else {
                PENDING_MEMORY
            },
        )
}

/// The pending store with a database: a row in it, so a message survives a
/// restart as its job does.
const PENDING_POSTGRES: &str = r#"        // A queued message waits in the database, and the job carries its id.
        let Some(db) = lc.services().get::<brocanth_db::Db>().cloned() else {
            return Err(PluginError::new(
                "[mail] no database for the pending mail\n\
                 help: register the db plugin before the mail plugin",
            ));
        };
        let pending: Arc<dyn Pending> =
            Arc::new(brocanth_mail::PgPending::new(db, pending::DEFAULT_TTL));
"#;

/// The pending store without a database: in memory, like the queue.
const PENDING_MEMORY: &str = r#"        // A queued message waits in memory, like the queue, and the job
        // carries its id.
        let pending: Arc<dyn Pending> = Arc::new(brocanth_mail::MemoryPending::default());
"#;

/// Whether the project has a job queue, whichever module provides it.
fn queued(project: &Project) -> bool {
    project.provider::<JobQueue>().is_some()
}

/// The parts of the file that change with `jobs`: the marker, the text with
/// `jobs`, the text without it.
const JOBS_EDITS: &[(&str, &str, &str)] = &[
    (
        "@HEADER@\n",
        "//! # Later, on a queue\n\
         //!\n\
         //! With `jobs`, `deliver_later` puts the message on the `mail` queue and\n\
         //! returns. A worker that this plugin starts sends it, and retries it\n\
         //! when the relay refuses. It is a second worker, beside the one in\n\
         //! `src/plugins/jobs/mod.rs`, so a slow relay holds up no other job.\n\
         //! `[mail] worker = false` turns it off in a process that only serves.\n\
         //!\n\
         //! The job payload is an id, not the message: a reset link must not\n\
         //! wait in the jobs table. The message waits in a `Pending` store\n\
         //! (`brocanth_mail::pending`) for one hour at most, and the worker\n\
         //! deletes it after the send or the last attempt.\n",
        "//! # Later\n\
         //!\n\
         //! There is no queue in this project, so `deliver_later` sends at once.\n\
         //! Add the `jobs` module and it puts the message on a queue instead, with\n\
         //! no change to the pages that call it.\n",
    ),
    (
        "@USES@\n",
        "use std::sync::{Arc, OnceLock};\n\
         \n\
         use brocanth::plugin_api::{Lifecycle, Plugin, PluginError};\n\
         use brocanth::plugin_context::{ContextBuilder, ContextItem, ProvidesContext};\n\
         use brocanth::plugin_shutdown::ShutdownCx;\n\
         use brocanth_jobs::{Job, JobContext, Queue, Worker, WorkerHandle};\n\
         use brocanth_mail::pending::{self, Delivered, Pending};\n\
         use brocanth_mail::preview::{Capture, Samples};\n\
         use brocanth_mail::{\n\
         \x20   Address, Folder, Letter, Log, Mail, MailError, Message, MessageBuilder, Security, Smtp,\n\
         \x20   SmtpConfig,\n\
         };\n\
         use serde::{Deserialize, Serialize};\n",
        "use std::sync::Arc;\n\
         \n\
         use brocanth::plugin_api::{Lifecycle, Plugin, PluginError};\n\
         use brocanth::plugin_context::{ContextBuilder, ContextItem, ProvidesContext};\n\
         use brocanth_mail::preview::{Capture, Samples};\n\
         use brocanth_mail::{\n\
         \x20   Address, Folder, Letter, Log, Mail, MailError, Message, MessageBuilder, Security, Smtp,\n\
         \x20   SmtpConfig,\n\
         };\n",
    ),
    (
        "@WORKER_FIELD@\n",
        "    /// Run the worker that sends queued mail in this process.\n\
         \x20   pub worker: bool,\n",
        "",
    ),
    (
        "@WORKER_DEFAULT@\n",
        "            worker: true,\n",
        "",
    ),
    (
        "@OUTBOX_FIELD@\n",
        "    /// The queue, once the jobs plugin opened it. Empty in a context built\n\
         \x20   /// before `before_start`, which sends at once.\n\
         \x20   queue: Arc<OnceLock<Queued>>,\n",
        "",
    ),
    (
        "@DELIVER_LATER@\n",
        "    /// Sends the message from a worker, after this request.\n\
         \x20   ///\n\
         \x20   /// The message waits in the pending store, and its id goes on the\n\
         \x20   /// `mail` queue: the worker retries a send the relay refused. Before\n\
         \x20   /// the queue is open -- a context built by hand -- it sends at once.\n\
         \x20   pub async fn deliver_later(&self, message: Message) -> Result<(), DeliverError> {\n\
         \x20       let Some(queued) = self.queue.get() else {\n\
         \x20           return Ok(self.mail.send(&message).await?);\n\
         \x20       };\n\
         \x20       let id = queued.pending.put(&message).await?;\n\
         \x20       if let Err(e) = queued.queue.enqueue(DeliverMail { id: id.clone() }).await {\n\
         \x20           let _ = queued.pending.delete(&id).await;\n\
         \x20           return Err(e.into());\n\
         \x20       }\n\
         \x20       Ok(())\n\
         \x20   }\n",
        "    /// Sends the message. This project has no queue, so it sends at once;\n\
         \x20   /// with the `jobs` module it goes on a queue.\n\
         \x20   pub async fn deliver_later(&self, message: Message) -> Result<(), MailError> {\n\
         \x20       self.mail.send(&message).await\n\
         \x20   }\n",
    ),
    ("@OUTBOX_NEW@\n", "            queue: Arc::default(),\n", ""),
    ("@JOB@\n", JOB, "\n"),
    (
        "@PLUGIN_FIELDS@\n",
        "    /// The worker that sends queued mail, kept to stop it.\n\
         \x20   worker: Option<WorkerHandle>,\n",
        "",
    ),
    ("@PLUGIN_NEW@\n", "            worker: None,\n", ""),
    ("@STAGES@\n", STAGES, "\n"),
];

/// Without `jobs`: the whole application starts, with the settings
/// `cargo run` reads.
const APP_TEST: &str = "
    /// The settings `cargo run` reads: the development file, or the
    /// literal in `src/plugins/mod.rs`.
    #[test]
    fn the_application_starts_with_its_settings() {
        if let Err(e) = crate::app::build() {
            panic!(\"{e}\");
        }
    }
";

/// The job, with `jobs`.
const JOB: &str = r#"
/// What `deliver_later` can fail with: the queue refused the row, or there
/// was no queue and the relay refused the message.
#[derive(Debug)]
pub enum DeliverError {
    Queue(brocanth_jobs::Error),
    Mail(MailError),
}

impl std::fmt::Display for DeliverError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Queue(e) => write!(f, "the mail was not queued: {e}"),
            Self::Mail(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for DeliverError {}

impl From<brocanth_jobs::Error> for DeliverError {
    fn from(e: brocanth_jobs::Error) -> Self {
        Self::Queue(e)
    }
}

impl From<MailError> for DeliverError {
    fn from(e: MailError) -> Self {
        Self::Mail(e)
    }
}

/// The queue and the store a queued message waits in, once the jobs
/// plugin opened the queue.
struct Queued {
    queue: Queue,
    pending: Arc<dyn Pending>,
}

/// One message, sent from the `mail` queue.
///
/// The payload is the id of a row in the pending store, not the message:
/// a reset link must not wait in the jobs table, in the jobs tab or in a
/// backup of either. A retry reads the row again. The worker deletes the
/// row after the send, and after the last attempt, which logs the
/// recipients and the subject and ends the job, so no message waits in
/// the dead letter.
#[derive(Serialize, Deserialize)]
pub struct DeliverMail {
    pub id: String,
}

impl Job for DeliverMail {
    const NAME: &'static str = "mail.deliver";
    const QUEUE: &'static str = "mail";
    type Error = MailError;

    async fn perform(&self, cx: &JobContext) -> Result<(), Self::Error> {
        // The plugin gives its worker the mail: a job has no request context.
        let mail = cx.state::<Mail>().ok_or_else(|| {
            MailError::transport(
                "this worker was given no mail\n\
                 help: build the worker with `.state(mail)`, as MailPlugin::start does",
            )
        })?;
        let store = cx.state::<Arc<dyn Pending>>().ok_or_else(|| {
            MailError::transport(
                "this worker was given no pending store\n\
                 help: build the worker with `.state(pending)`, as MailPlugin::start does",
            )
        })?;
        let id = self.id.as_str();
        match pending::deliver(mail, store.as_ref(), id, cx.is_last_attempt()).await? {
            Delivered::Sent => {}
            Delivered::Expired => {
                crate::plugins::say!(
                    warn,
                    "[mail] mail {id} was not sent: it expired or was sent already";
                    %id
                );
            }
            Delivered::GaveUp { to, subject, error } => {
                crate::plugins::say!(
                    error,
                    "[mail] gave up on mail to {to}: {subject}: {error}";
                    %to, %subject
                );
            }
        }
        Ok(())
    }
}

"#;

/// The worker's stages, with `jobs`.
const STAGES: &str = r#"
    fn start(&mut self, lc: &mut Lifecycle<'_>) -> Result<(), PluginError> {
        // The jobs plugin publishes its queue in `before_start`, and every
        // `before_start` runs before any `start`.
        let Some(queue) = lc.services().get::<Queue>().cloned() else {
            return Err(PluginError::new(
                "[mail] the jobs plugin published no queue\n\
                 help: register the jobs plugin before the mail plugin",
            ));
        };
@PENDING_NEW@
        if let Some(outbox) = &self.outbox {
            let _ = outbox.queue.set(Queued {
                queue: queue.clone(),
                pending: Arc::clone(&pending),
            });
        }
        if !self.settings.worker {
            return Ok(());
        }
        let Some(outbox) = &self.outbox else {
            return Ok(());
        };
        let worker = Worker::builder(&queue)
            .register::<DeliverMail>()
            .queues(vec![DeliverMail::QUEUE.to_string()])
            .concurrency(2)
            .state(outbox.mail.clone())
            .state(pending)
            .start()
            .map_err(|e| {
                PluginError::new(format!(
                    "[mail] starting the worker: {e}\n\
                     help: check the jobs settings, or set `[mail] worker = false` \
                     in a process that only serves"
                ))
            })?;
        let grace = crate::plugins::shutdown_grace().map_err(PluginError::new)?;
        worker.stop_when(lc.readiness().draining(), grace);
        self.worker = Some(worker);
        Ok(())
    }

    fn begin_shutdown(&mut self, sd: &mut ShutdownCx<'_>) -> Result<(), PluginError> {
        // A message that does not go out in time goes back on the queue, and
        // another process sends it.
        if let Some(worker) = &self.worker {
            worker.stop(sd.remaining().unwrap_or(crate::app::SHUTDOWN_GRACE));
        }
        Ok(())
    }

"#;

const PLUGIN: &str = r#"//! Mail, as this application sends it.
//!
//! A page reads the `Outbox` from the context and builds a message from it,
//! so `From` is always the configured sender:
//!
//! ```ignore
//! let outbox = ctx.provided::<Outbox, _>().expect("a dispatched request");
//! let message = outbox
//!     .message()
//!     .to(brocanth_mail::Address::parse("person@example.test")?)
//!     .subject("Welcome")
//!     .text("Hello")
//!     .build()?;
//! outbox.deliver_later(message).await?;
//! ```
//!
//! # Where mail goes
//!
//! `[mail] transport` decides: `log` writes each message to the log, `folder`
//! writes each one as an `.eml` file into `[mail] folder`, and `smtp` sends it
//! to `[mail] smtp_host`. Only `smtp` delivers, so a development file copied
//! to production sends nothing to real people, and the start says so.
//!
//! The SMTP password has no flag: every user on the host can read a process's
//! arguments. Set `$<APP>_MAIL__SMTP_PASSWORD`.
//!
//! # Layout
//!
//! `outbox.letter(&Letter::new(subject, text))` puts the text inside the
//! layout of `layout.rs`: the sender's name above, `[mail] footer` below, and
//! an HTML part made from the text. `outbox.message()` builds a message with
//! no layout.
//!
//! # Preview
//!
//! In development, `preview.rs` serves each mail a module declared, drawn
//! from sample data, and each mail sent since the server started, at
//! `preview_at` in `src/modules/mail.rs` (`/_dev/mail`). Outside development
//! it is not mounted, and nothing is kept.
//!
@HEADER@
@USES@

pub mod layout;
pub mod preview;

/// What this plugin is built from.
///
/// @NOTE@
@DERIVE@
pub struct Settings {
    /// `smtp`, `log` or `folder`.
    pub transport: String,
    /// The address every message comes from.
    pub from: String,
    /// The name shown beside it. Empty for none.
    pub from_name: String,
    /// The line under every mail. Empty for none.
    pub footer: String,
    /// Where `folder` writes.
    pub folder: String,
    /// The relay.
    pub smtp_host: String,
    /// The relay's port.
    pub smtp_port: u16,
    /// `tls`, `starttls`, or `plain` for a local catcher only.
    pub smtp_security: String,
    /// The relay's user name. Empty for none.
    pub smtp_username: String,
    /// The relay's password. Empty for none. A secret: no flag sets it.
    pub smtp_password: String,
@WORKER_FIELD@
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            transport: "log".to_string(),
            from: "no-reply@example.com".to_string(),
            from_name: @TITLE@.to_string(),
            footer: @FOOTER@.to_string(),
            folder: "tmp/mail".to_string(),
            smtp_host: "localhost".to_string(),
            smtp_port: 587,
            smtp_security: "starttls".to_string(),
            smtp_username: String::new(),
            smtp_password: String::new(),
@WORKER_DEFAULT@
        }
    }
}

/// What a page sends mail through.
#[derive(Clone)]
pub struct Outbox {
    mail: Mail,
    transport: String,
    /// The preview's lists, in development only.
    preview: Option<Preview>,
@OUTBOX_FIELD@
}

/// What the mail preview shows: the samples the modules declared, and the
/// mail sent since the start.
#[derive(Clone)]
pub struct Preview {
    pub samples: Samples,
    pub sent: Arc<Capture>,
}

impl Outbox {
    /// A message from the configured sender, with no layout.
    ///
    /// `allow(dead_code)`: `letter` is the usual way, and a project may
    /// never need this one.
    #[allow(dead_code)]
    pub fn message(&self) -> MessageBuilder {
        self.mail.message()
    }

    /// A message from the configured sender: the subject, and the text inside
    /// the layout of `layout.rs`, with an HTML part made from it. Add the
    /// recipients and build it.
    pub fn letter(&self, letter: &Letter) -> MessageBuilder {
        self.mail.letter(letter)
    }

    /// The preview's lists: `None` outside development.
    pub fn preview(&self) -> Option<&Preview> {
        self.preview.as_ref()
    }

    /// Sends the message now, and waits for the transport to take it.
    ///
    /// `allow(dead_code)`: it is here for the first page that sends at once,
    /// and a project that only queues mail has none.
    #[allow(dead_code)]
    pub async fn send(&self, message: &Message) -> Result<(), MailError> {
        self.mail.send(message).await
    }

@DELIVER_LATER@

    /// Where mail goes: `smtp`, `log` or `folder`.
    #[allow(dead_code)]
    pub fn transport(&self) -> &str {
        &self.transport
    }
}

impl ContextItem for Outbox {}
@JOB@
pub struct MailPlugin {
    settings: Settings,
    /// Built at `before_start`, so this is an `Option` for the length of the
    /// build.
    outbox: Option<Outbox>,
@PLUGIN_FIELDS@
}

/// `$<APP>_ENV`, the variable the config plugin reads too.
fn environment() -> String {
    let var = format!("{}_ENV", crate::app::APP.to_uppercase().replace('-', "_"));
    std::env::var(var).unwrap_or_else(|_| "development".to_string())
}

/// Refuses `log` and `folder` outside development: both write every
/// message, reset links included, to the log or the disk.
fn check_transport(transport: &str, environment: &str) -> Result<(), PluginError> {
    if transport == "smtp" || environment == "development" {
        return Ok(());
    }
    Err(PluginError::new(format!(
        "[mail] transport is `{transport}` in `{environment}`: every message, links \
         included, would go to the log or the disk\n\
         help: set `[mail] transport = \"smtp\"` and `[mail] smtp_host` in \
         config/{environment}.toml or the environment"
    )))
}

impl MailPlugin {
    /// `[mail] from`, with `[mail] from_name` beside it.
    fn sender(&self) -> Result<Address, PluginError> {
        let s = &self.settings;
        if s.from_name.is_empty() {
            Address::parse(&s.from)
        } else {
            Address::named(&s.from_name, &s.from)
        }
        .map_err(|e| PluginError::new(format!("[mail] from: {e}\nhelp: set a plain address")))
    }

    /// The backend `[mail] transport` names.
    fn mailer(&self) -> Result<Arc<dyn brocanth_mail::Mailer>, PluginError> {
        let s = &self.settings;
        Ok(match s.transport.as_str() {
            "log" => Arc::new(Log::new(|message: &Message| {
                let to: Vec<&str> = message.to().iter().map(Address::address).collect();
                let to = to.join(", ");
                let subject = message.subject().as_str();
                let text = message.text();
                crate::plugins::say!(info, "mail to {to}: {subject}\n{text}"; %to, %subject);
            })),
            "folder" => Arc::new(Folder::new(&s.folder)),
            "smtp" => {
                let security = match s.smtp_security.as_str() {
                    "tls" => Security::ImplicitTls,
                    "starttls" => Security::StartTls,
                    "plain" => Security::PlaintextForLocalCatcherOnly,
                    other => {
                        return Err(PluginError::new(format!(
                            "[mail] smtp_security is `{other}`\n\
                             help: set it to `tls`, `starttls` or `plain`"
                        )))
                    }
                };
                let mut config = SmtpConfig::new(&s.smtp_host)
                    .with_security(security)
                    .with_port(s.smtp_port);
                if !s.smtp_username.is_empty() {
                    config = config.with_credentials(&s.smtp_username, &s.smtp_password);
                }
                // The error ends with its own `help:` line.
                Arc::new(
                    Smtp::connect(&config).map_err(|e| PluginError::new(format!("[mail] {e}")))?,
                )
            }
            other => {
                return Err(PluginError::new(format!(
                    "[mail] transport is `{other}`\nhelp: set it to `smtp`, `log` or `folder`"
                )))
            }
        })
    }
}

impl Plugin for MailPlugin {
    type Config = Settings;
    type Provides = ProvidesContext<Outbox>;
    const NAME: &'static str = "mail";

    fn new(config: Settings) -> Self {
        Self {
            settings: config,
            outbox: None,
@PLUGIN_NEW@
        }
    }

    fn before_start(&mut self, lc: &mut Lifecycle<'_>) -> Result<(), PluginError> {
        let environment = environment();
        check_transport(&self.settings.transport, &environment)?;
        let from = self.sender()?;
        // The SMTP pool spawns its upkeep on the runtime, so it needs the
        // runtime entered. It opens no connection here.
        let mailer = match tokio::runtime::Handle::try_current() {
            Ok(runtime) => {
                let _entered = runtime.enter();
                self.mailer()?
            }
            Err(_) => self.mailer()?,
        };
        if self.settings.transport != "smtp" {
            let transport = &self.settings.transport;
            crate::plugins::say!(
                warn,
                "[mail] transport is {transport}: nothing is delivered";
                %transport
            );
        }
        // In development only: the capture keeps each mail sent, and a
        // module that sends mail adds its samples to the list in its own
        // `before_start`, which runs after this one.
        let (mailer, preview) = if environment == "development" {
            let samples = Samples::new();
            lc.services_mut().insert(samples.clone());
            let sent = Arc::new(Capture::new(mailer));
            let mailer: Arc<dyn brocanth_mail::Mailer> = sent.clone();
            (mailer, Some(Preview { samples, sent }))
        } else {
            (mailer, None)
        };
        let mail = Mail::new(mailer, from).with_layout(layout::layout(&self.settings));
        self.outbox = Some(Outbox {
            mail,
            transport: self.settings.transport.clone(),
            preview,
@OUTBOX_NEW@
        });
        Ok(())
    }
@STAGES@
    fn provide(&self, cx: &mut ContextBuilder) {
        // `before_start` runs before the server is handed the application, so
        // the outbox is here by the time any request builds a context.
        if let Some(outbox) = &self.outbox {
            cx.insert(outbox.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plugin(edit: impl FnOnce(&mut Settings)) -> MailPlugin {
        let mut settings = Settings::default();
        edit(&mut settings);
        MailPlugin::new(settings)
    }

    fn refusal(result: Result<impl Sized, PluginError>) -> String {
        match result {
            Ok(_) => panic!("a wrong setting was taken"),
            Err(e) => e.to_string(),
        }
    }

    /// The defaults are what a new project starts with: a sender that
    /// does not parse stops every start.
    #[tokio::test]
    async fn the_default_settings_start() {
        let mail = plugin(|_| {});
        if let Err(e) = mail.sender() {
            panic!("the default sender: {e}");
        }
        if let Err(e) = mail.mailer() {
            panic!("the default transport: {e}");
        }
    }

    /// Each transport with each security, with and without a user name.
    /// No connection opens: the relay is asked at the first send.
    #[tokio::test]
    async fn every_transport_and_every_security_start() {
        for transport in ["log", "folder", "smtp"] {
            for security in ["tls", "starttls", "plain"] {
                for username in ["", "relay-user"] {
                    let mail = plugin(|s| {
                        s.transport = transport.to_string();
                        s.smtp_security = security.to_string();
                        s.smtp_username = username.to_string();
                        s.smtp_password = "a password".to_string();
                    });
                    if let Err(e) = mail.mailer() {
                        panic!("{transport} with {security}: {e}");
                    }
                }
            }
        }
    }

    #[tokio::test]
    async fn a_wrong_value_stops_the_start_and_says_what_to_set() {
        let transport = refusal(plugin(|s| s.transport = "pigeon".to_string()).mailer());
        assert!(transport.contains("help:"), "{transport}");
        let security = refusal(
            plugin(|s| {
                s.transport = "smtp".to_string();
                s.smtp_security = "ssl".to_string();
            })
            .mailer(),
        );
        assert!(security.contains("help:"), "{security}");
        let from = refusal(plugin(|s| s.from = "no-reply@localhost".to_string()).sender());
        assert!(from.contains("help:"), "{from}");
        let name = plugin(|s| s.from_name = "Shop\r\nBcc: list@example.com".to_string());
        assert!(name.sender().is_err(), "a line break in the sender's name");
    }

    /// `log` and `folder` write every message, reset links included: only
    /// development starts with them.
    #[test]
    fn outside_development_only_smtp_starts() {
        for transport in ["log", "folder", "smtp"] {
            let started = check_transport(transport, "development");
            assert!(started.is_ok(), "{transport}");
        }
        for transport in ["log", "folder"] {
            let refused = refusal(check_transport(transport, "production"));
            assert!(refused.contains("help:"), "{refused}");
        }
        assert!(check_transport("smtp", "production").is_ok());
    }
@APP_TEST@}
"#;

#[cfg(test)]
mod tests {
    use brocanth_scaffold::Project;

    /// The title is free text: a quote or a backslash in it stays inside the
    /// string literal of the sender's name.
    #[test]
    fn a_quote_in_the_title_stays_in_its_string() {
        let title = r#"Bob's "Shop" \ Co"#;
        let known = ["mail", "config", "jobs", "jobs-memory", "db"];
        let project = Project::new("shop", title, &["mail"], &known);
        let text = super::plugin_rs(&project);
        assert!(
            text.contains(r#"from_name: "Bob's \"Shop\" \\ Co".to_string(),"#),
            "{text}"
        );
    }
}
