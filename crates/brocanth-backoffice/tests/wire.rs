//! The tab data contract over HTTP (docs/backoffice.md §7.5, §8): two
//! applications in one test.
//!
//! The application's half, a `WireServer` over the admin's in-memory
//! fixture, listens on a real socket in a runtime of its own. The
//! backoffice's half, a `WireClient`, reaches it through HTTP: every call,
//! every transaction and every panel call crosses the socket, signed, and
//! carries a session that the server resolves itself (wire version 2). The
//! admin's screens run over it through `TestClient`.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use brocanth::plugin_api::Plugin as _;
use brocanth::plugin_app::AppBuilder;
use brocanth_admin::data::{AdminData, RequestCx, Scope, Search, SharedData};
use brocanth_admin::journal::AdminWrite;
use brocanth_admin::model::{ModelDescriptor, PrimaryKey, Value};
use brocanth_admin::panel::remote::PanelWire;
use brocanth_admin::policy::{policy_fn, Principal};
use brocanth_admin::rows::RowCheck;
use brocanth_admin::{discover, AdminConfig, AdminPlugin, AdminSetup, Discovery, Fixture};
use brocanth_backoffice::wire::{
    self, with_cookies, Ask, Change, JournalEntry, Replied, Reply, Resolved, ServiceSecret, SignIn,
    WireClient, WireServer, Wrote, NONCE_HEADER, PATH, SIGNATURE_HEADER, TIME_HEADER,
};
use brocanth_backoffice::{
    Claim, Contracted, ErrorKind, Op, Read, Scope as TabScope, Search as TabSearch, StaffCard,
    TabData, Write,
};
use brocanth_flags::admin::{FlagsData, FlagsPanel, FlagsServe, RemoteFlags};
use brocanth_flags::{Flags, MemoryStore, Rule};
use brocanth_server::{Response, Server, Stopper};
use brocanth_test::{TestClient, TestRequest};

const SECRET: &str = "a-service-secret-of-thirty-two-bytes-or-more";
const COOKIE: &str = "session";

fn secret() -> ServiceSecret {
    ServiceSecret::parse(SECRET).expect("long enough")
}

/// The application's half, listening on its own runtime and thread: the
/// address, and what stops it.
struct Serving {
    base: String,
    stopper: Stopper,
}

impl Drop for Serving {
    fn drop(&mut self) {
        self.stopper.stop();
    }
}

fn serve(server: WireServer) -> Serving {
    serve_at(server, "127.0.0.1:0".to_string())
}

/// [`serve`], at `addr`.
fn serve_at(server: WireServer, addr: String) -> Serving {
    let (sent, got) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("a runtime");
        runtime.block_on(async move {
            let listening = Server::bind(&addr).await.expect("a port");
            let addr = listening.local_addr().expect("an address");
            sent.send((addr, listening.stopper()))
                .expect("the test waits");
            listening
                .run(move |request| {
                    let server = server.clone();
                    async move {
                        if server.answers(&request.path) {
                            server.handle(request).await
                        } else {
                            Response::text(404, "Not Found")
                        }
                    }
                })
                .await
                .expect("it serves");
        });
    });
    let (addr, stopper) = got.recv().expect("the server started");
    Serving {
        base: format!("http://{addr}"),
        stopper,
    }
}

fn card(account: &str, superuser: bool, permissions: &[&str]) -> StaffCard {
    StaffCard {
        account: account.to_string(),
        email: Some(format!("staff{account}@example.com")),
        email_verified: true,
        superuser,
        roles: vec!["staff".to_string()],
        permissions: permissions.iter().map(ToString::to_string).collect(),
    }
}

/// The application's sessions: the value of each session cookie, and the
/// member of staff it names. Any other value is nobody: no session, a dead
/// one, or an account that is not staff.
fn sessions(session: &str) -> Option<Resolved> {
    let card = match session {
        "reader" => card("1", false, &["post.read", "user.read", "flags.read"]),
        "editor" => card("2", false, &["post.edit", "user.read", "flags.edit"]),
        "other-editor" => card("9", false, &["post.edit"]),
        "super" => card("3", true, &[]),
        "record-reader" => card("4", false, &["record.read"]),
        _ => return None,
    };
    Some(Resolved::of_card(card))
}

fn sign_in() -> SignIn {
    SignIn {
        cookie: COOKIE.to_string(),
        ..SignIn::default()
    }
}

/// The rows of an admin that scopes nothing: the fixture has no entity to
/// write a row policy over, so the application's admin runs unscoped, as
/// the backoffice's does.
fn unscoped() -> RowCheck {
    AdminConfig::new()
        .unscoped_rows_unsafe_for_development()
        .into_row_check()
}

/// The application's half over `fixture`, with its sessions and an admin
/// that scopes nothing.
fn application(fixture: Arc<Fixture>) -> WireServer {
    WireServer::new(fixture, secret())
        .principals(Arc::new(sessions))
        .rows(unscoped())
        .sign_in(sign_in())
}

fn post(data: &dyn AdminData) -> ModelDescriptor {
    discover(data.registry(), &Discovery::new())
        .into_iter()
        .find(|m| m.key == "post")
        .expect("the fixture holds `post`")
}

fn everything() -> Search<'static> {
    Search::new("", &[])
}

/// The admin's end over the wire, with every call carrying `session`.
fn bound(client: &WireClient, session: &str) -> SharedData {
    Contracted::over(client.with_session(session).shared())
        .for_request(&RequestCx::new(Principal::anonymous()))
        .expect("a bound source")
}

async fn title(data: &dyn AdminData, id: &PrimaryKey) -> Option<String> {
    let model = post(data);
    data.fetch(&model, id, Scope::Unscoped)
        .await
        .expect("a fetch")
        .and_then(|row| row.get("title").map(ToString::to_string))
}

fn new_post(title: &str) -> Vec<(String, Value)> {
    vec![
        ("title".into(), title.into()),
        ("body".into(), "".into()),
        ("author_id".into(), 1.into()),
        ("published".into(), false.into()),
        ("views".into(), 0.into()),
    ]
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

/// One request signed with the service secret, as a holder of the secret
/// would send it by hand: the status and the answer.
async fn signed(base: &str, body: &[u8]) -> (u16, Option<Replied>) {
    let signed = wire::sign(&secret(), PATH, body, unix_now());
    let response = reqwest::Client::new()
        .post(format!("{base}{PATH}"))
        .header(TIME_HEADER, &signed.time)
        .header(NONCE_HEADER, &signed.nonce)
        .header(SIGNATURE_HEADER, &signed.signature)
        .body(body.to_vec())
        .send()
        .await
        .expect("it answers");
    let status = response.status().as_u16();
    let bytes = response.bytes().await.unwrap_or_default();
    (status, serde_json::from_slice(&bytes).ok())
}

async fn ask(base: &str, ask: &Ask) -> Replied {
    let (_, replied) = signed(base, &serde_json::to_vec(ask).unwrap()).await;
    replied.expect("a signed answer")
}

fn list_all(scope: TabScope) -> Op {
    Op::Read(Read::List {
        model: "post".into(),
        offset: 0,
        limit: 100,
        search: TabSearch::default(),
        sort: None,
        filter: None,
        scope,
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn each_read_and_write_crosses_the_socket() {
    let fixture = Arc::new(Fixture::blog());
    let serving = serve(application(fixture.clone()));
    let client = WireClient::connect(&serving.base, secret())
        .await
        .expect("it connects");
    assert_eq!(client.registry(), fixture.registry(), "read at connect");
    assert!(client.check().is_ok());
    assert_eq!(client.welcome().expect("welcomed").sign_in, sign_in());

    let data = bound(&client, "editor");
    let model = post(&*data);
    let count = data
        .count(&model, everything(), Scope::Unscoped)
        .await
        .expect("a count");
    assert_eq!(
        count,
        fixture
            .count(&model, everything(), Scope::Unscoped)
            .await
            .unwrap()
    );
    let rows = data
        .list(brocanth_admin::data::ListRequest {
            model: &model,
            offset: 0,
            limit: 10,
            search: everything(),
            sort: None,
            filter: None,
            scope: Scope::Unscoped,
        })
        .await
        .expect("a page");
    assert_eq!(rows.len(), count.min(10));

    let key = data
        .insert(&model, &new_post("Over the wire"))
        .await
        .expect("an insert");
    assert_eq!(
        title(&*fixture, &key).await.as_deref(),
        Some("Over the wire")
    );
    let changed = data
        .update(
            &model,
            &key,
            &[("title".into(), "Renamed over the wire".into())],
            Scope::Unscoped,
        )
        .await
        .expect("an update");
    assert_eq!(changed, 1);
    assert_eq!(
        title(&*data, &key).await.as_deref(),
        Some("Renamed over the wire")
    );
    assert_eq!(data.delete(&model, &key, Scope::Unscoped).await.unwrap(), 1);
    assert_eq!(title(&*fixture, &key).await, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_session_of_the_request_crosses_the_socket() {
    let serving = serve(application(Arc::new(Fixture::blog())));
    let client = WireClient::connect(&serving.base, secret())
        .await
        .expect("it connects");
    let data = Contracted::over(client.clone().shared())
        .for_request(&RequestCx::new(Principal::anonymous()))
        .expect("bound");
    let model = post(&*data);
    // The request's cookie names the member of staff, not the principal.
    let read = with_cookies(Some("theme=dark; session=reader".into()), async {
        data.count(&model, everything(), Scope::Unscoped).await
    })
    .await;
    assert!(read.is_ok(), "{read:?}");
    let nobody = data.count(&model, everything(), Scope::Unscoped).await;
    assert!(nobody.is_err(), "no request, no session");
    let other = with_cookies(Some("other=reader".into()), async {
        data.count(&model, everything(), Scope::Unscoped).await
    })
    .await;
    assert!(other.is_err(), "only the cookie the application named");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_transaction_is_held_between_requests() {
    let fixture = Arc::new(Fixture::blog());
    let server = application(fixture.clone());
    let serving = serve(server.clone());
    let client = WireClient::connect(&serving.base, secret())
        .await
        .expect("it connects");
    let data = bound(&client, "editor");
    let model = post(&*data);
    let one = PrimaryKey::single("id", 1);
    let rename = |name: &str| vec![("title".to_string(), Value::from(name))];

    // Committed: both writes kept, after three requests.
    let mut tx = data.begin().await.expect("a transaction");
    assert_eq!(server.open_transactions(), 1);
    let key = tx
        .insert(&model, &new_post("In a transaction"))
        .await
        .unwrap();
    tx.update(&model, &one, &rename("Kept"), Scope::Unscoped)
        .await
        .unwrap();
    assert_eq!(title(&*fixture, &key).await, None, "not before the commit");
    tx.commit().await.expect("a commit");
    assert_eq!(server.open_transactions(), 0);
    assert_eq!(title(&*fixture, &one).await.as_deref(), Some("Kept"));
    assert_eq!(
        title(&*fixture, &key).await.as_deref(),
        Some("In a transaction")
    );

    // Rolled back: nothing kept.
    let mut tx = data.begin().await.expect("a transaction");
    tx.update(&model, &one, &rename("Gone"), Scope::Unscoped)
        .await
        .unwrap();
    tx.rollback().await.expect("a rollback");
    assert_eq!(title(&*fixture, &one).await.as_deref(), Some("Kept"));

    // Dropped: the client asks for a rollback.
    let mut tx = data.begin().await.expect("a transaction");
    tx.update(&model, &one, &rename("Dropped"), Scope::Unscoped)
        .await
        .unwrap();
    drop(tx);
    wait_until(|| server.open_transactions() == 0).await;
    assert_eq!(title(&*fixture, &one).await.as_deref(), Some("Kept"));

    // Nobody opens none.
    let refused = bound(&client, "").begin().await.err().expect("nobody");
    assert!(refused.to_string().contains("sign in"), "{refused}");
}

async fn wait_until(done: impl Fn() -> bool) {
    for _ in 0..200 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the condition never held");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_idle_transaction_rolls_back_and_the_cap_holds() {
    let fixture = Arc::new(Fixture::blog());
    let server = application(fixture.clone()).holding(Duration::from_millis(200), 2);
    let serving = serve(server.clone());
    let client = WireClient::connect(&serving.base, secret())
        .await
        .expect("it connects");
    let editor = client.with_session("editor");
    let claim = Claim::anonymous();

    let first = editor.begin(&claim).await.expect("one");
    let _second = editor.begin(&claim).await.expect("two");
    let third = editor.begin(&claim).await.err().expect("past the cap");
    assert!(third.message.contains("2 open transactions"), "{third}");
    assert!(third.to_string().contains("tx_max"), "{third}");

    // Idle past the timeout: the reaper rolls both back, with no request.
    wait_until(|| server.open_transactions() == 0).await;
    let mut first = first;
    let write = Write::Update {
        model: "post".into(),
        key: PrimaryKey::single("id", 1),
        values: vec![("title".into(), "Late".into())],
        scope: TabScope::Unscoped,
    };
    let caller = brocanth_backoffice::Caller {
        tab: "post".into(),
        level: brocanth_backoffice::Level::Edit,
        claim,
    };
    let gone = first.call(caller, write).await.expect_err("timed out");
    assert!(gone.message.contains("rolled back"), "{gone}");
    assert_eq!(
        title(&*fixture, &PrimaryKey::single("id", 1))
            .await
            .as_deref(),
        Some("On the Analytical Engine")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_data_side_checks_every_grant_on_the_wire() {
    let fixture = Arc::new(Fixture::blog());
    let serving = serve(application(fixture.clone()));
    let client = WireClient::connect(&serving.base, secret())
        .await
        .expect("it connects");
    let model = post(&*bound(&client, "reader"));

    // A reader reads, and cannot write.
    let as_reader = bound(&client, "reader");
    assert!(as_reader
        .count(&model, everything(), Scope::Unscoped)
        .await
        .is_ok());
    let refused = as_reader
        .insert(&model, &new_post("Forged"))
        .await
        .expect_err("a reader does not write");
    assert!(refused.to_string().contains("post.edit"), "{refused}");

    // Nobody reads nothing: no session, or one that names nobody.
    for session in ["", "a-dead-session"] {
        let nobody = ask(
            &serving.base,
            &Ask::Call {
                session: session.into(),
                op: list_all(TabScope::Unscoped),
            },
        )
        .await
        .expect_err("refused");
        assert_eq!(nobody.kind, ErrorKind::Refused, "{session:?}");
    }

    // A transaction belongs to the member of staff who opened it.
    let Ok(Reply::Opened { tx }) = ask(
        &serving.base,
        &Ask::Begin {
            session: "editor".into(),
        },
    )
    .await
    else {
        panic!("the editor opens a transaction");
    };
    let write = Write::Delete {
        model: "post".into(),
        key: PrimaryKey::single("id", 1),
        scope: TabScope::Unscoped,
    };
    let stolen = ask(
        &serving.base,
        &Ask::InTx {
            tx: tx.clone(),
            session: "other-editor".into(),
            write,
        },
    )
    .await
    .expect_err("another member of staff");
    assert_eq!(stolen.kind, ErrorKind::Refused);
    assert!(matches!(
        ask(&serving.base, &Ask::Rollback { tx }).await,
        Ok(Reply::Answer(_))
    ));
    assert!(title(&*fixture, &PrimaryKey::single("id", 1))
        .await
        .is_some());
}

/// The weakness wire version 1 had: a holder of the service secret sent a
/// superuser claim and `Scope::Unscoped`, and the server ran it. In
/// version 2 the claim does not cross; the application resolves the session
/// and checks the scope against its own rules (docs/backoffice.md §8, S5,
/// S8).
#[tokio::test(flavor = "multi_thread")]
async fn the_stolen_secret_alone_reads_no_row() {
    // An application whose admin scopes its rows: no model has a row
    // policy here, and nothing is unscoped, so no scope is one it writes.
    let scoped = WireServer::new(Arc::new(Fixture::blog()), secret())
        .principals(Arc::new(sessions))
        .rows(AdminConfig::new().into_row_check())
        .sign_in(sign_in());
    let serving = serve(scoped);

    // A version 1 call, signed: a superuser claim and no row rule. The
    // body does not decode as version 2, and nothing runs.
    let v1 = br#"{"Call":{"caller":{"tab":"post","level":"Read","claim":{"subject":"1","superuser":true,"grants":[]}},"op":{"Read":{"List":{"model":"post","offset":0,"limit":100,"search":{"term":"","columns":[]},"sort":null,"filter":null,"scope":"Unscoped"}}}}}"#;
    let (status, replied) = signed(&serving.base, v1).await;
    assert_eq!(status, 400);
    assert!(
        matches!(replied, Some(Err(ref e)) if e.kind == ErrorKind::Protocol),
        "{replied:?}"
    );

    // Version 2, with no session and with a session of somebody who is not
    // staff: refused before any row.
    for session in ["", "a-customer-session"] {
        let refused = ask(
            &serving.base,
            &Ask::Call {
                session: session.into(),
                op: list_all(TabScope::Unscoped),
            },
        )
        .await;
        assert!(
            matches!(refused, Err(ref e) if e.kind == ErrorKind::Refused),
            "{refused:?}"
        );
    }

    // Even a superuser's live session cannot widen the scope: the
    // application's admin scopes every row, so `Unscoped` is refused.
    let refused = ask(
        &serving.base,
        &Ask::Call {
            session: "super".into(),
            op: list_all(TabScope::Unscoped),
        },
    )
    .await
    .expect_err("an unscoped list on a scoped admin");
    assert_eq!(refused.kind, ErrorKind::Refused);
    assert!(refused.to_string().contains("one build"), "{refused}");

    // A panel call and a transaction with no live session: refused too.
    assert!(ask(
        &serving.base,
        &Ask::Begin {
            session: "a-customer-session".into()
        }
    )
    .await
    .is_err());
}

/// A row policy over the fixture's `post` table, for a scope check. Its
/// subject is the claim, as `Resolved::of_card` makes it.
mod rows {
    use brocanth_admin::row_policy::{Column, Entity, EntityPred, Ident, Policy, Pred};
    use brocanth_admin::AdminResource;
    use brocanth_backoffice::Claim;

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum Col {
        Id,
        AuthorId,
    }

    impl Column for Col {
        const ALL: &'static [Self] = &[Col::Id, Col::AuthorId];
        fn name(&self) -> &'static str {
            match self {
                Col::Id => "id",
                Col::AuthorId => "author_id",
            }
        }
    }

    pub struct PostTable;

    impl Entity for PostTable {
        type Column = Col;
        const TABLE: Ident = Ident::must("post");
        const PRIMARY_KEY: Col = Col::Id;
    }

    /// Each member of staff reads and changes the posts they wrote.
    pub struct Own;

    fn author(claim: &Claim) -> i64 {
        claim
            .subject
            .as_deref()
            .and_then(|s| s.parse().ok())
            .unwrap_or(-1)
    }

    impl Policy for Own {
        type Entity = PostTable;
        type Subject = Claim;
        fn list(&self, claim: &Claim) -> EntityPred<PostTable> {
            Pred::eq(Col::AuthorId, author(claim))
        }
        fn update(&self, claim: &Claim) -> EntityPred<PostTable> {
            self.list(claim)
        }
    }

    pub struct Posts;

    impl AdminResource for Posts {
        type Entity = PostTable;
        type Subject = Claim;
        type Policy = Own;
        const MODEL: &'static str = "post";
        fn policy(&self) -> &Own {
            &Own
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_scope_the_application_would_not_write_is_refused() {
    use brocanth_admin::row_policy::Dialect;
    use brocanth_admin::rows::AdminResource as _;

    let server = WireServer::new(Arc::new(Fixture::blog()), secret())
        .principals(Arc::new(sessions))
        .rows(AdminConfig::new().resource(rows::Posts).into_row_check())
        .sign_in(sign_in());
    let serving = serve(server);

    // What the editor's own rules compile to, and another member's.
    let editor = Claim::staff("2", false, ["post.edit"]);
    let other = Claim::staff("9", false, ["post.edit"]);
    let list_of = |claim: &Claim| {
        use brocanth_admin::row_policy::Policy as _;
        rows::Own
            .list(claim)
            .condition::<rows::PostTable>(Dialect::Postgres)
            .expect("it compiles")
    };
    let _ = rows::Posts::MODEL;

    // Another member's condition, sent with the editor's session.
    let refused = ask(
        &serving.base,
        &Ask::Call {
            session: "editor".into(),
            op: list_all(TabScope::Where(list_of(&other))),
        },
    )
    .await
    .expect_err("another member's rule");
    assert_eq!(refused.kind, ErrorKind::Refused);
    assert!(refused.to_string().contains("one build"), "{refused}");

    // Unscoped, on a model with a row policy.
    let refused = ask(
        &serving.base,
        &Ask::Call {
            session: "editor".into(),
            op: list_all(TabScope::Unscoped),
        },
    )
    .await
    .expect_err("unscoped");
    assert_eq!(refused.kind, ErrorKind::Refused);

    // A guarded update of key 1, carrying another member's admission. An
    // admission's condition does not hold the key: the server runs it with
    // the call's own key, so what it checks is whose rule it is.
    use brocanth_admin::row_policy::Policy as _;
    let admission_of = |claim: &Claim| {
        rows::Own
            .update(claim)
            .admission::<rows::PostTable>(
                Dialect::Postgres,
                brocanth_admin::row_policy::Value::Int(1),
            )
            .expect("it compiles")
            .condition()
            .clone()
    };
    let refused = ask(
        &serving.base,
        &Ask::Call {
            session: "editor".into(),
            op: Op::Write(Write::Update {
                model: "post".into(),
                key: PrimaryKey::single("id", 1),
                values: vec![("title".into(), "Moved".into())],
                scope: TabScope::Where(admission_of(&other)),
            }),
        },
    )
    .await
    .expect_err("another member's admission");
    assert_eq!(refused.kind, ErrorKind::Refused, "{refused}");

    // The editor's own rule passes the check and reaches the data side,
    // which may answer as it can: whatever it says, it is not a refusal.
    let passed = ask(
        &serving.base,
        &Ask::Call {
            session: "editor".into(),
            op: list_all(TabScope::Where(list_of(&editor))),
        },
    )
    .await;
    assert!(
        !matches!(passed, Err(ref e) if e.kind == ErrorKind::Refused),
        "{passed:?}"
    );
}

/// A read mask over the fixture's `post` table: a member of staff who is
/// not a superuser does not read `views` (docs/tanstack.md T129).
mod masked {
    use std::sync::Arc;

    use async_trait::async_trait;
    use brocanth_admin::data::{
        AdminData, AdminTransaction, DataError, ListRequest, Scope, Search,
    };
    use brocanth_admin::model::{ModelDescriptor, PrimaryKey, Row, Value};
    use brocanth_admin::row_policy::{Column, Entity, EntityPred, FieldMask, Ident, Policy, Pred};
    use brocanth_admin::{AdminResource, Fixture, RegistryEntry};
    use brocanth_backoffice::Claim;

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum Col {
        Id,
        Title,
        Views,
    }

    impl Column for Col {
        const ALL: &'static [Self] = &[Col::Id, Col::Title, Col::Views];
        fn name(&self) -> &'static str {
            match self {
                Col::Id => "id",
                Col::Title => "title",
                Col::Views => "views",
            }
        }
    }

    pub struct PostTable;

    impl Entity for PostTable {
        type Column = Col;
        const TABLE: Ident = Ident::must("post");
        const PRIMARY_KEY: Col = Col::Id;
    }

    /// Every row; `views` for a superuser only.
    pub struct Numbers;

    impl Policy for Numbers {
        type Entity = PostTable;
        type Subject = Claim;
        fn list(&self, _: &Claim) -> EntityPred<PostTable> {
            Pred::Always
        }
        fn readable(&self, claim: &Claim) -> FieldMask<Col> {
            match claim.superuser {
                true => FieldMask::all(),
                false => FieldMask::except([Col::Views]),
            }
        }
    }

    pub struct Posts;

    impl AdminResource for Posts {
        type Entity = PostTable;
        type Subject = Claim;
        type Policy = Numbers;
        const MODEL: &'static str = "post";
        fn policy(&self) -> &Numbers {
            &Numbers
        }
    }

    /// The fixture, running the one condition `Numbers` writes, `TRUE`, as
    /// every row.
    pub struct Trusting(pub Arc<Fixture>);

    fn trust(_: Scope<'_>) -> Scope<'static> {
        Scope::Unscoped
    }

    #[async_trait]
    impl AdminData for Trusting {
        fn registry(&self) -> Vec<RegistryEntry> {
            self.0.registry()
        }
        async fn count(
            &self,
            model: &ModelDescriptor,
            search: Search<'_>,
            scope: Scope<'_>,
        ) -> Result<usize, DataError> {
            self.0.count(model, search, trust(scope)).await
        }
        async fn list(&self, request: ListRequest<'_>) -> Result<Vec<Row>, DataError> {
            self.0
                .list(ListRequest {
                    scope: trust(request.scope),
                    ..request
                })
                .await
        }
        async fn fetch(
            &self,
            model: &ModelDescriptor,
            key: &PrimaryKey,
            scope: Scope<'_>,
        ) -> Result<Option<Row>, DataError> {
            self.0.fetch(model, key, trust(scope)).await
        }
        async fn insert(
            &self,
            model: &ModelDescriptor,
            values: &[(String, Value)],
        ) -> Result<PrimaryKey, DataError> {
            self.0.insert(model, values).await
        }
        async fn update(
            &self,
            model: &ModelDescriptor,
            key: &PrimaryKey,
            values: &[(String, Value)],
            scope: Scope<'_>,
        ) -> Result<u64, DataError> {
            self.0.update(model, key, values, trust(scope)).await
        }
        async fn delete(
            &self,
            model: &ModelDescriptor,
            key: &PrimaryKey,
            scope: Scope<'_>,
        ) -> Result<u64, DataError> {
            self.0.delete(model, key, trust(scope)).await
        }
        async fn begin(&self) -> Result<Box<dyn AdminTransaction + '_>, DataError> {
            self.0.begin().await
        }
    }
}

/// The signed answer to `ask`, as the bytes that crossed the socket.
async fn raw_answer(base: &str, ask: &Ask) -> String {
    let body = serde_json::to_vec(ask).unwrap();
    let signed = wire::sign(&secret(), PATH, &body, unix_now());
    reqwest::Client::new()
        .post(format!("{base}{PATH}"))
        .header(TIME_HEADER, &signed.time)
        .header(NONCE_HEADER, &signed.nonce)
        .header(SIGNATURE_HEADER, &signed.signature)
        .body(body)
        .send()
        .await
        .expect("it answers")
        .text()
        .await
        .expect("a body")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_column_the_read_mask_hides_does_not_cross_the_wire() {
    use brocanth_admin::query::{Direction, Sort};
    use brocanth_admin::row_policy::{Dialect, Pred};
    use brocanth_admin::{Compare, Filter};

    let server = WireServer::new(
        Arc::new(masked::Trusting(Arc::new(Fixture::blog()))),
        secret(),
    )
    .principals(Arc::new(sessions))
    .rows(AdminConfig::new().resource(masked::Posts).into_row_check())
    .sign_in(sign_in());
    let serving = serve(server);
    let always = || {
        TabScope::Where(
            Pred::<masked::Col>::Always
                .condition::<masked::PostTable>(Dialect::Postgres)
                .expect("it compiles"),
        )
    };
    let call = |session: &str, op: Op| Ask::Call {
        session: session.into(),
        op,
    };

    // A list and a fetch: the reader's rows carry no `views`, not even its
    // name; the superuser's carry it.
    let fetch = Op::Read(Read::Fetch {
        model: "post".into(),
        key: PrimaryKey::single("id", 1),
        scope: always(),
    });
    for op in [list_all(always()), fetch] {
        let body = raw_answer(&serving.base, &call("reader", op.clone())).await;
        assert!(body.contains("Analytical Engine"), "{body}");
        assert!(!body.contains("views"), "the payload names `views`: {body}");
        assert!(
            !body.contains("{\"Int\":1843}"),
            "the payload holds a count: {body}"
        );
        let body = raw_answer(&serving.base, &call("super", op)).await;
        assert!(
            body.contains("views") && body.contains("{\"Int\":1843}"),
            "{body}"
        );
    }

    // A sort, a filter, a search or a fetch by `views`: refused for the
    // reader, so no count or order tells what it holds.
    let filtered = TabSearch {
        term: String::new(),
        columns: Vec::new(),
        filters: vec![Filter {
            column: "views".into(),
            compare: Compare::Ge,
            values: vec![Value::Int(100)],
        }],
    };
    let searched = TabSearch {
        term: "18".into(),
        columns: vec!["views".into()],
        filters: Vec::new(),
    };
    let sorted = Op::Read(Read::List {
        model: "post".into(),
        offset: 0,
        limit: 100,
        search: TabSearch::default(),
        sort: Some(Sort {
            column: "views".into(),
            direction: Direction::Descending,
        }),
        filter: None,
        scope: always(),
    });
    let refused = [
        sorted,
        Op::Read(Read::Count {
            model: "post".into(),
            search: filtered,
            scope: always(),
        }),
        Op::Read(Read::Count {
            model: "post".into(),
            search: searched,
            scope: always(),
        }),
        Op::Read(Read::FetchMany {
            model: "post".into(),
            column: "views".into(),
            keys: vec!["1843".into()],
            scope: always(),
        }),
    ];
    for op in refused {
        let error = ask(&serving.base, &call("reader", op.clone()))
            .await
            .expect_err("a read by a hidden column");
        assert_eq!(error.kind, ErrorKind::Refused, "{error}");
        assert!(error.to_string().contains("read mask"), "{error}");
        assert!(
            ask(&serving.base, &call("super", op)).await.is_ok(),
            "the superuser reads `views`"
        );
    }
}

/// A tab whose answer holds one `post` record, as the history's does: it
/// leaves out each column the mask it is handed hides.
struct OneRecord;

#[async_trait::async_trait]
impl brocanth_admin::panel::remote::PanelServe for OneRecord {
    fn level(&self, _call: &str) -> Result<brocanth_admin::policy::Level, String> {
        Ok(brocanth_admin::policy::Level::Read)
    }

    async fn serve(&self, _who: &Principal<'_>, _call: &str) -> Result<String, String> {
        Err("the wire server calls serve_masked".to_string())
    }

    async fn serve_masked(
        &self,
        _who: &Principal<'_>,
        mask: &dyn brocanth_admin::panel::ReadMask,
        _call: &str,
    ) -> Result<String, String> {
        let hidden = mask.hidden("post");
        let record: Vec<(&str, &str)> = [("title", "Analytical Engine"), ("views", "731904")]
            .into_iter()
            .filter(|(name, _)| !hidden.hides(name))
            .collect();
        Ok(serde_json::to_string(&record).unwrap())
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_panel_answer_is_masked_with_the_servers_mask_for_the_resolved_staff() {
    let server = WireServer::new(
        Arc::new(masked::Trusting(Arc::new(Fixture::blog()))),
        secret(),
    )
    .principals(Arc::new(sessions))
    .rows(AdminConfig::new().resource(masked::Posts).into_row_check())
    .panel("record", Arc::new(OneRecord))
    .sign_in(sign_in());
    let serving = serve(server);
    let panel = |session: &str| Ask::Panel {
        tab: "record".into(),
        session: session.into(),
        call: "{}".into(),
    };
    // The reader's answer holds neither the name nor the value of `views`:
    // the bytes that crossed the socket. The superuser's holds both.
    let all = raw_answer(&serving.base, &panel("super")).await;
    assert!(
        all.contains("views") && all.contains("731904"),
        "the superuser reads `views`: {all}"
    );
    let reader = raw_answer(&serving.base, &panel("record-reader")).await;
    assert!(reader.contains("Analytical Engine"), "an answer: {reader}");
    assert!(!reader.contains("views"), "{reader}");
    assert!(!reader.contains("731904"), "{reader}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_resolves_to_its_card_and_the_card_is_kept_for_its_time() {
    // The application's sessions, with a role an operator can revoke.
    let granted = Arc::new(Mutex::new(vec!["post.read".to_string()]));
    let roles = Arc::clone(&granted);
    let principals = move |session: &str| {
        (session == "ada").then(|| {
            let held = roles.lock().unwrap().clone();
            let held: Vec<&str> = held.iter().map(String::as_str).collect();
            Resolved::of_card(card("5", false, &held))
        })
    };
    // The server keeps nothing, so what the client keeps is what is seen.
    let server = WireServer::new(Arc::new(Fixture::blog()), secret())
        .principals(Arc::new(principals))
        .staff_ttl(Duration::ZERO)
        .sign_in(sign_in());
    let serving = serve(server);

    let client = WireClient::lazy(&serving.base, Some(SECRET))
        .staff_ttl(Duration::from_millis(300))
        .connected()
        .await
        .expect("it connects");
    let ada = client
        .staff("ada")
        .await
        .expect("an answer")
        .expect("staff");
    assert_eq!(ada.account, "5");
    assert_eq!(ada.permissions, ["post.read"]);
    assert_eq!(client.staff("a-customer").await.expect("an answer"), None);
    assert_eq!(client.staff("").await.expect("an answer"), None);

    // Revoked on the application: the binary acts after its time, not
    // before.
    granted.lock().unwrap().clear();
    let kept = client.staff("ada").await.unwrap().unwrap();
    assert_eq!(kept.permissions, ["post.read"], "within the time to live");
    tokio::time::sleep(Duration::from_millis(400)).await;
    let now = client.staff("ada").await.unwrap().unwrap();
    assert!(now.permissions.is_empty(), "after it");

    // "Log out" drops the entry at once.
    granted.lock().unwrap().push("post.edit".into());
    let _ = client.staff("ada").await.unwrap();
    granted.lock().unwrap().clear();
    client.forget("ada");
    assert!(client
        .staff("ada")
        .await
        .unwrap()
        .unwrap()
        .permissions
        .is_empty());

    // A time of zero asks each time.
    let eager = WireClient::lazy(&serving.base, Some(SECRET)).staff_ttl(Duration::ZERO);
    granted.lock().unwrap().push("post.edit".into());
    assert_eq!(
        eager.staff("ada").await.unwrap().unwrap().permissions,
        ["post.edit"]
    );
    granted.lock().unwrap().clear();
    assert!(eager
        .staff("ada")
        .await
        .unwrap()
        .unwrap()
        .permissions
        .is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fingerprint_that_differs_fails_the_check() {
    let serving = serve(application(Arc::new(Fixture::blog())).fingerprint("0.1.0; models: post"));
    let same = WireClient::lazy(&serving.base, Some(SECRET))
        .expecting(|| "0.1.0; models: post".to_string());
    assert!(same.check().is_ok());
    let other = WireClient::lazy(&serving.base, Some(SECRET))
        .expecting(|| "0.1.0; models: post,user".to_string());
    let error = other.check().expect_err("another build");
    assert!(
        error
            .to_string()
            .contains("help: deploy the application and the backoffice from one build"),
        "{error}"
    );
}

/// A `Hello` that failed is not kept: the next ask sends it again, and the
/// first one that passes is the one kept (docs/backoffice.md §8.9, S18).
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_hello_is_sent_again() {
    let free = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
    let addr = free.local_addr().expect("an address").to_string();
    drop(free);
    let client = WireClient::lazy(&format!("http://{addr}"), Some(SECRET));
    assert!(client.hello_again().await.is_err(), "nothing listens yet");
    assert!(!client.has_welcome());
    assert!(client.check().is_err(), "nothing listens yet");

    let _serving = serve_at(application(Arc::new(Fixture::blog())), addr);
    client
        .hello_again()
        .await
        .expect("the application answers now");
    assert!(client.has_welcome());
    assert!(client.check().is_ok());
    assert_eq!(client.welcome().expect("kept").sign_in, sign_in());
}

/// What the journal heard: who, the model and the key.
type Heard = (Option<String>, String, String);

#[tokio::test(flavor = "multi_thread")]
async fn the_journal_names_the_author_from_the_session_and_matches_a_write() {
    let heard: Arc<Mutex<Vec<Heard>>> = Arc::default();
    let into = Arc::clone(&heard);
    let rows = AdminConfig::new()
        .unscoped_rows_unsafe_for_development()
        .user_label(|who| {
            who.downcast::<Claim>()
                .and_then(|claim| claim.subject.clone())
                .map(|id| format!("staff {id}"))
        })
        .journal(move |write: &AdminWrite<'_>| {
            into.lock().unwrap().push((
                write.who.map(str::to_string),
                write.model.to_string(),
                write.key.to_string(),
            ));
        })
        .into_row_check();
    let fixture = Arc::new(Fixture::blog());
    let server = WireServer::new(fixture.clone(), secret())
        .principals(Arc::new(sessions))
        .rows(rows)
        .sign_in(sign_in());
    let serving = serve(server);
    let entry = |key: &str| JournalEntry {
        who: Some("somebody else".into()),
        model: "post".into(),
        table: "post".into(),
        key: key.into(),
        label: "One".into(),
        kind: Wrote::Updated,
        fields: vec![Change {
            name: "title".into(),
            before: Some("a".into()),
            after: Some("b".into()),
        }],
    };

    // No write matches: refused, and nothing is recorded.
    let refused = ask(
        &serving.base,
        &Ask::Journal {
            session: "editor".into(),
            entry: entry("1"),
        },
    )
    .await
    .expect_err("no write");
    assert_eq!(refused.kind, ErrorKind::Refused);

    // The editor writes, and the entry for that write is recorded, named
    // by the application's label and not the entry's.
    let client = WireClient::connect(&serving.base, secret())
        .await
        .expect("it connects");
    let data = bound(&client, "editor");
    let model = post(&*data);
    data.update(
        &model,
        &PrimaryKey::single("id", 1),
        &[("title".into(), "b".into())],
        Scope::Unscoped,
    )
    .await
    .expect("an update");
    // Another member of staff cannot claim it.
    assert!(ask(
        &serving.base,
        &Ask::Journal {
            session: "other-editor".into(),
            entry: entry("1"),
        },
    )
    .await
    .is_err());
    assert!(matches!(
        ask(
            &serving.base,
            &Ask::Journal {
                session: "editor".into(),
                entry: entry("1"),
            },
        )
        .await,
        Ok(Reply::Recorded)
    ));
    assert_eq!(
        heard.lock().unwrap().as_slice(),
        [(Some("staff 2".into()), "post".into(), "1".into())]
    );
    // One write, one entry.
    assert!(ask(
        &serving.base,
        &Ask::Journal {
            session: "editor".into(),
            entry: entry("1"),
        },
    )
    .await
    .is_err());

    // The binary's journal sends the same entry with the request's session.
    use brocanth_admin::journal::Journal as _;
    let journal = client.journal();
    data.update(
        &model,
        &PrimaryKey::single("id", 2),
        &[("title".into(), "c".into())],
        Scope::Unscoped,
    )
    .await
    .expect("an update");
    with_cookies(Some("session=editor".into()), async {
        journal.record(&AdminWrite {
            who: Some("forged"),
            model: "post",
            table: "post",
            key: "2",
            label: "Two",
            kind: brocanth_admin::journal::Written::Updated,
            fields: &[],
        });
    })
    .await;
    wait_until(|| heard.lock().unwrap().len() == 2).await;
    assert_eq!(heard.lock().unwrap()[1].0.as_deref(), Some("staff 2"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bad_secret_and_another_version_are_refused_at_connect() {
    let serving = serve(application(Arc::new(Fixture::blog())));

    // Another secret: the server refuses the request.
    let other = ServiceSecret::parse("another-secret-of-thirty-two-bytes-long").expect("long");
    let refused = WireClient::connect(&serving.base, other)
        .await
        .expect_err("another secret");
    assert_eq!(refused.kind, ErrorKind::Refused);
    assert!(refused.to_string().contains("service_secret"), "{refused}");

    // A client of wire version 1: refused, with what to do.
    let old = ask(&serving.base, &Ask::Hello { version: 1 })
        .await
        .expect_err("version 1");
    assert_eq!(old.kind, ErrorKind::Protocol);
    assert!(old.to_string().contains("version 1"), "{old}");
    assert!(old.to_string().contains("help:"), "{old}");

    // A client with no secret, or a short one, fails its check at start,
    // before it sends anything.
    let lazy = WireClient::lazy(&serving.base, None);
    let error = lazy.check().expect_err("no secret");
    assert!(error.to_string().contains("service_secret"), "{error}");
    assert!(WireClient::lazy(&serving.base, Some("short"))
        .check()
        .is_err());
    assert!(WireClient::lazy("app:3000", Some(SECRET)).check().is_err());

    // The same client, right, connects lazily on a thread of its own.
    let lazy = WireClient::lazy(&serving.base, Some(SECRET));
    assert!(lazy.check().is_ok());
    assert!(!lazy.registry().is_empty());

    // Nobody listens: the check names the setting to fix.
    let down = WireClient::lazy("http://127.0.0.1:9", Some(SECRET));
    let error = down.check().expect_err("nobody listens");
    assert!(
        error.to_string().contains("--backoffice.wire=true"),
        "{error}"
    );
}

/// One raw request to the wire: the status and the body.
async fn raw(base: &str, headers: &[(&str, &str)], body: &[u8]) -> (u16, String) {
    let mut request = reqwest::Client::new().post(format!("{base}{PATH}"));
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let response = request
        .body(body.to_vec())
        .send()
        .await
        .expect("it answers");
    let status = response.status().as_u16();
    (status, response.text().await.unwrap_or_default())
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unsigned_a_stale_and_a_replayed_request_are_refused() {
    let serving = serve(application(Arc::new(Fixture::blog())));
    let body = serde_json::to_vec(&Ask::Hello {
        version: wire::VERSION,
    })
    .unwrap();

    let (status, text) = raw(&serving.base, &[], &body).await;
    assert_eq!(status, 401, "{text}");
    assert!(text.contains("service secret"), "{text}");

    // Signed a few minutes ago.
    let stale = wire::sign(&secret(), PATH, &body, unix_now() - 300);
    let headers = [
        (TIME_HEADER, stale.time.as_str()),
        (NONCE_HEADER, stale.nonce.as_str()),
        (SIGNATURE_HEADER, stale.signature.as_str()),
    ];
    let (status, text) = raw(&serving.base, &headers, &body).await;
    assert_eq!(status, 401, "{text}");

    // Right once, refused the second time.
    let fresh = wire::sign(&secret(), PATH, &body, unix_now());
    let headers = [
        (TIME_HEADER, fresh.time.as_str()),
        (NONCE_HEADER, fresh.nonce.as_str()),
        (SIGNATURE_HEADER, fresh.signature.as_str()),
    ];
    assert_eq!(raw(&serving.base, &headers, &body).await.0, 200);
    let (status, text) = raw(&serving.base, &headers, &body).await;
    assert_eq!(status, 401);
    assert!(text.contains("already answered"), "{text}");

    // The signature binds the body.
    let other = wire::sign(&secret(), PATH, &body, unix_now());
    let headers = [
        (TIME_HEADER, other.time.as_str()),
        (NONCE_HEADER, other.nonce.as_str()),
        (SIGNATURE_HEADER, other.signature.as_str()),
    ];
    let forged = br#"{"Begin":{"session":"super"}}"#;
    assert_eq!(raw(&serving.base, &headers, forged).await.0, 401);

    // Another verb.
    let response = reqwest::get(format!("{}{PATH}", serving.base))
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 405);
}

// -- the admin's screens over the wire -----------------------------------

/// The backoffice: the admin, its rows and its flags tab over the wire, and
/// a policy that lets everybody in, so every refusal below is the data
/// side's. Who asks is the request's session cookie.
fn backoffice(
    client: &WireClient,
) -> TestClient<impl Sized + 'static, brocanth::plugin_hooks::NoHooks> {
    let tabs = client.clone();
    let panels: Arc<dyn PanelWire> = client.panels();
    let config = AdminConfig::new()
        .at("/admin")
        .discovering(Discovery::new().under("blog::models"))
        .unscoped_rows_unsafe_for_development()
        .with_policy(policy_fn(|_: &Principal<'_>, _| true))
        .panel(FlagsPanel::over(Arc::new(RemoteFlags::new(panels)), &[]))
        .data_through(move |_local| Contracted::over(tabs.clone().shared()).shared());
    let mut app = AppBuilder::new()
        .plugin(AdminPlugin::new(
            // The backoffice's own source is never read: `data_through`
            // replaces it with the wire.
            AdminSetup::new(Arc::new(Fixture::new()), config),
        ))
        .build()
        .expect("an application");
    app.mount_routes::<AdminPlugin>("/admin")
        .expect("the routes");
    TestClient::new(app)
}

/// `request`, sent as the browser of `session` sends it: the binary's
/// server wrap runs it inside `with_cookies`.
async fn as_session<C: Sized + 'static>(
    admin: &TestClient<C, brocanth::plugin_hooks::NoHooks>,
    session: &str,
    request: TestRequest,
) -> brocanth_test::TestResponse {
    let cookies = (!session.is_empty()).then(|| format!("{COOKIE}={session}"));
    with_cookies(cookies, admin.send_async(request)).await
}

#[tokio::test(flavor = "multi_thread")]
async fn the_admin_screens_run_over_the_wire() {
    let fixture = Arc::new(Fixture::blog());
    let flags = Flags::with_store(Arc::new(MemoryStore::new()));
    flags.set("beta", Rule::everyone()).await.expect("stored");
    let server = application(fixture.clone())
        .panel("flags", FlagsServe::new(Arc::new(flags.clone())).shared());
    let serving = serve(server);
    let client = WireClient::connect(&serving.base, secret())
        .await
        .expect("it connects");
    let admin = backoffice(&client);

    let list = as_session(&admin, "reader", TestRequest::get("/admin/post")).await;
    assert_eq!(list.status(), 200, "{}", list.text());
    list.html().assert_text("On the Analytical Engine");

    let edit = [
        ("title", "Edited over the wire"),
        ("body", "Notes."),
        ("author_id", "1"),
        ("published", "on"),
        ("views", "1843"),
        ("published_at", "1843-10-01"),
    ];
    let refused = as_session(
        &admin,
        "reader",
        TestRequest::post("/admin/post/1").form(&edit),
    )
    .await;
    assert_ne!(
        refused.status(),
        303,
        "the data side refuses a reader's write"
    );
    let one = PrimaryKey::single("id", 1);
    assert_eq!(
        title(&*fixture, &one).await.as_deref(),
        Some("On the Analytical Engine")
    );
    let saved = as_session(
        &admin,
        "editor",
        TestRequest::post("/admin/post/1").form(&edit),
    )
    .await;
    assert_eq!(saved.status(), 303);
    assert_eq!(
        title(&*fixture, &one).await.as_deref(),
        Some("Edited over the wire")
    );

    // The flags tab reads the application's flags over the wire.
    let tab = as_session(&admin, "reader", TestRequest::get("/admin/flags")).await;
    assert_eq!(tab.status(), 200, "{}", tab.text());
    tab.html().assert_text("beta");
    let nobody = as_session(&admin, "", TestRequest::get("/admin/flags")).await;
    assert!(
        nobody.text().contains("could not be read"),
        "the data side refuses nobody: {}",
        nobody.text()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_panel_call_crosses_the_wire_with_its_grant_checked() {
    let flags = Flags::with_store(Arc::new(MemoryStore::new()));
    let server = application(Arc::new(Fixture::blog()))
        .panel("flags", FlagsServe::new(Arc::new(flags.clone())).shared());
    let serving = serve(server);
    let client = WireClient::connect(&serving.base, secret())
        .await
        .expect("it connects");
    let as_editor = RemoteFlags::new(client.with_session("editor").panels());
    let as_reader = RemoteFlags::new(client.with_session("reader").panels());
    let nobody = RemoteFlags::new(client.panels());
    // The principal does not cross: the session decides.
    let anyone = Principal::anonymous();

    as_editor
        .set(&anyone, "beta", Rule::percent(25))
        .await
        .expect("an editor sets a rule");
    assert_eq!(flags.rule("beta"), Some(Rule::percent(25)));
    let view = as_reader.read(&anyone).await.expect("a reader reads");
    assert_eq!(view.rule("beta"), Some(&Rule::percent(25)));
    let refused = as_reader
        .remove(&anyone, "beta")
        .await
        .expect_err("a reader does not write");
    assert!(refused.contains("flags.edit"), "{refused}");
    assert!(nobody.read(&anyone).await.is_err());
    as_editor
        .remove(&anyone, "beta")
        .await
        .expect("an editor removes it");
    assert_eq!(flags.rule("beta"), None);
}

/// Each tab serves itself: the application's wire serves every tab of its
/// admin that has a data contract (`AdminConfig::panel_serves`), and one
/// call turns the backoffice's tabs remote (`AdminConfig::panels_through`).
/// The backoffice's own flags cell stays empty: what the tab shows came
/// over the socket.
#[tokio::test(flavor = "multi_thread")]
async fn each_tab_serves_itself_over_the_wire() {
    use brocanth_admin::late::Late;
    use brocanth_admin::{Admin, Submission};

    let flags = Flags::with_store(Arc::new(MemoryStore::new()));
    flags.set("beta", Rule::everyone()).await.expect("stored");
    let application_config = AdminConfig::new().panel(FlagsPanel::new(flags.clone(), &[]));
    let served = application_config.panel_serves();
    assert_eq!(
        served
            .iter()
            .map(|(tab, _)| tab.as_str())
            .collect::<Vec<_>>(),
        ["flags"]
    );
    let server = served.into_iter().fold(
        application(Arc::new(Fixture::blog())),
        |server, (tab, serve)| server.panel(tab, serve),
    );
    let serving = serve(server);
    let client = WireClient::connect(&serving.base, secret())
        .await
        .expect("it connects");
    let config = AdminConfig::new()
        .panel(FlagsPanel::late(Late::new(), &[]))
        .panels_through(client.panels())
        .unscoped_rows_unsafe_for_development()
        .with_policy(policy_fn(|_: &Principal<'_>, _| true));
    let admin = Admin::try_new(Arc::new(Fixture::blog()), config).expect("the admin builds");
    let dispatch = |session: &'static str, verb: &'static str, path: &'static str, form| {
        let admin = &admin;
        with_cookies(Some(format!("{COOKIE}={session}")), async move {
            admin
                .dispatch(Principal::anonymous(), verb, path, "", &form)
                .await
        })
    };

    let page = dispatch("reader", "GET", "/admin/flags", Submission::default())
        .await
        .expect("the tab");
    assert!(
        page.html().is_some_and(|html| html.contains("beta")),
        "{page:?}"
    );
    let form = || Submission::from_pairs([("percent", "25")]);
    dispatch("reader", "POST", "/admin/flags/beta", form())
        .await
        .expect("a page");
    assert_eq!(
        flags.rule("beta"),
        Some(Rule::everyone()),
        "the data side refuses a reader's write"
    );
    let saved = dispatch("editor", "POST", "/admin/flags/beta", form())
        .await
        .expect("a page");
    assert_eq!(saved.status(), 303);
    assert_eq!(flags.rule("beta"), Some(Rule::percent(25)));
}

/// `[backoffice] wire_addr`: the wire answers on a listener of its own, and
/// nothing else does there (docs/backoffice.md §8, S17).
#[tokio::test(flavor = "multi_thread")]
async fn the_wire_answers_on_its_own_listener() {
    let server = application(Arc::new(Fixture::blog()));
    let listener = server.listen("127.0.0.1:0").await.expect("it listens");
    let addr = listener.addr();
    let base = format!("http://{addr}");
    let client = WireClient::connect(&base, secret())
        .await
        .expect("it connects");
    assert!(client.check().is_ok());
    let other = reqwest::get(format!("{base}/admin")).await.unwrap();
    assert_eq!(other.status().as_u16(), 404);

    // A taken address is refused, with what to do.
    let Err(taken) = application(Arc::new(Fixture::blog()))
        .listen(&addr.to_string())
        .await
    else {
        panic!("the address is taken");
    };
    assert!(
        taken.contains("help: set --backoffice.wire_addr"),
        "{taken}"
    );
    listener.stop();
}

/// A wire whose sessions resolve after `delay`: a slow call. `started`
/// turns true when a resolve begins, `answered` when it ends.
fn slow_application(
    delay: Duration,
    started: Arc<std::sync::atomic::AtomicBool>,
    answered: Arc<std::sync::atomic::AtomicBool>,
) -> WireServer {
    use std::sync::atomic::Ordering;
    let principals = wire::resolve_with(move |session| {
        let (started, answered) = (Arc::clone(&started), Arc::clone(&answered));
        Box::pin(async move {
            started.store(true, Ordering::SeqCst);
            tokio::time::sleep(delay).await;
            answered.store(true, Ordering::SeqCst);
            Ok(sessions(&session))
        })
    });
    WireServer::new(Arc::new(Fixture::blog()), secret())
        .principals(principals)
        .rows(unscoped())
        .staff_ttl(Duration::ZERO)
        .sign_in(sign_in())
}

/// A stop drains the wire's own listener: a slow call that started before
/// the stop answers, and the drain -- what `before_stop` waits for before
/// the plugins stop -- returns only after it (docs/backoffice.md §8, S17).
#[tokio::test(flavor = "multi_thread")]
async fn a_slow_wire_call_answers_before_the_drain_returns() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let (started, answered) = (
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
    );
    let server = slow_application(
        Duration::from_millis(500),
        Arc::clone(&started),
        Arc::clone(&answered),
    );
    let listener = server.listen("127.0.0.1:0").await.expect("it listens");
    let base = format!("http://{}", listener.addr());
    let client = WireClient::connect(&base, secret())
        .await
        .expect("it connects");
    let call = tokio::spawn(async move { client.staff("reader").await });
    wait_until(|| started.load(Ordering::SeqCst)).await;

    listener
        .drain(Duration::from_secs(10))
        .await
        .expect("the call answers inside the budget");
    assert!(
        answered.load(Ordering::SeqCst),
        "the drain returned before the call answered"
    );
    let card = call.await.expect("no panic").expect("an answer");
    assert_eq!(card.expect("staff").account, "1");
    // Closed: a new call finds no listener.
    assert!(std::net::TcpStream::connect(listener.addr()).is_err());
    // A second drain has nothing to wait for.
    listener
        .drain(Duration::ZERO)
        .await
        .expect("drained already");
}

/// A call longer than the budget is cut off, and the drain says so with
/// what to do: the plugins do not wait for ever.
#[tokio::test(flavor = "multi_thread")]
async fn a_wire_call_past_the_budget_is_cut_off_with_help() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let (started, answered) = (
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
    );
    let server = slow_application(
        Duration::from_secs(30),
        Arc::clone(&started),
        Arc::clone(&answered),
    );
    let listener = server.listen("127.0.0.1:0").await.expect("it listens");
    let base = format!("http://{}", listener.addr());
    let client = WireClient::connect(&base, secret())
        .await
        .expect("it connects");
    let call = tokio::spawn(async move { client.staff("reader").await });
    wait_until(|| started.load(Ordering::SeqCst)).await;

    let begun = std::time::Instant::now();
    let error = listener
        .drain(Duration::from_millis(200))
        .await
        .expect_err("the call outlives the budget");
    assert!(
        begun.elapsed() < Duration::from_secs(5),
        "{:?}",
        begun.elapsed()
    );
    assert!(
        error.contains("help: raise `[server] shutdown_grace_secs`"),
        "{error}"
    );
    assert!(!answered.load(Ordering::SeqCst));
    assert!(
        call.await.expect("no panic").is_err(),
        "the call was cut off"
    );
}
