//! The mail preview of a development server: each mail the application
//! can send, drawn from sample data, and each mail it sent since it
//! started.
//!
//! Three parts, and the `mail` module wires them into a project:
//!
//! * [`Samples`] is the list of mails the application can send. A module
//!   that sends mail adds its own, with a function that builds the
//!   [`Letter`] from sample data: the same function its page calls with
//!   real data. So the preview shows what a person would get.
//! * [`Capture`] wraps the transport and keeps the last
//!   [`Capture::LIMIT`] messages it sent, in memory.
//! * [`index_page`] and [`message_page`] draw them: the subject, the
//!   addresses and the headers, and the text and the HTML parts side by
//!   side.
//!
//! # Decisions
//!
//! * **Development only, and twice over.** A sent mail holds reset links
//!   and sign-in codes. The `mail` module mounts the routes only when
//!   `$<APP>_ENV` is `development`, and builds the capture and the samples
//!   only then too, so a handler that was mounted by mistake finds nothing
//!   to show and answers 404.
//! * **In memory, for this process.** The capture forgets everything at a
//!   restart, and keeps only the last [`Capture::LIMIT`] messages. A list
//!   that grows without end is a leak, and the `folder` transport keeps
//!   each message on disk for longer.
//! * **The HTML part is in a sandboxed `<iframe srcdoc>`.** The mail's
//!   markup runs no script and reaches no cookie of the application, and
//!   [`CSP`] lets the page load nothing from outside.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;

use crate::error::MailError;
use crate::layout::{escape, Letter};
use crate::mailer::Mailer;
use crate::message::Message;

/// The `Content-Security-Policy` of a preview page: nothing from outside,
/// no script, no form, and the page in no frame of another site.
pub const CSP: &str = "default-src 'none'; style-src 'unsafe-inline'; img-src data: https:; \
                       frame-src 'self'; frame-ancestors 'self'; base-uri 'none'; \
                       form-action 'none'";

/// A function that builds a letter from sample data.
type Build = dyn Fn() -> Letter + Send + Sync;

/// One mail the application can send, with the sample data to draw it.
#[derive(Clone)]
pub struct Sample {
    key: String,
    title: String,
    module: String,
    build: Arc<Build>,
}

impl Sample {
    /// The part of the preview's path that names it: `auth-reset`.
    pub fn key(&self) -> &str {
        &self.key
    }

    /// What the mail is, for the list: `Reset your password`.
    pub fn title(&self) -> &str {
        &self.title
    }

    /// The module that sends it: `auth-screens`.
    pub fn module(&self) -> &str {
        &self.module
    }

    /// The letter, built from the sample data.
    pub fn letter(&self) -> Letter {
        (self.build)()
    }
}

impl std::fmt::Debug for Sample {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sample")
            .field("key", &self.key)
            .field("module", &self.module)
            .finish_non_exhaustive()
    }
}

/// The mails an application can send, as the modules that send them
/// declared them. Cheap to clone: the clones share one list.
#[derive(Clone, Debug, Default)]
pub struct Samples(Arc<Mutex<Vec<Sample>>>);

impl Samples {
    /// An empty list.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a mail that `module` sends. `build` makes its letter from
    /// sample data, with the function the real send calls. A second sample
    /// with the same key replaces the first.
    ///
    /// # Panics
    /// When `key` is not lower-case ASCII letters, digits and `-`: it is a
    /// part of a path, and a literal in the code that calls this.
    pub fn add(
        &self,
        module: &str,
        key: &str,
        title: &str,
        build: impl Fn() -> Letter + Send + Sync + 'static,
    ) {
        assert!(
            !key.is_empty()
                && key
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
            "the mail sample key `{key}` is not lower-case letters, digits and `-`\n\
             help: name it like `auth-reset`"
        );
        let sample = Sample {
            key: key.to_string(),
            title: title.to_string(),
            module: module.to_string(),
            build: Arc::new(build),
        };
        let mut list = self.lock();
        match list.iter_mut().find(|s| s.key == key) {
            Some(old) => *old = sample,
            None => list.push(sample),
        }
    }

    /// Every sample, in the order they were added.
    pub fn list(&self) -> Vec<Sample> {
        self.lock().clone()
    }

    /// The sample with this key.
    pub fn get(&self, key: &str) -> Option<Sample> {
        self.lock().iter().find(|s| s.key == key).cloned()
    }

    /// A poisoned lock is taken anyway: there is no invariant across the
    /// list to protect.
    fn lock(&self) -> MutexGuard<'_, Vec<Sample>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// One message the capture saw go out.
#[derive(Clone, Debug)]
pub struct Captured {
    /// Its number in this process, from 1.
    pub id: u64,
    /// When the transport took it.
    pub at: SystemTime,
    /// The message as it was sent.
    pub message: Message,
}

/// A transport that keeps what it sends: each message goes to the inner
/// transport, and when that took it, into a list of the last
/// [`Capture::LIMIT`].
pub struct Capture {
    inner: Arc<dyn Mailer>,
    kept: Mutex<VecDeque<Captured>>,
    next: AtomicU64,
}

impl Capture {
    /// How many messages the capture keeps. The oldest goes first.
    pub const LIMIT: usize = 50;

    /// A capture in front of `inner`.
    pub fn new(inner: Arc<dyn Mailer>) -> Self {
        Self {
            inner,
            kept: Mutex::new(VecDeque::new()),
            next: AtomicU64::new(1),
        }
    }

    /// The messages sent, the newest first.
    pub fn sent(&self) -> Vec<Captured> {
        self.lock().iter().rev().cloned().collect()
    }

    /// The message with this number, while the capture keeps it.
    pub fn get(&self, id: u64) -> Option<Captured> {
        self.lock().iter().find(|c| c.id == id).cloned()
    }

    fn lock(&self) -> MutexGuard<'_, VecDeque<Captured>> {
        self.kept.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl std::fmt::Debug for Capture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Capture")
            .field("kept", &self.lock().len())
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl Mailer for Capture {
    async fn send(&self, message: &Message) -> Result<(), MailError> {
        self.inner.send(message).await?;
        let captured = Captured {
            id: self.next.fetch_add(1, Ordering::Relaxed),
            at: SystemTime::now(),
            message: message.clone(),
        };
        let mut kept = self.lock();
        kept.push_back(captured);
        while kept.len() > Self::LIMIT {
            kept.pop_front();
        }
        Ok(())
    }
}

/// The preview's first page: every sample, then every message sent, each
/// a link under `prefix`.
pub fn index_page(prefix: &str, samples: &[Sample], sent: &[Captured]) -> String {
    let prefix = prefix.trim_end_matches('/');
    let mut body = String::new();
    body.push_str("<h1>Mail</h1>\n<h2>What this application sends</h2>\n");
    if samples.is_empty() {
        body.push_str(
            "<p>No module declared a mail. A module adds one with \
             <code>brocanth_mail::Samples::add</code>.</p>\n",
        );
    } else {
        body.push_str("<table>\n<tr><th>Mail</th><th>Module</th></tr>\n");
        for sample in samples {
            let _ = writeln!(
                body,
                "<tr><td><a href=\"{prefix}/sample/{key}\">{title}</a></td><td>{module}</td></tr>",
                key = escape(sample.key()),
                title = escape(sample.title()),
                module = escape(sample.module()),
            );
        }
        body.push_str("</table>\n");
    }
    let _ = writeln!(
        body,
        "<h2>Sent since this server started</h2>\n<p class=\"note\">The last {} \
         messages, in memory. A restart forgets them.</p>",
        Capture::LIMIT
    );
    if sent.is_empty() {
        body.push_str("<p>Nothing yet.</p>\n");
    } else {
        body.push_str("<table>\n<tr><th>At (UTC)</th><th>To</th><th>Subject</th></tr>\n");
        for c in sent {
            let to: Vec<&str> = c.message.recipients().iter().map(|a| a.address()).collect();
            let _ = writeln!(
                body,
                "<tr><td>{at}</td><td>{to}</td><td><a href=\"{prefix}/sent/{id}\">{subject}</a></td></tr>",
                at = clock(c.at),
                to = escape(&to.join(", ")),
                id = c.id,
                subject = escape(c.message.subject().as_str()),
            );
        }
        body.push_str("</table>\n");
    }
    page("Mail", &body)
}

/// One message: the subject, the addresses, the headers, and the two
/// parts side by side. `heading` says where it came from.
pub fn message_page(prefix: &str, heading: &str, message: &Message) -> String {
    let prefix = prefix.trim_end_matches('/');
    let mut body = String::new();
    let _ = writeln!(
        body,
        "<p><a href=\"{prefix}\">All mail</a></p>\n<h1>{}</h1>\n<p class=\"note\">{}</p>",
        escape(message.subject().as_str()),
        escape(heading),
    );
    body.push_str("<table class=\"fields\">\n");
    let mut field = |name: &str, list: &[crate::Address]| {
        if !list.is_empty() {
            let shown: Vec<String> = list.iter().map(ToString::to_string).collect();
            let _ = writeln!(
                body,
                "<tr><th>{name}</th><td>{}</td></tr>",
                escape(&shown.join(", "))
            );
        }
    };
    field("From", std::slice::from_ref(message.from()));
    field("To", message.to());
    field("Cc", message.cc());
    field("Reply-To", message.reply_to());
    body.push_str("</table>\n<div class=\"parts\">\n<section><h2>Text</h2>\n");
    let _ = writeln!(body, "<pre>{}</pre>", escape(message.text()));
    body.push_str("</section>\n<section><h2>HTML</h2>\n");
    match message.html() {
        Some(html) => {
            // `sandbox` with no token: no script, no form, no top-level
            // navigation, and an origin of its own.
            let _ = writeln!(
                body,
                "<iframe sandbox title=\"The HTML part\" srcdoc=\"{}\"></iframe>",
                escape(html)
            );
        }
        None => body.push_str("<p>This mail has no HTML part.</p>\n"),
    }
    body.push_str("</section>\n</div>\n<h2>Headers</h2>\n");
    let rendered = message.render();
    let text = String::from_utf8_lossy(&rendered);
    let headers = text.split("\r\n\r\n").next().unwrap_or_default();
    let _ = writeln!(
        body,
        "<pre>{}</pre>",
        escape(&headers.replace("\r\n", "\n"))
    );
    page(message.subject().as_str(), &body)
}

/// `at` as `HH:MM:SS`, in UTC.
fn clock(at: SystemTime) -> String {
    let secs = at.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()) % 86_400;
    format!("{:02}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60)
}

/// A whole preview page around `body`.
fn page(title: &str, body: &str) -> String {
    format!(
        "<!doctype html>\n<html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
         <meta name=\"robots\" content=\"noindex\">\
         <title>{} - mail preview</title>\n<style>{STYLE}</style></head>\n\
         <body>\n<p class=\"banner\">Development only: this page is not served \
         outside development.</p>\n{body}</body></html>\n",
        escape(title)
    )
}

const STYLE: &str = "body{font:15px/1.5 system-ui,sans-serif;margin:0 auto;max-width:1200px;\
padding:16px;color:#18181b}\
.banner{background:#fef3c7;padding:6px 10px;font-size:13px}\
.note{color:#71717a;font-size:13px}\
table{border-collapse:collapse;margin:8px 0}\
th,td{text-align:left;padding:4px 12px 4px 0;vertical-align:top}\
.parts{display:grid;grid-template-columns:repeat(auto-fit,minmax(320px,1fr));gap:16px}\
pre{white-space:pre-wrap;word-break:break-word;background:#f4f4f5;padding:12px;margin:0}\
iframe{width:100%;height:560px;border:1px solid #e4e4e7}";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{rt, Address, Mail, Memory, Standard};

    fn mail(inner: Arc<dyn Mailer>) -> Mail {
        Mail::new(inner, Address::named("Shop", "no-reply@shop.test").unwrap())
            .with_layout(Arc::new(Standard::new("Shop").footer("Footer")))
    }

    fn reset() -> Letter {
        Letter::new("Reset your password", "Open https://shop.test/reset/abc")
    }

    #[test]
    fn the_index_lists_each_sample_and_its_page_renders_both_parts() {
        let samples = Samples::new();
        samples.add("auth-screens", "auth-reset", "Reset your password", reset);
        samples.add("auth-otp", "auth-code", "Your sign-in code", || {
            Letter::new("Your sign-in code", "123456")
        });
        let index = index_page("/_dev/mail", &samples.list(), &[]);
        assert!(
            index.contains("href=\"/_dev/mail/sample/auth-reset\""),
            "{index}"
        );
        assert!(
            index.contains("href=\"/_dev/mail/sample/auth-code\""),
            "{index}"
        );

        let sample = samples.get("auth-reset").expect("declared");
        let message = mail(Arc::new(Memory::new()))
            .letter(&sample.letter())
            .to(Address::parse("ada@example.com").unwrap())
            .build()
            .unwrap();
        let page = message_page("/_dev/mail", "A sample", &message);
        assert!(page.contains("<h1>Reset your password</h1>"), "{page}");
        assert!(page.contains("ada@example.com"), "{page}");
        assert!(
            page.contains("Shop &lt;no-reply@shop.test&gt;") || page.contains("no-reply@shop.test")
        );
        assert!(
            page.contains("<pre>Shop\n\nOpen https://shop.test/reset/abc"),
            "{page}"
        );
        assert!(page.contains("<iframe sandbox"), "{page}");
        assert!(page.contains("Subject: Reset your password"), "{page}");
    }

    #[test]
    fn the_capture_keeps_what_went_out_newest_first_and_forgets_the_oldest() {
        let memory = Arc::new(Memory::new());
        let capture = Arc::new(Capture::new(memory.clone()));
        let mail = mail(capture.clone());
        for n in 0..(Capture::LIMIT + 2) {
            let message = mail
                .letter(&Letter::new(format!("Mail {n}"), "body"))
                .to(Address::parse("ada@example.com").unwrap())
                .build()
                .unwrap();
            rt::block_on(mail.send(&message)).unwrap();
        }
        assert_eq!(memory.len(), Capture::LIMIT + 2, "every mail went on");
        let sent = capture.sent();
        assert_eq!(sent.len(), Capture::LIMIT);
        assert_eq!(
            sent[0].message.subject().as_str(),
            format!("Mail {}", Capture::LIMIT + 1)
        );
        assert!(capture.get(1).is_none(), "the oldest is gone");
        let newest = capture.get(sent[0].id).expect("kept");
        let index = index_page("/_dev/mail/", &[], &sent);
        assert!(
            index.contains(&format!("href=\"/_dev/mail/sent/{}\"", newest.id)),
            "{index}"
        );
    }

    #[test]
    fn a_message_the_transport_refused_is_not_listed() {
        struct Refuse;
        #[async_trait]
        impl Mailer for Refuse {
            async fn send(&self, _: &Message) -> Result<(), MailError> {
                Err(MailError::transport("no"))
            }
        }
        let capture = Capture::new(Arc::new(Refuse));
        let message = Message::builder(Address::parse("a@shop.test").unwrap())
            .to(Address::parse("b@shop.test").unwrap())
            .build()
            .unwrap();
        assert!(rt::block_on(capture.send(&message)).is_err());
        assert!(capture.sent().is_empty());
    }

    #[test]
    fn the_html_part_cannot_leave_its_frame() {
        let message = Message::builder(Address::parse("a@shop.test").unwrap())
            .to(Address::parse("b@shop.test").unwrap())
            .subject("<script>alert(1)</script>")
            .text("t")
            .html("<script>alert(2)</script>\"><b>x</b>")
            .build()
            .unwrap();
        let page = message_page("/_dev/mail", "sent", &message);
        assert!(!page.contains("<script>"), "{page}");
        assert!(page.contains("srcdoc=\"&lt;script&gt;alert(2)&lt;/script&gt;&quot;&gt;"));
    }

    #[test]
    #[should_panic(expected = "help:")]
    fn a_key_that_is_not_a_path_part_is_refused() {
        Samples::new().add("m", "a/b", "t", reset);
    }
}
