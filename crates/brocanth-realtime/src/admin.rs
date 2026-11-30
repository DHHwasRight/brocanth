//! The broker, as a tab in `brocanth-admin`.
//!
//! One screen, because the broker has one question worth asking.
//!
//! # What a reader sees first, and why
//!
//! PocketBase's realtime screen shows how many clients are connected. That
//! number is easy to read and it says nothing: a thousand idle connections
//! cost nothing, and forty subscriptions on the slow path cost a policy
//! evaluation each, per write, for ever.
//!
//! So the first thing on this screen is the **indexed / scanned split**.
//! `indexed` is a map lookup; `scanned` is an in-memory evaluation per
//! subscription per change. The crate documentation calls the second one the
//! fallback and says it is still better than PocketBase's only path — but it
//! is the path you want to leave, and [`Broker::audit`] names the topic and
//! the reason, which is what the table under the split is.
//!
//! Clients, subscriptions and topics are under that, as the size of the
//! thing. They are the context for the split, not the headline.
//!
//! # Read only, on purpose
//!
//! There is no disconnect button and no unsubscribe button. A broker's state
//! belongs to the connections that made it: closing a client from a
//! backoffice tab is an operation the transport owns, and this crate does not
//! ship the transport. So the panel ignores
//! [`PanelRequest::can_act`](brocanth_admin::panel::PanelRequest::can_act) —
//! there is nothing to hide from a reader who may not act.
//!
//! # Across the backoffice wire
//!
//! [`RealtimeData`] is the tab's data contract (docs/backoffice.md §8.4,
//! S9): the broker's stats and audit, and the name of the replica that
//! answered. The broker implements it in the process that holds it;
//! [`RemoteRealtime`] reads it through the backoffice wire, and
//! [`RealtimeServe`] answers there. One call, read only: it needs
//! `realtime.read`. With more than one replica, the answer is one
//! replica's, and the screen names it (§8.7, question 7).
//!
//! # Why this lives here and not in the admin
//!
//! The same reason `brocanth-jobs` gives. `brocanth-admin` has four
//! dependencies and intends to keep them; a realtime tab written there would
//! put the broker in the binary of every application with a backoffice. The
//! admin owns the seam and this crate owns the screen, behind an `admin`
//! feature that is off.

use std::sync::Arc;

use async_trait::async_trait;
use brocanth_admin::admin::AdminError;
use brocanth_admin::panel::remote::{PanelServe, PanelWire};
use brocanth_admin::panel::{Panel, PanelPage, PanelRequest};
use brocanth_admin::policy::{Level, Principal};
use brocanth_admin::view::render;
use serde::{Deserialize, Serialize};

use crate::broker::{Broker, Stats};

/// The tab's key when nothing says else: its RBAC resource, and its name
/// on the backoffice wire.
pub const TAB: &str = "realtime";

/// The most slow-path topics one answer carries (P7). The screen shows
/// that many and says how many more there are.
pub const MAX_FALLBACKS: usize = 500;

/// What the realtime tab reads (docs/backoffice.md §8.4, S9).
#[async_trait]
pub trait RealtimeData: Send + Sync + 'static {
    /// The broker's stats and audit, and the replica's name.
    ///
    /// # Errors
    ///
    /// The failure as text, with a `help:` line.
    async fn read(&self, who: &Principal<'_>) -> Result<RealtimeView, String>;
}

/// One replica's broker, as the tab shows it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RealtimeView {
    /// Which replica answered: `$HOSTNAME` (a pod's name in a cluster), or
    /// `this process`.
    pub replica: String,
    /// Connections held.
    pub clients: u64,
    /// Subscriptions held.
    pub subscriptions: u64,
    /// Topics with a subscriber.
    pub topics: u64,
    /// Subscriptions on the index.
    pub indexed: u64,
    /// Subscriptions checked per change.
    pub scanned: u64,
    /// Subscriptions the policy denies outright.
    pub never: u64,
    /// The topics on the slow path, at most [`MAX_FALLBACKS`].
    pub fallbacks: Vec<FallbackView>,
    /// How many slow-path topics the answer left out.
    pub more: u64,
}

/// One topic on the slow path, owned.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FallbackView {
    /// Where.
    pub topic: String,
    /// Why there is no key.
    pub reason: String,
    /// How many subscriptions pay for it.
    pub subscribers: u64,
}

/// The replica's name, for the screen.
fn replica() -> String {
    std::env::var("HOSTNAME")
        .ok()
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| "this process".to_string())
}

#[async_trait]
impl RealtimeData for Broker {
    async fn read(&self, _who: &Principal<'_>) -> Result<RealtimeView, String> {
        Ok(view(&self.stats(), &self.audit(), replica()))
    }
}

/// The view of one snapshot and one audit.
fn view(stats: &Stats, audit: &[crate::broker::Fallback], replica: String) -> RealtimeView {
    RealtimeView {
        replica,
        clients: stats.clients as u64,
        subscriptions: stats.subscriptions as u64,
        topics: stats.topics as u64,
        indexed: stats.indexed as u64,
        scanned: stats.scanned as u64,
        never: stats.never as u64,
        fallbacks: audit
            .iter()
            .take(MAX_FALLBACKS)
            .map(|f| FallbackView {
                topic: f.topic.to_string(),
                reason: f.reason.to_string(),
                subscribers: f.subscribers as u64,
            })
            .collect(),
        more: audit.len().saturating_sub(MAX_FALLBACKS) as u64,
    }
}

/// One call of the realtime contract. There is one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RealtimeCall {
    /// [`RealtimeData::read`]. Needs `realtime.read`.
    Read,
}

/// The data side of the realtime tab on the backoffice wire.
pub struct RealtimeServe(Arc<dyn RealtimeData>);

impl RealtimeServe {
    /// Serves `data`.
    pub fn new(data: Arc<dyn RealtimeData>) -> RealtimeServe {
        RealtimeServe(data)
    }

    /// As the wire server takes it.
    pub fn shared(self) -> Arc<dyn PanelServe> {
        Arc::new(self)
    }
}

impl std::fmt::Debug for RealtimeServe {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RealtimeServe")
    }
}

fn decode(call: &str) -> Result<RealtimeCall, String> {
    serde_json::from_str(call).map_err(|e| format!("a realtime call did not decode: {e}"))
}

#[async_trait]
impl PanelServe for RealtimeServe {
    fn level(&self, call: &str) -> Result<Level, String> {
        decode(call).map(|_| Level::Read)
    }

    async fn serve(&self, who: &Principal<'_>, call: &str) -> Result<String, String> {
        let RealtimeCall::Read = decode(call)?;
        let view = self.0.read(who).await?;
        serde_json::to_string(&view).map_err(|e| format!("a realtime answer did not encode: {e}"))
    }
}

/// The realtime tab's data in another process, through the backoffice wire.
pub struct RemoteRealtime {
    wire: Arc<dyn PanelWire>,
    tab: String,
}

impl RemoteRealtime {
    /// The broker behind `wire`, at the tab `tab`.
    pub fn new(wire: Arc<dyn PanelWire>, tab: impl Into<String>) -> RemoteRealtime {
        RemoteRealtime {
            wire,
            tab: tab.into(),
        }
    }
}

impl std::fmt::Debug for RemoteRealtime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RemoteRealtime")
    }
}

#[async_trait]
impl RealtimeData for RemoteRealtime {
    async fn read(&self, who: &Principal<'_>) -> Result<RealtimeView, String> {
        let call = serde_json::to_string(&RealtimeCall::Read)
            .map_err(|e| format!("a realtime call did not encode: {e}"))?;
        let answer = self.wire.send(who, &self.tab, call).await?;
        serde_json::from_str(&answer).map_err(|e| format!("a realtime answer did not decode: {e}"))
    }
}

/// The panel's stylesheet, built from `style/panel.css` and inlined by the
/// screen. See `style/README.md`.
pub(crate) const STYLE: &str = include_str!("admin.css");

/// The broker as a tab.
///
/// ```ignore
/// AdminConfig::new().panel(RealtimePanel::new(broker.clone()))
/// ```
pub struct RealtimePanel {
    source: Source,
    key: String,
    label: String,
}

/// Where the tab reads the broker.
enum Source {
    /// The broker of this process.
    Broker(Arc<Broker>),
    /// Any data side: another process, through the wire.
    Data(Arc<dyn RealtimeData>),
}

impl RealtimePanel {
    /// The panel, at `realtime`, labelled "Realtime".
    pub fn new(broker: Arc<Broker>) -> Self {
        Self {
            source: Source::Broker(broker),
            key: TAB.to_string(),
            label: "Realtime".to_string(),
        }
    }

    /// A different key, for an application that already has a `realtime`
    /// model or runs two brokers.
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

    /// A tab over any [`RealtimeData`]: [`RemoteRealtime`] in the
    /// backoffice binary, which reads the application's broker through the
    /// wire.
    pub fn over(data: Arc<dyn RealtimeData>) -> Self {
        Self {
            source: Source::Data(data),
            key: TAB.to_string(),
            label: "Realtime".to_string(),
        }
    }

    fn data(&self) -> Arc<dyn RealtimeData> {
        match &self.source {
            Source::Broker(broker) => Arc::clone(broker) as Arc<dyn RealtimeData>,
            Source::Data(data) => Arc::clone(data),
        }
    }

    async fn overview(&self, who: &Principal<'_>) -> Result<PanelPage, AdminError> {
        let view = match self.data().read(who).await {
            Ok(view) => view,
            Err(e) => {
                return Ok(PanelPage::body(
                    "Realtime",
                    format!(
                        "<p role=\"alert\">The broker could not be read: {}</p>",
                        escape(&e)
                    ),
                ))
            }
        };
        let ctx = overview(&view);
        let html = render(
            &|ctx: &OverviewCtx, w: &mut rsx::Writer<'_>| {
                use rsx::Template as _;
                crate::admin_templates::overview::Overview { ctx }.render(w)
            },
            &ctx,
        )?;
        Ok(PanelPage::body("Realtime", html))
    }
}

#[async_trait]
impl Panel for RealtimePanel {
    fn key(&self) -> &str {
        &self.key
    }

    fn label(&self) -> String {
        self.label.clone()
    }

    fn serve(&self) -> Option<Arc<dyn PanelServe>> {
        match &self.source {
            Source::Broker(broker) => {
                Some(RealtimeServe::new(Arc::clone(broker) as Arc<dyn RealtimeData>).shared())
            }
            Source::Data(_) => None,
        }
    }

    fn remote(&self, wire: Arc<dyn PanelWire>) -> Option<Arc<dyn Panel>> {
        Some(Arc::new(
            RealtimePanel::over(Arc::new(RemoteRealtime::new(wire, self.key.clone())))
                .at(self.key.clone())
                .labelled(self.label.clone()),
        ))
    }

    async fn render(&self, r: PanelRequest<'_>) -> Result<Option<PanelPage>, AdminError> {
        // Nothing here changes anything, so a POST is not a screen this
        // panel serves and the admin turns it into a 404.
        if r.post || !r.path.is_empty() {
            return Ok(None);
        }
        self.overview(&r.principal).await.map(Some)
    }
}

// ---------------------------------------------------------------------------
// Reading the broker into what the screen prints
// ---------------------------------------------------------------------------

/// Builds the screen's context from one snapshot and one audit.
///
/// A free function and not a method, because it is the whole of the panel's
/// judgement — which sentence the split gets — and a test reads better
/// against a [`Stats`] it built than against a broker it had to populate.
fn overview(stats: &RealtimeView) -> OverviewCtx {
    let indexed = stats.indexed;
    let scanned = stats.scanned;
    let reachable = indexed + scanned;

    OverviewCtx {
        replica: format!(
            "The numbers of {}, the replica that answered. Each replica holds its own \
             connections.",
            stats.replica
        ),
        healthy: scanned == 0,
        verdict: match (reachable, scanned) {
            (0, _) => "Nothing is subscribed, so the index has nothing to do yet.".to_string(),
            (_, 0) => "Every subscription is on the index. A write is a map lookup.".to_string(),
            (_, 1) => {
                "One subscription is checked by hand on every change of its topic.".to_string()
            }
            (_, n) => {
                format!("{n} subscriptions are checked by hand on every change of their topic.")
            }
        },
        indexed,
        scanned,
        share: match reachable {
            0 => String::new(),
            total => format!(
                "{}% of what can receive is on the index.",
                indexed * 100 / total
            ),
        },
        counts: vec![
            CountCard {
                label: "Clients".to_string(),
                value: stats.clients,
                note: "connections held".to_string(),
            },
            CountCard {
                label: "Subscriptions".to_string(),
                value: stats.subscriptions,
                note: "across every client".to_string(),
            },
            CountCard {
                label: "Topics".to_string(),
                value: stats.topics,
                note: "with at least one subscriber".to_string(),
            },
            CountCard {
                label: "Denied".to_string(),
                value: stats.never,
                note: "subscribed, and the policy says never".to_string(),
            },
        ],
        // The one number that is a bug rather than a cost, said in words.
        denied: match stats.never {
            0 => String::new(),
            1 => "One subscription receives nothing at all: its policy denies the subject \
                  outright. That is usually a mistake in the policy rather than an intent."
                .to_string(),
            n => format!(
                "{n} subscriptions receive nothing at all: their policy denies the subject \
                 outright. That is usually a mistake in the policy rather than an intent."
            ),
        },
        fallbacks: stats
            .fallbacks
            .iter()
            .map(|f| FallbackRow {
                topic: f.topic.clone(),
                reason: f.reason.clone(),
                subscribers: f.subscribers,
            })
            .collect(),
    }
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

// ---------------------------------------------------------------------------
// What the template is given
// ---------------------------------------------------------------------------
//
// Every field is already what the screen prints. No arithmetic and no
// judgement happens in a template, which is what lets somebody replace it
// without reimplementing the sentences above.

/// One of the four numbers under the split.
pub struct CountCard {
    /// What it counts.
    pub label: String,
    /// How many.
    pub value: u64,
    /// The half-line under it.
    pub note: String,
}

/// One topic on the slow path.
pub struct FallbackRow {
    /// Where, as `collection` or `collection/42`.
    pub topic: String,
    /// Why there is no key, verbatim from the policy.
    pub reason: String,
    /// How many subscriptions pay for it, per change of this topic.
    pub subscribers: u64,
}

/// The screen.
pub struct OverviewCtx {
    /// Which replica the numbers are of.
    pub replica: String,
    /// Whether nothing is on the slow path.
    pub healthy: bool,
    /// The sentence the split gets.
    pub verdict: String,
    /// Subscriptions on a key, or on everyone.
    pub indexed: u64,
    /// Subscriptions evaluated on every change.
    pub scanned: u64,
    /// "95% of what can receive is on the index.", or empty when nothing can.
    pub share: String,
    /// Clients, subscriptions, topics, denied.
    pub counts: Vec<CountCard>,
    /// What the denied count means, or empty when it is zero.
    pub denied: String,
    /// One row per topic with a subscriber on the slow path.
    pub fallbacks: Vec<FallbackRow>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stats(indexed: usize, scanned: usize, never: usize) -> RealtimeView {
        let stats = Stats {
            clients: 1,
            subscriptions: indexed + scanned + never,
            topics: 1,
            indexed,
            scanned,
            never,
        };
        view(&stats, &[], "web-1".to_string())
    }

    #[test]
    fn an_empty_broker_does_not_claim_a_perfect_index() {
        let ctx = overview(&stats(0, 0, 0));
        assert!(ctx.healthy);
        assert!(
            ctx.verdict.contains("Nothing is subscribed"),
            "{}",
            ctx.verdict
        );
        assert!(ctx.share.is_empty());
    }

    #[test]
    fn one_scanned_subscription_is_said_in_the_singular() {
        let ctx = overview(&stats(3, 1, 0));
        assert!(!ctx.healthy);
        assert_eq!(ctx.share, "75% of what can receive is on the index.");
        assert!(
            ctx.verdict.starts_with("One subscription"),
            "{}",
            ctx.verdict
        );
    }

    #[test]
    fn a_denied_subscription_is_called_out_as_a_likely_bug() {
        let ctx = overview(&stats(1, 0, 2));
        assert!(
            ctx.denied.contains("2 subscriptions receive nothing"),
            "{}",
            ctx.denied
        );
    }
}
