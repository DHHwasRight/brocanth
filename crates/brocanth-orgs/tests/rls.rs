//! Orgs under row-level security, on a real Postgres: a member of org A
//! reads and writes no row of org B, through the policy and through the
//! database.
//!
//! The three policies on the orgs tables are the ones the `orgs` module
//! writes with `policy` and `rls` (`src/scaffold.rs`, `DB_POLICY`). The
//! `projects` table is an application's own org-owned table, with the rule
//! `docs/orgs.md` O3 gives every such table. `Policy::from_rules` turns
//! each into database policies on a forced table; the store runs as the
//! `orgs` writer role, and a request as `app_user`, through a login role
//! that is neither the owner nor a superuser.
//!
//! Each `db { … }` clause also runs the agreement test of
//! docs/policy-rls-bridge.md decision 10 on the same URL.
//!
//! ```sh
//! BROCANTH_TEST_DATABASE_URL=postgres://postgres:pg@localhost:55510/postgres \
//!   cargo test -p brocanth-orgs --test rls
//! ```
//!
//! The URL's user must be a superuser: the test creates roles. Without a
//! URL, each test says `!! SKIPPED` on stderr and passes.
#![allow(missing_docs)]

use std::str::FromStr as _;
use std::sync::atomic::{AtomicU32, Ordering};

use brocanth_db::sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use brocanth_db::sqlx::{self, AssertSqlSafe};
use brocanth_db::{Db, DbConfig, DbError, DbIdentity, Tx};
use brocanth_orgs::{HookFuture, OrgError, OrgStore, SCHEMA};
use brocanth_policy::{Dialect, Policy as _, Value};
use brocanth_rls::{Command, Policy, Role, RulePolicies, Schema};

/// The subject: the attributes the policies read.
#[derive(Clone, Debug, Default, brocanth_policy::Subject)]
pub struct Visitor {
    /// The signed-in account, as text.
    #[attr]
    pub account: Option<String>,
    /// The org of the request's path.
    #[attr]
    pub org: Option<i64>,
}

fn who(account: &str, org: i64) -> Visitor {
    Visitor {
        account: Some(account.to_string()),
        org: Some(org),
    }
}

brocanth_policy::policy! {
    pub entity Org in "brocanth_orgs" {
        #[key] id: i64,
        slug: String,
        name: String,
    }

    pub entity Member in "brocanth_org_members" {
        #[key] id: i64,
        org_id: i64,
        account: String,
        role: String,
    }

    pub entity Invitation in "brocanth_org_invitations" {
        #[key] id: i64,
        org_id: i64,
        email: String,
        role: String,
    }

    /// An application's own table, owned by an org.
    pub entity Project in "projects" {
        #[key] id: i64,
        org_id: i64,
        name: String,
    }

    #[db]
    pub policy OrgPolicy(who: &Visitor) for Org {
        list: exists Member(org_id == id, account == who.account else deny),
        create: never,
        db {
            subjects: [
                Visitor::default(),
                Visitor { account: Some("1".to_string()), org: Some(1) },
                Visitor { account: Some("1".to_string()), org: None },
            ],
        }
    }

    #[db]
    pub policy MemberPolicy(who: &Visitor) for Member {
        list: account == who.account else deny || org_id == who.org else deny,
        create: never,
        db {
            subjects: [
                Visitor::default(),
                Visitor { account: Some("1".to_string()), org: Some(1) },
                Visitor { account: None, org: Some(1) },
            ],
        }
    }

    #[db]
    pub policy InvitationPolicy(who: &Visitor) for Invitation {
        list: org_id == who.org else deny
            && exists Member(org_id == org_id, account == who.account else deny),
        create: never,
        db {
            subjects: [
                Visitor::default(),
                Visitor { account: Some("1".to_string()), org: Some(1) },
                Visitor { account: Some("1".to_string()), org: Some(2) },
            ],
        }
    }

    #[db]
    pub policy ProjectPolicy(who: &Visitor) for Project {
        list: org_id == who.org else deny
            && exists Member(org_id == org_id, account == who.account else deny),
        create: org_id == who.org else deny
            && exists Member(org_id == org_id, account == who.account else deny),
        update: org_id == who.org else deny
            && exists Member(org_id == org_id, account == who.account else deny),
        delete: org_id == who.org else deny
            && exists Member(org_id == org_id, account == who.account else deny),
        writable { only [name] }
        writable_on_create { only [name, org_id] }
        db {
            subjects: [
                Visitor::default(),
                Visitor { account: Some("1".to_string()), org: Some(1) },
                Visitor { account: Some("1".to_string()), org: Some(2) },
            ],
        }
    }
}

fn url() -> Option<String> {
    brocanth_rls::agreement::test_database_url()
}

fn skipped() {
    use std::io::Write as _;
    let name = std::thread::current().name().unwrap_or("a test").to_owned();
    let _ = std::io::stderr()
        .write_all(format!("!! SKIPPED {name}: set BROCANTH_TEST_DATABASE_URL\n").as_bytes());
}

async fn exec(db: &Db, sql: &str) {
    sqlx::raw_sql(AssertSqlSafe(sql.to_owned()))
        .execute(db.pool())
        .await
        .unwrap_or_else(|e| panic!("{sql}: {e}"));
}

/// One test's schema and roles. Roles are cluster-wide, so each name
/// carries the process id and a counter.
struct Names {
    schema: String,
    app_user: String,
    orgs: String,
    login: String,
}

impl Names {
    fn unique() -> Names {
        static N: AtomicU32 = AtomicU32::new(0);
        let prefix = format!(
            "orgs_rls_{}_{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        );
        Names {
            schema: prefix.clone(),
            app_user: format!("{prefix}_app"),
            orgs: format!("{prefix}_orgs"),
            login: format!("{prefix}_login"),
        }
    }

    fn app_user(&self) -> Role {
        Role::new(&self.app_user).member(&self.login)
    }

    /// The orgs store's role: every command on the orgs tables, as the
    /// generated `orgs()` role.
    fn orgs(&self) -> Role {
        Role::new(&self.orgs).member(&self.login)
    }

    async fn teardown(&self, admin: &Db) {
        let mut sql = format!("DROP SCHEMA IF EXISTS {} CASCADE;", self.schema);
        for role in [&self.app_user, &self.orgs, &self.login] {
            sql.push_str(&format!(
                "DO $$ BEGIN IF EXISTS (SELECT FROM pg_roles WHERE rolname = '{role}') THEN
                     EXECUTE 'DROP OWNED BY {role} CASCADE'; EXECUTE 'DROP ROLE {role}';
                 END IF; END $$;"
            ));
        }
        exec(admin, &sql).await;
    }
}

const ALL: [Command; 4] = [
    Command::Select,
    Command::Insert,
    Command::Update,
    Command::Delete,
];

/// The orgs tables' policies, as the generated `db_policies` functions
/// write them: the request's rules, and the `orgs` role for the store.
fn orgs_policies(n: &Names) -> [RulePolicies; 3] {
    let role = n.app_user();
    [
        Policy::from_rules::<OrgPolicy>(&role)
            .writer(n.orgs(), ALL)
            .sequence("brocanth_orgs_id_seq"),
        Policy::from_rules::<MemberPolicy>(&role)
            .writer(n.orgs(), ALL)
            .sequence("brocanth_org_members_id_seq"),
        Policy::from_rules::<InvitationPolicy>(&role)
            .writer(n.orgs(), ALL)
            .sequence("brocanth_org_invitations_id_seq"),
    ]
}

fn rls_schema(n: &Names) -> Schema {
    let [orgs, members, invitations] = orgs_policies(n);
    Schema::new()
        .role(n.app_user())
        .role(Role::existing(&n.login))
        .policies(orgs)
        .policies(members)
        .policies(invitations)
        .policies(
            Policy::from_rules::<ProjectPolicy>(&n.app_user())
                // The delete hook runs as the `orgs` role, in the delete's
                // transaction: the application grants it what the hook
                // does (docs/orgs.md, O19).
                .writer(n.orgs(), [Command::Select, Command::Delete])
                .sequence("projects_id_seq"),
        )
}

/// A pool as the login role, with the test's schema on its `search_path`.
async fn login_pool(url: &str, n: &Names) -> Db {
    let options = PgConnectOptions::from_str(url)
        .expect("a Postgres URL")
        .username(&n.login)
        .password("pw")
        .options([("search_path", n.schema.as_str())]);
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect_with(options)
        .await
        .expect("connect as the login role");
    Db::from_pool(pool)
}

/// The names of the projects a statement returns, as `identity`.
async fn names(db: &Db, identity: &DbIdentity, sql: &str, binds: &[Value]) -> Vec<String> {
    let sql = sql.to_string();
    let binds = binds.to_vec();
    db.transact_as(identity, async move |tx| {
        let mut query = sqlx::query_scalar::<_, String>(AssertSqlSafe(sql));
        for value in binds {
            query = match value {
                Value::Int(n) => query.bind(n),
                Value::Text(t) => query.bind(t),
                other => panic!("a bind this test does not make: {other:?}"),
            };
        }
        Ok(query.fetch_all(tx.connection()).await?)
    })
    .await
    .unwrap_or_else(|e| panic!("{e}"))
}

/// The rows a statement changes, as `identity`.
async fn changed(db: &Db, identity: &DbIdentity, sql: &str) -> Result<u64, DbError> {
    let sql = sql.to_string();
    db.transact_as(identity, async move |tx| {
        Ok(sqlx::query(AssertSqlSafe(sql))
            .execute(tx.connection())
            .await?
            .rows_affected())
    })
    .await
}

#[tokio::test]
async fn a_member_of_org_a_reaches_no_row_of_org_b_on_forced_tables() {
    let Some(url) = url() else {
        skipped();
        return;
    };
    let n = Names::unique();
    let admin = Db::connect(&DbConfig::new(&url)).await.expect("connect");
    n.teardown(&admin).await;
    let schema = rls_schema(&n);
    let sql = schema.create_sql().expect("the policies translate");
    exec(
        &admin,
        &format!(
            "CREATE ROLE {login} LOGIN PASSWORD 'pw' NOINHERIT;
             CREATE SCHEMA {s};
             SET search_path = {s};
             {SCHEMA};
             CREATE TABLE projects (id bigserial PRIMARY KEY, org_id bigint NOT NULL, name text NOT NULL);
             {sql}
             GRANT USAGE ON SCHEMA {s} TO {app}, {orgs};
             RESET search_path;",
            login = n.login,
            app = n.app_user,
            orgs = n.orgs,
            s = n.schema,
        ),
    )
    .await;
    let snapshot = schema.snapshot().expect("a snapshot");
    for table in [
        "brocanth_orgs",
        "brocanth_org_members",
        "brocanth_org_invitations",
        "projects",
    ] {
        assert!(snapshot.tables[table].force, "{table} is forced");
    }
    let me = |who: &Visitor| brocanth_rls::identity(&n.app_user(), who);
    // The identity sets only keys a policy reads.
    schema
        .check_identity(&me(&who("ada", 1)))
        .expect("every attribute is read");

    let login = login_pool(&url, &n).await;
    // The store, as the `orgs` role: the only one that writes the tables.
    let store = OrgStore::new(login.clone()).as_identity(DbIdentity::new().role(n.orgs.as_str()));
    let ada = store
        .create("ada", "Acme")
        .await
        .expect("made as the orgs role");
    let eve = store.create("eve", "Evil").await.expect("made");
    let issued = store
        .invite(&ada, "bob@example.com", "member")
        .await
        .unwrap();
    store
        .accept(&issued.token, "bob", "bob@example.com")
        .await
        .unwrap();
    store
        .invite(&ada, "carl@example.com", "member")
        .await
        .unwrap();
    store
        .invite(&eve, "mal@example.com", "member")
        .await
        .unwrap();
    let (a, b) = (ada.org.id, eve.org.id);
    exec(
        &admin,
        &format!(
            "INSERT INTO {s}.projects (org_id, name) VALUES ({a}, 'acme one'), ({a}, 'acme two'), ({b}, 'evil plan');",
            s = n.schema
        ),
    )
    .await;
    let evil: i64 = sqlx::query_scalar(AssertSqlSafe(format!(
        "SELECT id FROM {}.projects WHERE org_id = {b}",
        n.schema
    )))
    .fetch_one(admin.pool())
    .await
    .unwrap();

    // ---- The database: a statement with no WHERE, as Ada in Acme.
    let ada_in_a = me(&who("ada", a));
    assert_eq!(
        names(
            &login,
            &ada_in_a,
            "SELECT name FROM projects ORDER BY id",
            &[]
        )
        .await,
        ["acme one", "acme two"]
    );
    // One row of B, by id: none.
    assert!(names(
        &login,
        &ada_in_a,
        "SELECT name FROM projects WHERE id = $1",
        &[Value::Int(evil)]
    )
    .await
    .is_empty());
    // Writes to B touch nothing, and a new row in B is refused.
    for sql in [
        format!("UPDATE projects SET name = 'mine' WHERE id = {evil}"),
        format!("DELETE FROM projects WHERE id = {evil}"),
    ] {
        assert_eq!(
            changed(&login, &ada_in_a, &sql).await.expect(&sql),
            0,
            "{sql}"
        );
    }
    let planted = changed(
        &login,
        &ada_in_a,
        &format!("INSERT INTO projects (org_id, name) VALUES ({b}, 'planted')"),
    )
    .await
    .expect_err("WITH CHECK refuses a row of B");
    assert_eq!(planted.code(), Some("42501"), "{planted}");
    // Ada cannot move her row to B.
    let moved = changed(
        &login,
        &ada_in_a,
        &format!("UPDATE projects SET org_id = {b}"),
    )
    .await
    .expect_err("refused");
    assert_eq!(moved.code(), Some("42501"), "{moved}");
    // Her own org she writes.
    assert_eq!(
        changed(
            &login,
            &ada_in_a,
            &format!("INSERT INTO projects (org_id, name) VALUES ({a}, 'acme three')")
        )
        .await
        .unwrap(),
        1
    );

    // A subject that names B, which Ada is not a member of: a bug one
    // floor up. The membership check refuses every row of B.
    let forged = me(&who("ada", b));
    assert!(names(&login, &forged, "SELECT name FROM projects", &[])
        .await
        .is_empty());
    assert_eq!(
        changed(
            &login,
            &forged,
            &format!("DELETE FROM projects WHERE id = {evil}")
        )
        .await
        .unwrap(),
        0
    );

    // ---- The orgs tables, as a request: what docs/orgs.md O5 says.
    let orgs_seen = names(
        &login,
        &ada_in_a,
        "SELECT slug FROM brocanth_orgs ORDER BY id",
        &[],
    )
    .await;
    assert_eq!(orgs_seen, ["acme"]);
    let members = names(
        &login,
        &ada_in_a,
        "SELECT account FROM brocanth_org_members ORDER BY account",
        &[],
    )
    .await;
    assert_eq!(members, ["ada", "bob"]);
    let invited = names(
        &login,
        &ada_in_a,
        "SELECT email FROM brocanth_org_invitations ORDER BY email",
        &[],
    )
    .await;
    // Acme's, accepted or pending; not Evil's.
    assert_eq!(invited, ["bob@example.com", "carl@example.com"]);
    assert!(names(
        &login,
        &forged,
        "SELECT email FROM brocanth_org_invitations",
        &[]
    )
    .await
    .is_empty());
    // A request writes no orgs row: no grant.
    let joined = changed(
        &login,
        &ada_in_a,
        &format!(
            "INSERT INTO brocanth_org_members (org_id, account, role) VALUES ({b}, 'ada', 'owner')"
        ),
    )
    .await
    .expect_err("no INSERT for a request");
    assert_eq!(joined.code(), Some("42501"), "{joined}");

    // ---- The application: the same rule as a `condition()` and an
    // admission, run as the superuser, whom the database does not stop.
    let list = |visitor: &Visitor| {
        ProjectPolicy
            .list(visitor)
            .condition::<Project>(Dialect::Postgres)
            .expect("compiles")
    };
    // The superuser, in the test's schema: the rule's SQL as written.
    let mut cfg = DbConfig::new(&url);
    cfg.search_path = vec![n.schema.clone()];
    let owner = Db::connect(&cfg).await.expect("connect");
    let as_owner = DbIdentity::new();
    let scoped = |c: &brocanth_policy::Condition| {
        (
            format!("SELECT name FROM projects WHERE {} ORDER BY id", c.sql()),
            c.binds().to_vec(),
        )
    };
    let (sql, binds) = scoped(&list(&who("ada", a)));
    assert_eq!(
        names(&owner, &as_owner, &sql, &binds).await,
        ["acme one", "acme two", "acme three"]
    );
    let (sql, binds) = scoped(&list(&who("ada", b)));
    assert!(
        names(&owner, &as_owner, &sql, &binds).await.is_empty(),
        "forged"
    );
    // An update of B's row: the admission finds no row, so no `Verified`.
    let admission = ProjectPolicy
        .update(&who("ada", a))
        .admission::<Project>(Dialect::Postgres, evil)
        .expect("compiles");
    let (sql, binds) = (
        admission.query().sql().to_string(),
        admission.query().binds().to_vec(),
    );
    let found = owner
        .transact(async move |tx| {
            let mut query = sqlx::query(AssertSqlSafe(sql));
            for value in binds {
                query = match value {
                    Value::Int(n) => query.bind(n),
                    Value::Text(t) => query.bind(t),
                    other => panic!("{other:?}"),
                };
            }
            Ok(query.fetch_all(tx.connection()).await?.len())
        })
        .await
        .unwrap();
    assert_eq!(found, 0);
    assert!(admission.resolve(found).is_err(), "denied");

    owner.close().await;
    login.close().await;
    n.teardown(&admin).await;
    admin.close().await;
}

/// The application's delete hook, as the generated `on_delete` writes it:
/// its rows of the org, in the delete's transaction, as the `orgs` role.
fn drop_projects<'t>(tx: &'t mut Tx<'static>, org: &'t brocanth_orgs::Org) -> HookFuture<'t> {
    Box::pin(async move {
        sqlx::query("DELETE FROM projects WHERE org_id = $1")
            .bind(org.id)
            .execute(tx.connection())
            .await
            .map(drop)
            .map_err(|e| e.to_string())
    })
}

#[tokio::test]
async fn a_member_of_org_a_cannot_delete_rename_or_transfer_org_b() {
    let Some(url) = url() else {
        skipped();
        return;
    };
    let n = Names::unique();
    let admin = Db::connect(&DbConfig::new(&url)).await.expect("connect");
    n.teardown(&admin).await;
    let schema = rls_schema(&n);
    let sql = schema.create_sql().expect("the policies translate");
    exec(
        &admin,
        &format!(
            "CREATE ROLE {login} LOGIN PASSWORD 'pw' NOINHERIT;
             CREATE SCHEMA {s};
             SET search_path = {s};
             {SCHEMA};
             CREATE TABLE projects (id bigserial PRIMARY KEY, org_id bigint NOT NULL, name text NOT NULL);
             {sql}
             GRANT USAGE ON SCHEMA {s} TO {app}, {orgs};
             RESET search_path;",
            login = n.login,
            app = n.app_user,
            orgs = n.orgs,
            s = n.schema,
        ),
    )
    .await;
    let login = login_pool(&url, &n).await;
    let store = OrgStore::new(login.clone())
        .as_identity(DbIdentity::new().role(n.orgs.as_str()))
        .on_delete(std::sync::Arc::new(drop_projects));
    let ada = store.create("ada", "Acme").await.unwrap();
    let eve = store.create("eve", "Evil").await.unwrap();
    let issued = store
        .invite(&eve, "mal@example.com", "member")
        .await
        .unwrap();
    store
        .accept(&issued.token, "mal", "mal@example.com")
        .await
        .unwrap();
    let (a, b) = (ada.org.id, eve.org.id);
    exec(
        &admin,
        &format!(
            "INSERT INTO {s}.projects (org_id, name) VALUES ({a}, 'acme one'), ({b}, 'evil plan');",
            s = n.schema
        ),
    )
    .await;

    // ---- The database: Ada, as a request in Acme, and as a forged subject
    // in Evil, writes no orgs row of B. A request has no grant to write
    // the orgs tables at all.
    let me = |account: &str, org: i64| {
        brocanth_rls::identity(
            &n.app_user(),
            &Visitor {
                account: Some(account.to_string()),
                org: Some(org),
            },
        )
    };
    for identity in [me("ada", a), me("ada", b)] {
        for sql in [
            format!("UPDATE brocanth_orgs SET name = 'mine' WHERE id = {b}"),
            format!("DELETE FROM brocanth_orgs WHERE id = {b}"),
            format!("UPDATE brocanth_org_members SET role = 'admin' WHERE org_id = {b}"),
            format!(
                "INSERT INTO brocanth_org_members (org_id, account, role) VALUES ({b}, 'ada', 'owner')"
            ),
            format!("DELETE FROM brocanth_org_members WHERE org_id = {b}"),
        ] {
            let e = changed(&login, &identity, &sql)
                .await
                .expect_err("no grant");
            assert_eq!(e.code(), Some("42501"), "{sql}: {e}");
        }
    }

    // ---- The store, as the `orgs` role: a member built with B's org and
    // Ada's account (a bug one floor up) is no member of B.
    let forged = brocanth_orgs::Member {
        org: eve.org.clone(),
        ..ada.clone()
    };
    assert!(matches!(
        store.rename(&forged, "Mine").await,
        Err(OrgError::NotFound)
    ));
    assert!(matches!(
        store.transfer(&forged, "mal").await,
        Err(OrgError::NotFound)
    ));
    assert!(matches!(
        store.delete(&forged, "evil").await,
        Err(OrgError::NotFound)
    ));
    let still = store.membership("evil", "eve").await.unwrap().unwrap();
    assert_eq!(
        (still.org.name.as_str(), still.role.as_str()),
        ("Evil", "owner")
    );
    assert_eq!(
        store.membership("evil", "mal").await.unwrap().unwrap().role,
        "member"
    );

    // ---- Eve's own delete, on forced tables: the hook deletes Evil's
    // projects as the `orgs` role, and Acme's row stays.
    store.rename(&eve, "Evil Inc").await.expect("renamed");
    store.transfer(&eve, "mal").await.expect("given");
    let mal = store.membership("evil", "mal").await.unwrap().unwrap();
    store.delete(&mal, "evil").await.expect("deleted");
    let left: Vec<String> = sqlx::query_scalar(AssertSqlSafe(format!(
        "SELECT name FROM {}.projects",
        n.schema
    )))
    .fetch_all(admin.pool())
    .await
    .unwrap();
    assert_eq!(left, ["acme one"]);
    assert_eq!(store.membership("evil", "eve").await.unwrap(), None);
    assert!(store.membership("acme", "ada").await.unwrap().is_some());

    login.close().await;
    n.teardown(&admin).await;
    admin.close().await;
}
