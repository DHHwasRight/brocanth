//! The application's half of the wire: a signed `POST` in, a signed JSON
//! answer out (W1, W4, W5, W6), for the member of staff the application
//! resolves from the session each call carries (S4, S5, S8, S10).

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};
use std::time::{Duration, Instant};

use brocanth::routing::Verb;
use brocanth_admin::data::SharedData;
use brocanth_admin::panel::remote::{Masks, PanelServe};
use brocanth_admin::policy::Principal;
use brocanth_admin::rows::{RowAction, RowCheck, Unreadable};
use brocanth_server::{Request, Response};

use super::cache::Cards;
use super::journal::{JournalEntry, Wrote};
use super::principals::{Nobody, Principals, Resolved};
use super::sign::{now, random_hex, ServiceSecret};
use super::{
    Ask, Replied, Reply, SignIn, Welcome, JOURNAL_WINDOW, NONCE_HEADER, PATH, SIGNATURE_HEADER,
    STAFF_TTL, TIME_HEADER, TX_MAX, TX_TIMEOUT, VERSION, WINDOW,
};
use crate::contract::{
    Answer, Call, Caller, Claim, ErrorKind, Op, Read, Scope, TabData, TabError, TabTransaction,
    Write,
};
use crate::server::InProcess;

/// The most nonces the server remembers. Past it, a request waits for the
/// window to forget one: refused with 503, never let through.
const NONCES: usize = 65_536;

/// The most writes the server remembers for the journal's match.
const SERVED: usize = 4_096;

/// The application's half of the wire.
///
/// Its data side is `InProcess::enforcing_grants()` over the source it is
/// given: a server must not trust the caller's RBAC decision (D6), and
/// there is no way to turn the check off. A request is decoded only after
/// its signature verifies.
///
/// Wire version 2 trusts nothing the caller says about who asks (S5). Each
/// call carries a session; the server resolves it with its
/// [`Principals`], builds the claim, compiles the row rules of its own
/// [`RowCheck`] for that member of staff, and refuses any scope it would
/// not write (S8). Until it is told else, it knows nobody ([`Nobody`]) and
/// refuses every scope ([`RowCheck::refusing`]): a server built with
/// [`WireServer::new`] alone answers `Hello` and refuses every call.
///
/// Cheap to clone: the clones share the held transactions and the nonces.
#[derive(Clone)]
pub struct WireServer {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for WireServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WireServer")
            .field("tabs", &self.inner.tabs)
            .field("rows", &self.inner.rows)
            .field("timeout", &self.inner.timeout)
            .field("max", &self.inner.max)
            .finish_non_exhaustive()
    }
}

/// The wire's own listener, from [`WireServer::listen`]: where it is bound,
/// and how it stops.
pub struct WireListener {
    addr: std::net::SocketAddr,
    stopper: brocanth_server::Stopper,
    /// The accept loop. It ends when the calls in flight at the stop have
    /// answered.
    task: Mutex<Option<tokio::task::JoinHandle<Result<(), brocanth_server::ServeError>>>>,
}

impl std::fmt::Debug for WireListener {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WireListener")
            .field("addr", &self.addr)
            .finish_non_exhaustive()
    }
}

impl WireListener {
    /// The address the listener is bound to.
    pub fn addr(&self) -> std::net::SocketAddr {
        self.addr
    }

    /// Closes the listener and returns at once. The calls in flight still
    /// answer, on their own tasks.
    pub fn stop(&self) {
        self.stopper.stop();
    }

    /// Closes the listener, then waits for the calls in flight to answer,
    /// for `budget` at most. Each such call holds the application's
    /// handles -- its pool, its sessions -- so a stop drains the wire
    /// before the plugins stop (docs/backoffice.md §8, S17).
    ///
    /// # Errors
    ///
    /// When a call was still open after `budget`: the listener's task is
    /// then aborted, and the call is cut off. The message has a `help:`
    /// line.
    pub async fn drain(&self, budget: Duration) -> Result<(), String> {
        self.stopper.stop();
        let Some(mut task) = lock(&self.task).take() else {
            return Ok(());
        };
        if tokio::time::timeout(budget, &mut task).await.is_ok() {
            return Ok(());
        }
        task.abort();
        let _ = task.await;
        Err(format!(
            "a backoffice wire call was still open {budget:?} after the stop, so it was cut off\n\
             help: raise `[server] shutdown_grace_secs`, or find the wire call that does not end"
        ))
    }
}

struct Inner {
    tabs: InProcess,
    secret: ServiceSecret,
    panels: HashMap<String, Arc<dyn PanelServe>>,
    principals: Arc<dyn Principals>,
    rows: RowCheck,
    fingerprint: String,
    sign_in: SignIn,
    cards: Cards<Option<Arc<Resolved>>>,
    served: Mutex<VecDeque<Served>>,
    nonces: Mutex<HashMap<String, u64>>,
    held: Mutex<HashMap<String, Slot>>,
    timeout: Duration,
    max: usize,
    reaper: OnceLock<()>,
}

/// A write the server made, for the journal's match (S10).
struct Served {
    subject: String,
    model: String,
    key: String,
    kind: Wrote,
    at: Instant,
}

/// A held transaction, between two requests or inside one.
enum Slot {
    /// Waiting for its next request.
    Idle {
        tx: Box<dyn TabTransaction>,
        subject: Option<String>,
        until: Instant,
    },
    /// A request is using it, or `Begin` is opening it.
    Busy,
}

impl WireServer {
    /// The wire over `source`, the admin's data source, signed with
    /// `secret`. Transactions are held for [`TX_TIMEOUT`], at most
    /// [`TX_MAX`] at once, until [`WireServer::holding`] says else.
    pub fn new(source: SharedData, secret: ServiceSecret) -> WireServer {
        WireServer {
            inner: Arc::new(Inner {
                tabs: InProcess::new(source).enforcing_grants(),
                secret,
                panels: HashMap::new(),
                principals: Arc::new(Nobody),
                rows: RowCheck::refusing(),
                fingerprint: String::new(),
                sign_in: SignIn::default(),
                cards: Cards::new(STAFF_TTL),
                served: Mutex::default(),
                nonces: Mutex::default(),
                held: Mutex::default(),
                timeout: TX_TIMEOUT,
                max: TX_MAX,
                reaper: OnceLock::new(),
            }),
        }
    }

    fn inner_mut(&mut self) -> &mut Inner {
        Arc::get_mut(&mut self.inner).expect("a wire server is configured before it is cloned")
    }

    /// Keeps a transaction nobody uses for `timeout`, and at most `max`
    /// open at once (W6).
    ///
    /// # Panics
    ///
    /// When this server was cloned already: configure it first.
    pub fn holding(mut self, timeout: Duration, max: usize) -> WireServer {
        let inner = self.inner_mut();
        inner.timeout = timeout;
        inner.max = max;
        self
    }

    /// Serves `tab`'s panel data contract through `Ask::Panel` (§7.6).
    ///
    /// # Panics
    ///
    /// When this server was cloned already: configure it first.
    pub fn panel(mut self, tab: impl Into<String>, serve: Arc<dyn PanelServe>) -> WireServer {
        self.inner_mut().panels.insert(tab.into(), serve);
        self
    }

    /// Resolves each call's session with `principals` (S4, S5).
    ///
    /// # Panics
    ///
    /// When this server was cloned already: configure it first.
    pub fn principals(mut self, principals: Arc<dyn Principals>) -> WireServer {
        self.inner_mut().principals = principals;
        self
    }

    /// Checks each call's row scope against `rows`, the admin's own rules
    /// (S8), and records journal entries with its user label and journal
    /// (S10). Build it with `AdminConfig::into_row_check` from the admin's
    /// configuration.
    ///
    /// # Panics
    ///
    /// When this server was cloned already: configure it first.
    pub fn rows(mut self, rows: RowCheck) -> WireServer {
        self.inner_mut().rows = rows;
        self
    }

    /// Answers `Hello` with `fingerprint`, the admin's configuration in
    /// this build (S7).
    ///
    /// # Panics
    ///
    /// When this server was cloned already: configure it first.
    pub fn fingerprint(mut self, fingerprint: impl Into<String>) -> WireServer {
        self.inner_mut().fingerprint = fingerprint.into();
        self
    }

    /// Tells the backoffice where staff sign in (S4, S11).
    ///
    /// # Panics
    ///
    /// When this server was cloned already: configure it first.
    pub fn sign_in(mut self, sign_in: SignIn) -> WireServer {
        self.inner_mut().sign_in = sign_in;
        self
    }

    /// Keeps a resolved session for `ttl`, at most (S6). Zero resolves each
    /// call.
    ///
    /// # Panics
    ///
    /// When this server was cloned already: configure it first.
    pub fn staff_ttl(mut self, ttl: Duration) -> WireServer {
        self.inner_mut().cards = Cards::new(ttl);
        self
    }

    /// Whether `path` is the wire's.
    pub fn answers(&self, path: &str) -> bool {
        path == PATH
    }

    /// Serves the wire alone on a listener of its own at `addr`:
    /// `[backoffice] wire_addr` (docs/backoffice.md §8, S17). Every other
    /// path answers 404 there. The listener runs on the current runtime
    /// until [`WireListener::stop`] or [`WireListener::drain`] stops it.
    ///
    /// # Errors
    ///
    /// When `addr` cannot be bound, with a `help:` line.
    pub async fn listen(self, addr: &str) -> Result<WireListener, String> {
        let listening = brocanth_server::Server::bind(addr).await.map_err(|e| {
            format!(
                "the backoffice wire could not listen at {addr}: {e}\n\
                 help: set --backoffice.wire_addr to a free address, such as 0.0.0.0:3002"
            )
        })?;
        let local = listening
            .local_addr()
            .map_err(|e| format!("the backoffice wire's listener has no address: {e}"))?;
        let stopper = listening.stopper();
        let task = tokio::spawn(listening.run(move |request| {
            let server = self.clone();
            async move {
                if server.answers(&request.path) {
                    server.handle(request).await
                } else {
                    Response::text(404, "Not Found")
                }
            }
        }));
        Ok(WireListener {
            addr: local,
            stopper,
            task: Mutex::new(Some(task)),
        })
    }

    /// How many transactions are open now.
    pub fn open_transactions(&self) -> usize {
        lock(&self.inner.held).len()
    }

    /// Answers one request to [`PATH`].
    pub async fn handle(&self, request: Request) -> Response {
        if request.verb != Verb::Post {
            return Response::text(405, "the backoffice wire takes POST\n")
                .with_header("allow", "POST");
        }
        let inner = &self.inner;
        inner.start_reaper();
        inner.sweep().await;

        let header = |name: &str| request.header(name).unwrap_or_default().to_string();
        let (time, nonce, signature) = (
            header(TIME_HEADER),
            header(NONCE_HEADER),
            header(SIGNATURE_HEADER),
        );
        if let Err(error) = inner.authenticate(&time, &nonce, &signature, &request) {
            return error;
        }
        let ask: Ask = match serde_json::from_slice(&request.body) {
            Ok(ask) => ask,
            Err(e) => {
                let error = TabError::protocol(format!(
                    "the wire could not decode a request: {e}\nthe backoffice may speak \
                     another version of the wire"
                ));
                return inner.reply(&nonce, 400, &Err(error));
            }
        };
        let replied = inner.answer(ask).await;
        inner.reply(&nonce, 200, &replied)
    }
}

impl Inner {
    /// Refuses a request that is not signed with the secret, is too old or
    /// too new, or was seen before. A refusal is not signed: the request
    /// proved nothing.
    fn authenticate(
        &self,
        time: &str,
        nonce: &str,
        signature: &str,
        request: &Request,
    ) -> Result<(), Response> {
        let refused = |status: u16, message: String, help: &str| {
            let error = TabError::new(ErrorKind::Refused, message, help);
            let body = serde_json::to_vec(&error).unwrap_or_default();
            Err(Response::json(status, body))
        };
        let same_secret = "give both binaries the same --backoffice.service_secret_file, \
                           and keep their clocks within a minute of each other";
        if !self
            .secret
            .verifies(time, nonce, &request.path, &request.body, signature)
        {
            return refused(
                401,
                "the backoffice wire refused a request that is not signed with the service secret"
                    .to_string(),
                same_secret,
            );
        }
        let Ok(sent) = time.parse::<u64>() else {
            return refused(
                401,
                "the request's time is not a number".to_string(),
                same_secret,
            );
        };
        let clock = now();
        if sent.abs_diff(clock) > WINDOW.as_secs() {
            return refused(
                401,
                format!(
                    "the request was signed at {sent}, {}s from this server's clock",
                    sent.abs_diff(clock)
                ),
                same_secret,
            );
        }
        let mut nonces = lock(&self.nonces);
        nonces.retain(|_, seen| seen.abs_diff(clock) <= WINDOW.as_secs());
        if nonces.contains_key(nonce) {
            return refused(
                401,
                "the backoffice wire refused a request it already answered".to_string(),
                "send each request once: a replayed request is refused",
            );
        }
        if nonces.len() >= NONCES {
            return refused(
                503,
                format!("the backoffice wire saw {NONCES} requests in the last minute"),
                "wait a minute, or send fewer requests",
            );
        }
        nonces.insert(nonce.to_string(), clock);
        Ok(())
    }

    /// The answer, as signed JSON.
    fn reply(&self, nonce: &str, status: u16, replied: &Replied) -> Response {
        let body = serde_json::to_vec(replied).unwrap_or_else(|e| {
            serde_json::to_vec(&Replied::Err(TabError::protocol(format!(
                "the wire could not encode an answer: {e}"
            ))))
            .unwrap_or_default()
        });
        let signature = self.secret.sign_reply(nonce, status, &body);
        Response::json(status, body).with_header(SIGNATURE_HEADER, &signature)
    }

    async fn answer(&self, ask: Ask) -> Replied {
        match ask {
            Ask::Hello { version } => {
                if version != VERSION {
                    return Err(TabError::protocol(format!(
                        "the backoffice speaks wire version {version}, and the application {VERSION}"
                    )));
                }
                Ok(Reply::Hello(Welcome {
                    version: VERSION,
                    registry: self.tabs.registry(),
                    check: self.tabs.check().err(),
                    fingerprint: self.fingerprint.clone(),
                    sign_in: self.sign_in.clone(),
                }))
            }
            Ask::Staff { session } => {
                let who = self.who(&session).await?;
                Ok(Reply::Staff(who.map(|who| who.card().clone())))
            }
            Ask::Call { session, op } => {
                let who = self.who(&session).await?;
                let caller = self.admit(who.as_deref(), &op)?;
                let hidden = self.hidden(who.as_deref(), &op)?;
                let mut answer = self
                    .tabs
                    .call(Call {
                        caller,
                        op: op.clone(),
                    })
                    .await?;
                self.note(who.as_deref(), &op, &answer);
                hide(&mut answer, &hidden);
                Ok(Reply::Answer(answer))
            }
            Ask::Begin { session } => self.begin(&session).await,
            Ask::InTx { tx, session, write } => self.in_tx(&tx, &session, write).await,
            Ask::Commit { tx } => {
                let tx = self.take(&tx)?;
                tx.commit().await.map(|()| Reply::Answer(Answer::Done))
            }
            Ask::Rollback { tx } => {
                let tx = self.take(&tx)?;
                tx.rollback().await.map(|()| Reply::Answer(Answer::Done))
            }
            Ask::Panel { tab, session, call } => {
                let who = self.who(&session).await?;
                self.panel(&tab, who.as_deref(), &call).await
            }
            Ask::Journal { session, entry } => self.journal(&session, entry).await,
        }
    }

    /// The member of staff behind `session`, kept for the time to live.
    async fn who(&self, session: &str) -> Result<Option<Arc<Resolved>>, TabError> {
        if session.is_empty() {
            return Ok(None);
        }
        if let Some(who) = self.cards.get(session) {
            return Ok(who);
        }
        let who = self.principals.resolve(session).await?.map(Arc::new);
        self.cards.put(session, who.clone());
        Ok(who)
    }

    /// The caller of `op` for `who`, once its grant and its scope pass.
    fn admit(&self, who: Option<&Resolved>, op: &Op) -> Result<Caller, TabError> {
        let caller = Caller {
            tab: op.model().to_string(),
            level: op.level(),
            claim: who.map_or_else(Claim::anonymous, |who| who.claim().clone()),
        };
        if !caller.claim.holds(&caller.tab, caller.level) {
            return Err(TabError::refused(&caller));
        }
        let principal = who.map_or_else(Principal::anonymous, Resolved::principal);
        self.check_scope(&principal, op)?;
        Ok(caller)
    }

    /// The columns of the call's model the read mask hides from `who`
    /// (`Policy::readable`, docs/tanstack.md T129), once the call names
    /// none of them: a search, a filter, a sort or the column of a fetch of
    /// many by one is refused, because its count or its rows tell what the
    /// column holds. The answer loses them before it is sent.
    fn hidden(&self, who: Option<&Resolved>, op: &Op) -> Result<Unreadable, TabError> {
        let principal = who.map_or_else(Principal::anonymous, Resolved::principal);
        let model = op.model();
        let hidden = self.rows.hidden(&principal, model);
        if hidden.is_empty() {
            return Ok(hidden);
        }
        let named: Vec<&str> = match op {
            Op::Read(Read::Count { search, .. }) => search_names(search).collect(),
            Op::Read(Read::List {
                search,
                sort,
                filter,
                ..
            }) => search_names(search)
                .chain(sort.iter().map(|s| s.column.as_str()))
                .chain(filter.iter().map(|f| f.column.as_str()))
                .collect(),
            Op::Read(Read::FetchMany { column, .. }) => vec![column.as_str()],
            Op::Read(Read::Fetch { .. }) | Op::Write(_) => Vec::new(),
        };
        match named.into_iter().find(|name| hidden.hides(name)) {
            None => Ok(hidden),
            Some(name) => Err(TabError::new(
                ErrorKind::Refused,
                format!(
                    "the application refused a `{}` on `{model}` by `{name}`: the read mask \
                     hides that column from this member of staff",
                    op.name()
                ),
                "the backoffice and the application compile different read masks; deploy \
                 both from one build",
            )),
        }
    }

    /// Refuses a scope this server would not compile for `principal` (S8).
    ///
    /// Which rules the admin reads a call under, by operation: the list
    /// rule for a count and a list; the list or the view rule for a fetch of
    /// many; for a fetch, the list, view, update or delete rule, or the
    /// update, delete or view admission of its key; for an update or a
    /// delete, the admission of its key; for an insert, a create rule that
    /// admits every row.
    fn check_scope(&self, principal: &Principal<'_>, op: &Op) -> Result<(), TabError> {
        use RowAction::{Delete, List, Update, View};
        let (model, gates, admissions, key, scope): (_, &[RowAction], &[RowAction], _, _) = match op
        {
            Op::Read(Read::Count { model, scope, .. } | Read::List { model, scope, .. }) => {
                (model, &[List], &[], None, scope)
            }
            Op::Read(Read::FetchMany { model, scope, .. }) => {
                (model, &[List, View], &[], None, scope)
            }
            Op::Read(Read::Fetch { model, key, scope }) => (
                model,
                &[List, View, Update, Delete],
                &[View, Update, Delete],
                Some(key),
                scope,
            ),
            Op::Write(Write::Update {
                model, key, scope, ..
            }) => (model, &[], &[Update], Some(key), scope),
            Op::Write(Write::Delete { model, key, scope }) => {
                (model, &[], &[Delete], Some(key), scope)
            }
            Op::Write(Write::Insert { model, .. }) => {
                let admitted = self
                    .rows
                    .admits_create(principal, model)
                    .map_err(|e| compile_error(model, &e))?;
                return if admitted {
                    Ok(())
                } else {
                    Err(other_rules(model, "insert"))
                };
            }
        };
        let admitted = self
            .rows
            .admits(principal, model, gates, admissions, key, scope.as_data())
            .map_err(|e| compile_error(model, &e))?;
        if admitted {
            Ok(())
        } else if matches!(scope, Scope::Unscoped) && !self.rows.is_unscoped() {
            Err(TabError::new(
                ErrorKind::Refused,
                format!(
                    "the application refused an unscoped `{}` on `{model}`: its admin scopes \
                     every row",
                    op.name()
                ),
                "the backoffice and the application compile different row policies; deploy \
                 both from one build",
            ))
        } else {
            Err(other_rules(model, op.name()))
        }
    }

    /// Remembers a write it made, so a journal entry for it can match.
    fn note(&self, who: Option<&Resolved>, op: &Op, answer: &Answer) {
        let Some(subject) = who.and_then(|who| who.claim().subject.clone()) else {
            return;
        };
        let (model, key, kind) = match (op, answer) {
            (Op::Write(Write::Insert { model, .. }), Answer::Key(key)) => {
                (model, key.to_text(), Wrote::Created)
            }
            (Op::Write(Write::Update { model, key, .. }), Answer::Changed { rows, .. })
                if *rows > 0 =>
            {
                (model, key.to_text(), Wrote::Updated)
            }
            (Op::Write(Write::Delete { model, key, .. }), Answer::Changed { rows, .. })
                if *rows > 0 =>
            {
                (model, key.to_text(), Wrote::Deleted)
            }
            _ => return,
        };
        let mut served = lock(&self.served);
        served.retain(|write| write.at.elapsed() <= JOURNAL_WINDOW);
        if served.len() >= SERVED {
            served.pop_front();
        }
        served.push_back(Served {
            subject,
            model: model.clone(),
            key,
            kind,
            at: Instant::now(),
        });
    }

    /// Records a journal entry for a write this server made for the same
    /// member of staff, named by the server's own user label (S10).
    async fn journal(&self, session: &str, entry: JournalEntry) -> Replied {
        let who = self.who(session).await?;
        let subject = who.as_ref().and_then(|who| who.claim().subject.clone());
        let matched = {
            let mut served = lock(&self.served);
            served.retain(|write| write.at.elapsed() <= JOURNAL_WINDOW);
            let found = served.iter().position(|write| {
                Some(&write.subject) == subject.as_ref()
                    && write.model == entry.model
                    && write.key == entry.key
                    && write.kind == entry.kind
            });
            found.and_then(|at| served.remove(at)).is_some()
        };
        if !matched {
            return Err(TabError::new(
                ErrorKind::Refused,
                format!(
                    "the application served no write of `{}` `{}` for this member of staff in \
                     the last {}s, so it does not record one",
                    entry.model,
                    entry.key,
                    JOURNAL_WINDOW.as_secs()
                ),
                "a journal entry follows the write it records, from the session that made it",
            ));
        }
        if let (Some(journal), Some(who)) = (self.rows.journal(), who.as_deref()) {
            let label = self.rows.label(&who.principal());
            entry.record_to(journal.as_ref(), label.as_deref());
        }
        Ok(Reply::Recorded)
    }

    async fn begin(&self, session: &str) -> Replied {
        let Some(who) = self.who(session).await? else {
            return Err(TabError::new(
                ErrorKind::Refused,
                "the application opens a transaction only for a signed-in member of staff",
                "sign in on the application, then open the backoffice again",
            ));
        };
        let claim = who.claim().clone();
        let id = random_hex::<16>();
        {
            let mut held = lock(&self.held);
            if held.len() >= self.max {
                return Err(TabError::new(
                    ErrorKind::Backend,
                    format!(
                        "the backoffice wire holds {} open transactions, its most",
                        self.max
                    ),
                    "commit or roll back the open ones, wait for them to time out, or raise \
                     --backoffice.tx_max",
                ));
            }
            held.insert(id.clone(), Slot::Busy);
        }
        // A request cut off while the transaction opens frees the slot.
        let mut reserved = Reserved {
            held: &self.held,
            id: &id,
            armed: true,
        };
        let opened = self.tabs.begin(&claim).await;
        reserved.armed = false;
        drop(reserved);
        match opened {
            Ok(tx) => {
                lock(&self.held).insert(
                    id.clone(),
                    Slot::Idle {
                        tx,
                        subject: claim.subject,
                        until: Instant::now() + self.timeout,
                    },
                );
                Ok(Reply::Opened { tx: id })
            }
            Err(error) => {
                lock(&self.held).remove(&id);
                Err(error)
            }
        }
    }

    async fn in_tx(&self, id: &str, session: &str, write: Write) -> Replied {
        let who = self.who(session).await?;
        let op = Op::Write(write);
        let caller = self.admit(who.as_deref(), &op)?;
        let hidden = self.hidden(who.as_deref(), &op)?;
        let Op::Write(write) = op else {
            unreachable!("the operation is the write");
        };
        let tx = {
            let mut held = lock(&self.held);
            match held.remove(id) {
                None => return Err(gone(id, self.timeout)),
                Some(Slot::Busy) => {
                    held.insert(id.to_string(), Slot::Busy);
                    return Err(TabError::protocol(format!(
                        "transaction `{id}` is running another request"
                    )));
                }
                Some(Slot::Idle { tx, subject, until }) => {
                    if subject != caller.claim.subject {
                        held.insert(id.to_string(), Slot::Idle { tx, subject, until });
                        return Err(TabError::new(
                            ErrorKind::Refused,
                            format!("transaction `{id}` belongs to another member of staff"),
                            "send each write with the session that opened its transaction",
                        ));
                    }
                    held.insert(id.to_string(), Slot::Busy);
                    (tx, subject)
                }
            }
        };
        // A request cut off here drops the transaction, which keeps
        // nothing, and frees its slot.
        let mut using = Using {
            held: &self.held,
            id,
            tx: Some(tx),
        };
        let op = Op::Write(write.clone());
        let answer = match using.tx.as_mut() {
            Some((tx, _)) => tx.call(caller, write).await,
            None => unreachable!("the transaction is taken only here"),
        };
        using.release(self.timeout);
        if let Ok(answer) = &answer {
            self.note(who.as_deref(), &op, answer);
        }
        answer.map(|mut answer| {
            hide(&mut answer, &hidden);
            Reply::Answer(answer)
        })
    }

    /// Takes an idle transaction out, to end it.
    fn take(&self, id: &str) -> Result<Box<dyn TabTransaction>, TabError> {
        let mut held = lock(&self.held);
        match held.remove(id) {
            None => Err(gone(id, self.timeout)),
            Some(Slot::Busy) => {
                held.insert(id.to_string(), Slot::Busy);
                Err(TabError::protocol(format!(
                    "transaction `{id}` is running another request"
                )))
            }
            Some(Slot::Idle { tx, .. }) => Ok(tx),
        }
    }

    async fn panel(&self, tab: &str, who: Option<&Resolved>, call: &str) -> Replied {
        let claim = &who.map_or_else(Claim::anonymous, |who| who.claim().clone());
        let Some(serve) = self.panels.get(tab) else {
            return Err(TabError::new(
                ErrorKind::Protocol,
                format!("the application serves no panel data for the tab `{tab}`"),
                "register the panel's data on the wire server (`WireServer::panel`), or build \
                 both binaries from one version of the application",
            ));
        };
        let level = serve.level(call).map_err(TabError::protocol)?;
        let caller = Caller {
            tab: tab.to_string(),
            level,
            claim: claim.clone(),
        };
        // The panel says what the call needs: one level on the tab by
        // default, or its own rule (the roles tab's owners) (§7.6, P3).
        if !serve
            .allows(tab, call, &claim.grants())
            .map_err(TabError::protocol)?
        {
            return Err(TabError::refused(&caller));
        }
        // The read mask is this server's own, for the member of staff it
        // resolved: a panel's answer loses the columns it hides, as a
        // model's rows do (docs/tanstack.md T131).
        let principal = who.map_or_else(Principal::anonymous, Resolved::principal);
        let mask = Masks::new(&self.rows, &principal);
        match serve.serve_masked(&claim.principal(), &mask, call).await {
            Ok(answer) => Ok(Reply::Panel(answer)),
            Err(text) => Err(TabError::from(brocanth_admin::data::DataError::Backend(
                text,
            ))),
        }
    }

    /// Rolls back every transaction idle past its time.
    async fn sweep(&self) {
        let now = Instant::now();
        let expired: Vec<Box<dyn TabTransaction>> = {
            let mut held = lock(&self.held);
            let ids: Vec<String> = held
                .iter()
                .filter(|(_, slot)| matches!(slot, Slot::Idle { until, .. } if *until <= now))
                .map(|(id, _)| id.clone())
                .collect();
            ids.into_iter()
                .filter_map(|id| match held.remove(&id) {
                    Some(Slot::Idle { tx, .. }) => Some(tx),
                    _ => None,
                })
                .collect()
        };
        for tx in expired {
            // A rollback that fails still ends the transaction: it is
            // dropped, and a dropped transaction keeps nothing.
            let _ = tx.rollback().await;
        }
    }

    /// Starts the task that sweeps the held transactions every half
    /// timeout, once, on the runtime the first request runs on. It holds
    /// the server weakly, and ends with it.
    fn start_reaper(self: &Arc<Self>) {
        self.reaper.get_or_init(|| {
            let Ok(runtime) = tokio::runtime::Handle::try_current() else {
                return;
            };
            let weak: Weak<Inner> = Arc::downgrade(self);
            let every = (self.timeout / 2).max(Duration::from_millis(10));
            runtime.spawn(async move {
                loop {
                    tokio::time::sleep(every).await;
                    let Some(inner) = weak.upgrade() else {
                        break;
                    };
                    inner.sweep().await;
                }
            });
        });
    }
}

/// Every column a search names: its term's columns and its filters'.
fn search_names(search: &crate::contract::Search) -> impl Iterator<Item = &str> {
    search
        .columns
        .iter()
        .map(String::as_str)
        .chain(search.filters.iter().map(|f| f.column.as_str()))
}

/// Takes the `hidden` columns out of every row of `answer`.
fn hide(answer: &mut Answer, hidden: &Unreadable) {
    if hidden.is_empty() {
        return;
    }
    let keep = |name: &str| !hidden.hides(name);
    match answer {
        Answer::Rows(rows) => rows.iter_mut().for_each(|row| row.retain(keep)),
        Answer::Row(Some(row))
        | Answer::Changed {
            before: Some(row), ..
        } => row.retain(keep),
        Answer::Row(None)
        | Answer::Changed { before: None, .. }
        | Answer::Count(_)
        | Answer::Key(_)
        | Answer::Done => {}
    }
}

fn other_rules(model: &str, op: &str) -> TabError {
    TabError::new(
        ErrorKind::Refused,
        format!(
            "the application refused a `{op}` on `{model}`: its row scope is not one the \
             application's row policy gives this member of staff"
        ),
        "the backoffice and the application compile different row policies; deploy both from \
         one build",
    )
}

fn compile_error(model: &str, error: &brocanth_policy::CompileError) -> TabError {
    TabError::new(
        ErrorKind::Backend,
        format!("the row policy of `{model}` does not compile in the application: {error}"),
        "fix the row policy; the admin's screens answer 500 with the same error",
    )
}

fn gone(id: &str, timeout: Duration) -> TabError {
    TabError::protocol(format!(
        "the application holds no transaction `{id}`: it ended, or it was idle for {}s and \
         rolled back",
        timeout.as_secs()
    ))
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A slot `Begin` reserved: freed if the request ends before it opens.
struct Reserved<'a> {
    held: &'a Mutex<HashMap<String, Slot>>,
    id: &'a str,
    armed: bool,
}

impl Drop for Reserved<'_> {
    fn drop(&mut self) {
        if self.armed {
            lock(self.held).remove(self.id);
        }
    }
}

/// A transaction one request is using.
struct Using<'a> {
    held: &'a Mutex<HashMap<String, Slot>>,
    id: &'a str,
    tx: Option<(Box<dyn TabTransaction>, Option<String>)>,
}

impl Using<'_> {
    /// Puts it back, idle, for another `timeout`.
    fn release(&mut self, timeout: Duration) {
        if let Some((tx, subject)) = self.tx.take() {
            lock(self.held).insert(
                self.id.to_string(),
                Slot::Idle {
                    tx,
                    subject,
                    until: Instant::now() + timeout,
                },
            );
        }
    }
}

impl Drop for Using<'_> {
    fn drop(&mut self) {
        if self.tx.take().is_some() {
            lock(self.held).remove(self.id);
        }
    }
}
