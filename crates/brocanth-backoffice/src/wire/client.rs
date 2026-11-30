//! The backoffice's half of the wire: a [`TabData`] that sends each call
//! to the application (W7, W8), with the session of the request it serves
//! (S4, S5).

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use brocanth_admin::discovery::RegistryEntry;
use brocanth_admin::panel::remote::PanelWire;
use brocanth_admin::policy::Principal;

use super::cache::Cards;
use super::journal::{JournalEntry, RemoteJournal};
use super::session::{cookie_value, cookies};
use super::sign::{now, sign, ServiceSecret};
use super::{
    check_url, Ask, Replied, Reply, Welcome, NONCE_HEADER, PATH, SIGNATURE_HEADER, STAFF_TTL,
    TIME_HEADER, VERSION,
};
use crate::contract::{
    Answer, Call, Caller, Claim, ErrorKind, SharedTabs, StaffCard, TabData, TabError,
    TabTransaction, Write,
};

/// How long one request may take, connect included.
const TIMEOUT: Duration = Duration::from_secs(30);

/// What the client compares the application's fingerprint with (S7).
type Expect = Box<dyn Fn() -> String + Send + Sync>;

/// A [`TabData`] over HTTP: the backoffice's half of the wire.
///
/// Its first request is `Hello`, which reads the registry, the data side's
/// check, the configuration's fingerprint and where staff sign in (W7). The
/// client keeps the first answer that passed; a failed `Hello` is sent again
/// at the next ask (S18). [`WireClient::connect`] sends it before it returns;
/// [`WireClient::lazy`] sends it when the admin first asks for the registry
/// or the check, on a thread of its own, because the admin builds
/// synchronously. Either way a failure is the client's [`TabData::check`]
/// error, so the admin's start-time check stops the start with it.
///
/// Each call carries the session of the request this task serves
/// ([`super::with_cookies`]), never a claim: the application decides who
/// asks.
#[derive(Clone)]
pub struct WireClient {
    inner: Arc<Inner>,
    /// A session every call of this handle carries, whatever the request.
    pinned: Option<Arc<str>>,
}

impl std::fmt::Debug for WireClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WireClient")
            .field("url", &self.inner.url)
            .finish_non_exhaustive()
    }
}

struct Inner {
    /// The wire's full URL: the application's, then [`PATH`].
    url: String,
    /// The secret, or why there is none to use.
    secret: Result<ServiceSecret, TabError>,
    http: reqwest::Client,
    /// The first `Hello` that passed. A failed one is not kept, so the
    /// next ask sends it again (S18).
    hello: OnceLock<Welcome>,
    /// This build's own fingerprint, computed when `Hello` is answered.
    expect: Option<Expect>,
    /// The members of staff this binary resolved, for `staff_ttl` (S6).
    cards: Cards<Option<StaffCard>>,
}

impl WireClient {
    /// The client of the application at `base` (`http://127.0.0.1:3000`),
    /// connected: `Hello` is answered before this returns.
    ///
    /// # Errors
    ///
    /// When the application cannot be reached, refuses the secret, or
    /// speaks another version; with a `help:` line.
    pub async fn connect(base: &str, secret: ServiceSecret) -> Result<WireClient, TabError> {
        let client = WireClient::build(base, Ok(secret));
        client.connected().await
    }

    /// Sends `Hello` now, when nobody did, and answers this client once it
    /// passed.
    ///
    /// # Errors
    ///
    /// As [`WireClient::connect`], and a fingerprint that differs (S7).
    pub async fn connected(self) -> Result<WireClient, TabError> {
        if self.inner.hello.get().is_none() {
            let welcome = self.inner.hello_with(&self.inner.http).await?;
            let _ = self.inner.hello.set(welcome);
        }
        Ok(self)
    }

    /// Sends `Hello` now, whether one passed before or not, and answers
    /// whether this one passed: the application answers, speaks this
    /// version and has this build's fingerprint. The first `Hello` that
    /// passed is the one the client keeps: its registry and its sign-in
    /// are fixed for the build (S6).
    ///
    /// The standalone backoffice binary sends it every few seconds: its
    /// `/readyz` follows the last answer (S18).
    ///
    /// # Errors
    ///
    /// As [`WireClient::connected`].
    pub async fn hello_again(&self) -> Result<(), TabError> {
        let welcome = self.inner.hello_with(&self.inner.http).await?;
        let _ = self.inner.hello.set(welcome);
        Ok(())
    }

    /// Whether a `Hello` passed, once at least. Sends nothing.
    pub fn has_welcome(&self) -> bool {
        self.inner.hello.get().is_some()
    }

    /// The client of the application at `base`, with the secret as the
    /// settings hold it. Nothing is sent until the admin asks for the
    /// registry or the check; a bad URL or secret is the check's error.
    ///
    /// `plugins::backoffice::contract` builds one in the backoffice binary
    /// when `[backoffice] data_url` is set (W8).
    pub fn lazy(base: &str, secret: Option<&str>) -> WireClient {
        let secret = secret.map_or_else(
            || {
                Err(
                    "`[backoffice] data_url` is set, and `[backoffice] service_secret` is not \
                     set\nhelp: give both binaries the same secret: \
                     --backoffice.service_secret_file=PATH"
                        .to_string(),
                )
            },
            ServiceSecret::parse,
        );
        WireClient::build(base, secret.map_err(config_error))
    }

    /// A client that cannot connect: its check is `message`, which has a
    /// `help:` line. For a configuration that could not be read.
    pub fn failed(message: String) -> WireClient {
        WireClient::build("http://unconfigured", Err(config_error(message)))
    }

    fn build(base: &str, secret: Result<ServiceSecret, TabError>) -> WireClient {
        let secret = check_url(base).map_err(config_error).and(secret);
        let http = reqwest::Client::builder()
            .timeout(TIMEOUT)
            .build()
            .unwrap_or_default();
        WireClient {
            inner: Arc::new(Inner {
                url: format!("{}{PATH}", base.trim_end_matches('/')),
                secret,
                http,
                hello: OnceLock::new(),
                expect: None,
                cards: Cards::new(STAFF_TTL),
            }),
            pinned: None,
        }
    }

    fn inner_mut(&mut self) -> &mut Inner {
        Arc::get_mut(&mut self.inner).expect("a wire client is configured before it is cloned")
    }

    /// Compares the application's fingerprint with `own()`, this build's,
    /// when `Hello` is answered (S7). A difference is the check's error, so
    /// the start stops.
    ///
    /// # Panics
    ///
    /// When this client was cloned already: configure it first.
    pub fn expecting(mut self, own: impl Fn() -> String + Send + Sync + 'static) -> WireClient {
        self.inner_mut().expect = Some(Box::new(own));
        self
    }

    /// Keeps a resolved member of staff for `ttl`, at most (S6). Zero asks
    /// the application each time.
    ///
    /// # Panics
    ///
    /// When this client was cloned already: configure it first.
    pub fn staff_ttl(mut self, ttl: Duration) -> WireClient {
        self.inner_mut().cards = Cards::new(ttl);
        self
    }

    /// This client, with every call carrying `session` whatever request it
    /// serves: for a tool that acts as one member of staff, or a test.
    pub fn with_session(&self, session: impl Into<String>) -> WireClient {
        WireClient {
            inner: Arc::clone(&self.inner),
            pinned: Some(Arc::from(session.into())),
        }
    }

    /// As the admin's end holds a data side: `Contracted::over(client.shared())`.
    pub fn shared(self) -> SharedTabs {
        Arc::new(self)
    }

    /// The panels' end of the wire (§7.6): each call carries the session
    /// of the request it serves.
    pub fn panels(&self) -> Arc<dyn PanelWire> {
        Arc::new(WirePanels {
            client: self.clone(),
        })
    }

    /// The journal of the backoffice binary: each write the admin makes
    /// goes to the application, which records it (S10).
    pub fn journal(&self) -> Arc<RemoteJournal> {
        Arc::new(RemoteJournal::new(self.clone()))
    }

    /// What `Hello` answered: the registry, the fingerprint, and where staff
    /// sign in.
    ///
    /// # Errors
    ///
    /// The connect's error.
    pub fn welcome(&self) -> Result<&Welcome, TabError> {
        self.hello()
    }

    /// The session every call of this task carries: the pinned one, or the
    /// value of the application's session cookie in the request this task
    /// serves. Empty for nobody.
    pub fn session(&self) -> String {
        if let Some(pinned) = &self.pinned {
            return pinned.to_string();
        }
        let Some(header) = cookies() else {
            return String::new();
        };
        let Ok(welcome) = self.hello() else {
            return String::new();
        };
        cookie_value(&header, &welcome.sign_in.cookie).unwrap_or_default()
    }

    /// The member of staff behind `session`, as the application resolves it
    /// (S4), kept for `staff_ttl` (S6). `None` for nobody.
    ///
    /// # Errors
    ///
    /// When the application cannot answer.
    pub async fn staff(&self, session: &str) -> Result<Option<StaffCard>, TabError> {
        if session.is_empty() {
            return Ok(None);
        }
        if let Some(card) = self.inner.cards.get(session) {
            return Ok(card);
        }
        let ask = Ask::Staff {
            session: session.to_string(),
        };
        match self.inner.send(&ask).await? {
            Reply::Staff(card) => {
                self.inner.cards.put(session, card.clone());
                Ok(card)
            }
            _ => Err(TabError::protocol(
                "the application did not answer `Staff` with a member of staff",
            )),
        }
    }

    /// Drops what this client keeps for `session`: "Log out" calls it
    /// before it redirects (S6).
    pub fn forget(&self, session: &str) {
        self.inner.cards.forget(session);
    }

    pub(crate) async fn send_journal(
        &self,
        session: String,
        entry: JournalEntry,
    ) -> Result<(), TabError> {
        match self.inner.send(&Ask::Journal { session, entry }).await? {
            Reply::Recorded => Ok(()),
            _ => Err(TabError::protocol(
                "the application did not answer a journal entry",
            )),
        }
    }

    /// `Hello`'s answer: the first one that passed, or a new `Hello` sent
    /// now, on a thread of its own, when none passed yet. A failure is not
    /// kept: the next ask sends `Hello` again (S18).
    fn hello(&self) -> Result<&Welcome, TabError> {
        if let Some(welcome) = self.inner.hello.get() {
            return Ok(welcome);
        }
        let inner = Arc::clone(&self.inner);
        let welcome = std::thread::scope(|scope| {
            scope
                .spawn(move || {
                    let runtime = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .map_err(|e| {
                            TabError::protocol(format!(
                                "the backoffice could not start a runtime to connect: {e}"
                            ))
                        })?;
                    // A client of its own: connections a runtime opens end
                    // with it.
                    let http = reqwest::Client::builder()
                        .timeout(TIMEOUT)
                        .build()
                        .unwrap_or_default();
                    runtime.block_on(inner.hello_with(&http))
                })
                .join()
                .unwrap_or_else(|_| {
                    Err(TabError::protocol(
                        "the backoffice's connect thread panicked",
                    ))
                })
        })?;
        Ok(self.inner.hello.get_or_init(|| welcome))
    }
}

fn config_error(message: String) -> TabError {
    let (message, help) = match message.split_once("\nhelp: ") {
        Some((message, help)) => (message.to_string(), help.to_string()),
        None => (message, "check `[backoffice]`".to_string()),
    };
    TabError::new(ErrorKind::Backend, message, help)
}

impl Inner {
    async fn hello_with(&self, http: &reqwest::Client) -> Result<Welcome, TabError> {
        let welcome = match self
            .send_with(http, &Ask::Hello { version: VERSION })
            .await?
        {
            Reply::Hello(welcome) if welcome.version == VERSION => welcome,
            Reply::Hello(welcome) => {
                return Err(TabError::protocol(format!(
                    "the application speaks wire version {}, and the backoffice {VERSION}",
                    welcome.version
                )))
            }
            _ => {
                return Err(TabError::protocol(
                    "the application did not answer `Hello` with its registry",
                ))
            }
        };
        if let Some(expect) = &self.expect {
            let own = expect();
            if own != welcome.fingerprint {
                return Err(TabError::new(
                    ErrorKind::Protocol,
                    format!(
                        "the application's admin is not this backoffice's: the application has \
                         `{}`, and the backoffice `{own}`",
                        welcome.fingerprint
                    ),
                    "deploy the application and the backoffice from one build",
                ));
            }
        }
        Ok(welcome)
    }

    async fn send(&self, ask: &Ask) -> Result<Reply, TabError> {
        self.send_with(&self.http, ask).await
    }

    /// Sends one signed request and checks the signed answer.
    async fn send_with(&self, http: &reqwest::Client, ask: &Ask) -> Result<Reply, TabError> {
        let secret = self.secret.as_ref().map_err(Clone::clone)?;
        let body = serde_json::to_vec(ask)
            .map_err(|e| TabError::protocol(format!("a request did not encode: {e}")))?;
        let signed = sign(secret, PATH, &body, now());
        let unreachable = |e: reqwest::Error| {
            TabError::new(
                ErrorKind::Backend,
                format!(
                    "the backoffice could not reach the application at {}: {e}",
                    self.url
                ),
                "start the application with --backoffice.wire=true, and check \
                 --backoffice.data_url",
            )
        };
        let response = http
            .post(&self.url)
            .header("content-type", "application/json")
            .header(TIME_HEADER, &signed.time)
            .header(NONCE_HEADER, &signed.nonce)
            .header(SIGNATURE_HEADER, &signed.signature)
            .body(body)
            .send()
            .await
            .map_err(unreachable)?;
        let status = response.status().as_u16();
        let signature = response
            .headers()
            .get(SIGNATURE_HEADER)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        let bytes = response.bytes().await.map_err(unreachable)?;
        match (status, signature) {
            (200 | 400, Some(signature))
                if secret.verifies_reply(&signed.nonce, status, &bytes, &signature) =>
            {
                let replied: Replied = serde_json::from_slice(&bytes).map_err(|e| {
                    TabError::protocol(format!(
                        "an answer of the application did not decode: {e}\nthe application may \
                         speak another version of the wire"
                    ))
                })?;
                replied
            }
            (401 | 503, _) => Err(serde_json::from_slice::<TabError>(&bytes).unwrap_or_else(
                |_| {
                    TabError::new(
                        ErrorKind::Refused,
                        format!("the application answered {status} to the backoffice"),
                        "give both binaries the same --backoffice.service_secret_file",
                    )
                },
            )),
            (200 | 400, _) => Err(TabError::new(
                ErrorKind::Refused,
                format!(
                    "the answer from {} is not signed with the service secret",
                    self.url
                ),
                "check that --backoffice.data_url names the application, and give both \
                 binaries the same --backoffice.service_secret_file",
            )),
            (404 | 405, _) => Err(TabError::new(
                ErrorKind::Backend,
                format!("{} does not serve the backoffice wire ({status})", self.url),
                "start the application with --backoffice.wire=true, and check \
                 --backoffice.data_url",
            )),
            _ => Err(TabError::protocol(format!(
                "the application answered {status}: {}",
                String::from_utf8_lossy(&bytes)
            ))),
        }
    }
}

#[async_trait]
impl TabData for WireClient {
    fn registry(&self) -> Vec<RegistryEntry> {
        self.hello()
            .map(|hello| hello.registry.clone())
            .unwrap_or_default()
    }

    fn check(&self) -> Result<(), TabError> {
        match &self.hello()?.check {
            Some(error) => Err(error.clone()),
            None => Ok(()),
        }
    }

    /// Sends the operation with this task's session. The call's claim
    /// stays here: the application builds its own (S5).
    async fn call(&self, call: Call) -> Result<Answer, TabError> {
        let name = call.op.name();
        let ask = Ask::Call {
            session: self.session(),
            op: call.op,
        };
        match self.inner.send(&ask).await? {
            Reply::Answer(answer) => Ok(answer),
            _ => Err(TabError::protocol(format!(
                "the application did not answer `{name}` with an answer"
            ))),
        }
    }

    async fn begin(&self, _claim: &Claim) -> Result<Box<dyn TabTransaction>, TabError> {
        let session = self.session();
        let ask = Ask::Begin {
            session: session.clone(),
        };
        match self.inner.send(&ask).await? {
            Reply::Opened { tx } => Ok(Box::new(WireTransaction {
                inner: Arc::clone(&self.inner),
                id: tx,
                session,
                open: true,
            })),
            _ => Err(TabError::protocol(
                "the application did not answer `begin` with a transaction",
            )),
        }
    }
}

/// A transaction the application holds (W6), for the session that opened
/// it.
struct WireTransaction {
    inner: Arc<Inner>,
    id: String,
    session: String,
    open: bool,
}

impl WireTransaction {
    async fn end(&mut self, ask: Ask) -> Result<(), TabError> {
        self.open = false;
        match self.inner.send(&ask).await? {
            Reply::Answer(Answer::Done) => Ok(()),
            _ => Err(TabError::protocol(
                "the application did not end the transaction",
            )),
        }
    }
}

#[async_trait]
impl TabTransaction for WireTransaction {
    async fn call(&mut self, _caller: Caller, write: Write) -> Result<Answer, TabError> {
        let ask = Ask::InTx {
            tx: self.id.clone(),
            session: self.session.clone(),
            write,
        };
        match self.inner.send(&ask).await? {
            Reply::Answer(answer) => Ok(answer),
            _ => Err(TabError::protocol(
                "the application did not answer a write with an answer",
            )),
        }
    }

    async fn commit(mut self: Box<Self>) -> Result<(), TabError> {
        let tx = self.id.clone();
        self.end(Ask::Commit { tx }).await
    }

    async fn rollback(mut self: Box<Self>) -> Result<(), TabError> {
        let tx = self.id.clone();
        self.end(Ask::Rollback { tx }).await
    }
}

impl Drop for WireTransaction {
    /// Dropped open, it asks the application to roll back, on the runtime
    /// it was dropped on. Without one, the application's timeout ends it.
    fn drop(&mut self) {
        if !self.open {
            return;
        }
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let inner = Arc::clone(&self.inner);
            let tx = std::mem::take(&mut self.id);
            runtime.spawn(async move {
                let _ = inner.send(&Ask::Rollback { tx }).await;
            });
        }
    }
}

/// The panels' end of the wire (§7.6, P2): a [`PanelWire`] that sends
/// `Ask::Panel` with the session of the request it serves.
pub struct WirePanels {
    client: WireClient,
}

impl std::fmt::Debug for WirePanels {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WirePanels")
            .field("url", &self.client.inner.url)
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl PanelWire for WirePanels {
    async fn send(&self, _who: &Principal<'_>, tab: &str, call: String) -> Result<String, String> {
        let ask = Ask::Panel {
            tab: tab.to_string(),
            session: self.client.session(),
            call,
        };
        match self.client.inner.send(&ask).await {
            Ok(Reply::Panel(answer)) => Ok(answer),
            Ok(_) => {
                Err(TabError::protocol("the application did not answer a panel call").to_string())
            }
            Err(error) => Err(error.to_string()),
        }
    }
}
