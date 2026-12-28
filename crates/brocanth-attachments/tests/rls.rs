//! The attachments under row-level security, on a real Postgres
//! (`docs/attachments.md` A16 to A20).
//!
//! The tables are forced, as `rls make` writes them in a project with
//! `policy` and `rls`: `posts` by its `#[db]` policy, `brocanth_files` as
//! the `storage-index` module writes it, and `brocanth_attachments` as the
//! `attachments` module writes it (`Policy::writers_only`). The record is
//! checked as the request (`app_user`); the rows are written as the files
//! index's writer. The pool connects as a login role that is neither the
//! owner of a table nor a superuser.
//!
//! ```sh
//! BROCANTH_TEST_DATABASE_URL=postgres://postgres:pg@localhost:55510/postgres \
//!   cargo test -p brocanth-attachments --test rls
//! ```
//!
//! The URL's user must be a superuser: the test creates roles. Without a
//! URL, each test says `!! SKIPPED` on stderr and passes.
#![allow(missing_docs)]

use std::str::FromStr as _;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use brocanth_attachments::policy::{Dialect, Policy as _, Pred, Verified};
use brocanth_attachments::{AttachError, Attachments, One, Source};
use brocanth_db::sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use brocanth_db::sqlx::{self, AssertSqlSafe};
use brocanth_db::{Db, DbConfig, DbError, DbIdentity};
use brocanth_rls::{Command, Policy, Role, RulePolicies, Schema, SqlExpr};
use brocanth_storage::index::FileIndex;
use brocanth_storage::{LocalDisk, ObjectKey, Storage};

/// The subject: the account of the request.
#[derive(Clone, Debug, Default, brocanth_policy::Subject)]
pub struct Visitor {
    /// The signed-in account, as text.
    #[attr]
    pub account: Option<String>,
}

brocanth_policy::policy! {
    pub entity Post in "posts" {
        #[key] id: i64,
        author: String,
    }

    pub entity FileRecord in "brocanth_files" {
        #[key] id: i64,
        owner: String,
    }

    /// An author reads and changes their own posts.
    #[db]
    pub policy PostPolicy(who: &Visitor) for Post {
        list: author == who.account else deny,
        create: never,
        update: author == who.account else deny,
        delete: never,
    }

    /// An account reads its own files; no request writes a row.
    #[db]
    pub policy FilePolicy(who: &Visitor) for FileRecord {
        list: owner == who.account else deny,
        create: never,
    }
}

const COVER: One<Post> = One::new("cover");

const ALL: [Command; 4] = [
    Command::Select,
    Command::Insert,
    Command::Update,
    Command::Delete,
];

fn url() -> Option<String> {
    std::env::var("BROCANTH_TEST_DATABASE_URL")
        .ok()
        .filter(|u| !u.trim().is_empty())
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
    writer: String,
    login: String,
}

impl Names {
    fn unique() -> Names {
        static N: AtomicU32 = AtomicU32::new(0);
        let prefix = format!(
            "att_rls_{}_{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        );
        Names {
            schema: prefix.clone(),
            app_user: format!("{prefix}_app"),
            writer: format!("{prefix}_index"),
            login: format!("{prefix}_login"),
        }
    }

    fn app_user(&self) -> Role {
        Role::new(&self.app_user).member(&self.login)
    }

    /// The files index's writer, as the generated `storage_index::writer()`.
    fn writer(&self) -> Role {
        Role::new(&self.writer).member(&self.login)
    }

    /// The schema of a project with `policy`, `rls`, `storage-index` and
    /// `attachments`: one `.policies(…)` line per module, and the writer
    /// shared by the two file tables.
    fn schema(&self) -> Schema {
        let role = self.app_user();
        let files: RulePolicies = Policy::from_rules::<FilePolicy>(&role)
            .manual(Command::Delete, SqlExpr::never())
            .manual(Command::Update, SqlExpr::never())
            .writer(self.writer(), ALL)
            .sequence("brocanth_files_id_seq");
        let attachments = Policy::writers_only("brocanth_attachments", &role)
            .writer(self.writer(), ALL)
            .sequence("brocanth_attachments_id_seq");
        Schema::new()
            .role(role.clone())
            .role(Role::existing(&self.login))
            .policies(Policy::from_rules::<PostPolicy>(&role))
            .policies(files)
            .policies(attachments)
    }

    fn me(&self, account: &str) -> DbIdentity {
        brocanth_rls::identity(
            &self.app_user(),
            &Visitor {
                account: Some(account.to_string()),
            },
        )
    }

    async fn teardown(&self, admin: &Db) {
        let mut sql = format!("DROP SCHEMA IF EXISTS {} CASCADE;", self.schema);
        for role in [&self.app_user, &self.writer, &self.login] {
            sql.push_str(&format!(
                "DO $$ BEGIN IF EXISTS (SELECT FROM pg_roles WHERE rolname = '{role}') THEN
                     EXECUTE 'DROP OWNED BY {role} CASCADE'; EXECUTE 'DROP ROLE {role}';
                 END IF; END $$;"
            ));
        }
        exec(admin, &sql).await;
    }
}

/// The tables, the roles and the policies, as the superuser; then the
/// attachments over a pool of the login role.
struct Scratch {
    n: Names,
    admin: Db,
    login: Db,
    attachments: Attachments,
    store: Arc<dyn Storage>,
    _dir: tempfile::TempDir,
}

impl Scratch {
    async fn new(url: &str) -> Scratch {
        let n = Names::unique();
        let admin = Db::connect(&DbConfig::new(url)).await.expect("connect");
        n.teardown(&admin).await;
        let schema = n.schema();
        let snapshot = schema.snapshot().expect("a snapshot");
        for table in ["posts", "brocanth_files", "brocanth_attachments"] {
            assert!(snapshot.tables[table].force, "{table} is forced");
        }
        let policies = schema.create_sql().expect("the policies translate");
        let mut tables = String::new();
        for statement in brocanth_storage::index::SCHEMA
            .iter()
            .chain(brocanth_attachments::SCHEMA)
        {
            tables.push_str(statement);
            tables.push_str(";\n");
        }
        exec(
            &admin,
            &format!(
                "CREATE ROLE {login} LOGIN PASSWORD 'pw' NOINHERIT;
                 CREATE SCHEMA {s};
                 SET search_path = {s};
                 {tables}
                 CREATE TABLE posts (id bigint PRIMARY KEY, author text NOT NULL);
                 INSERT INTO posts VALUES (1, 'ada'), (2, 'bob');
                 {policies}
                 GRANT USAGE ON SCHEMA {s} TO {login}, {app}, {writer};
                 RESET search_path;",
                login = n.login,
                app = n.app_user,
                writer = n.writer,
                s = n.schema,
            ),
        )
        .await;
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
        let login = Db::from_pool(pool);
        let dir = tempfile::tempdir().expect("a directory");
        let index =
            FileIndex::new(login.clone()).as_writer(DbIdentity::new().role(n.writer.clone()));
        index.set_sweep_after(Duration::from_secs(3600));
        let raw: Arc<dyn Storage> = Arc::new(LocalDisk::open(dir.path()).expect("a disk"));
        let store = index.wrap("default", raw, None);
        let attachments = Attachments::new(login.clone(), index);
        attachments
            .probe()
            .await
            .expect("the writer reads the table");
        Scratch {
            n,
            admin,
            login,
            attachments,
            store,
            _dir: dir,
        }
    }

    /// The attachments as `account`'s request.
    fn as_(&self, account: &str) -> Attachments {
        self.attachments.as_request(self.n.me(account))
    }

    /// The update witness of post `id` for `account`, from the policy's
    /// own rule, asked as the request.
    async fn may_edit(&self, id: i64, account: &str) -> Result<Verified<Post>, AttachError> {
        let who = Visitor {
            account: Some(account.to_string()),
        };
        self.as_(account)
            .admit::<Post>(&PostPolicy.update(&who), id)
            .await
    }

    fn read_rule(&self, account: &str) -> brocanth_attachments::policy::Condition {
        let who = Visitor {
            account: Some(account.to_string()),
        };
        PostPolicy
            .list(&who)
            .condition::<Post>(Dialect::Postgres)
            .expect("compiles")
    }

    /// `claimed_at IS NOT NULL` of a file, read around the policies.
    async fn claimed(&self, key: &ObjectKey) -> Option<bool> {
        sqlx::query_scalar::<_, bool>(AssertSqlSafe(format!(
            "SELECT claimed_at IS NOT NULL FROM {}.brocanth_files WHERE address = $1",
            self.n.schema
        )))
        .bind(key.as_bytes().as_slice())
        .fetch_optional(self.admin.pool())
        .await
        .expect("read")
    }

    /// The rows a statement changes, as `account`'s request.
    async fn as_request(&self, account: &str, sql: &str) -> Result<u64, DbError> {
        let sql = sql.to_string();
        self.login
            .transact_as(&self.n.me(account), async move |tx| {
                Ok(sqlx::query(AssertSqlSafe(sql))
                    .execute(tx.connection())
                    .await?
                    .rows_affected())
            })
            .await
    }

    async fn drop(self) {
        self.login.close().await;
        self.n.teardown(&self.admin).await;
    }
}

fn upload(name: &str, bytes: &[u8], owner: &str) -> Source {
    Source::upload(bytes.to_vec(), name, "application/octet-stream").owned_by(owner)
}

#[tokio::test]
async fn attach_replace_detach_and_the_sweep_work_under_forced_tables() {
    let Some(url) = url() else {
        skipped();
        return;
    };
    let s = Scratch::new(&url).await;
    let ada = s.as_("ada");
    let first = ada
        .attach(
            &COVER,
            s.may_edit(1, "ada").await.unwrap(),
            upload("a.bin", b"first", "ada"),
        )
        .await
        .expect("attached");
    assert_eq!(s.claimed(&first.key).await, Some(true));

    // A `One` field replaces: the old file is released, not deleted.
    let second = ada
        .attach(
            &COVER,
            s.may_edit(1, "ada").await.unwrap(),
            upload("b.bin", b"second", "ada"),
        )
        .await
        .expect("replaced");
    assert_eq!(s.claimed(&first.key).await, Some(false));
    assert!(s.store.exists(&first.key).await.unwrap());
    let read = ada.one(&COVER, 1i64, &s.read_rule("ada")).await.unwrap();
    assert_eq!(read.map(|f| f.id), Some(second.id));

    // A file another account uploaded: the request role cannot see its
    // row, and the writer still reads the join.
    let shared = ada
        .attach(
            &COVER,
            s.may_edit(1, "ada").await.unwrap(),
            upload("c.bin", b"third", "carol"),
        )
        .await
        .expect("a file of another owner");
    assert_eq!(shared.label(), "c.bin");
    assert_eq!(
        ada.one(&COVER, 1i64, &s.read_rule("ada"))
            .await
            .unwrap()
            .map(|f| f.id),
        Some(shared.id)
    );

    assert!(ada
        .detach(&COVER, s.may_edit(1, "ada").await.unwrap(), shared.id)
        .await
        .unwrap());
    assert_eq!(s.claimed(&shared.key).await, Some(false));
    assert!(ada
        .one(&COVER, 1i64, &s.read_rule("ada"))
        .await
        .unwrap()
        .is_none());

    // The sweep, as the writer, purges the released files once their last
    // put is past `sweep_after`; the request never deleted a byte.
    exec(
        &s.admin,
        &format!(
            "UPDATE {}.brocanth_files SET put_at = now() - interval '2 hours'",
            s.n.schema
        ),
    )
    .await;
    let report = s
        .attachments
        .index()
        .sweep("default", true)
        .await
        .expect("the sweep");
    assert_eq!(report.deleted, 3, "{report:?}");
    for key in [first.key, second.key, shared.key] {
        assert!(!s.store.exists(&key).await.unwrap());
        assert_eq!(s.claimed(&key).await, None);
    }
    s.drop().await;
}

#[tokio::test]
async fn a_request_the_record_refuses_cannot_attach_read_or_detach() {
    let Some(url) = url() else {
        skipped();
        return;
    };
    let s = Scratch::new(&url).await;
    let held = s
        .as_("ada")
        .attach(
            &COVER,
            s.may_edit(1, "ada").await.unwrap(),
            upload("a.bin", b"ada's", "ada"),
        )
        .await
        .expect("attached");

    // Bob gets no witness for ada's post.
    assert!(matches!(
        s.may_edit(1, "bob").await,
        Err(AttachError::Denied)
    ));
    let bob = s.as_("bob");
    // Bob's read rule refuses the post.
    assert!(matches!(
        bob.one(&COVER, 1i64, &s.read_rule("bob")).await,
        Err(AttachError::Denied)
    ));
    // A rule that admits every post, as a bug in the application would
    // write it: the database's own policies still refuse bob. The read...
    let every = Pred::<PostColumn>::Always
        .condition::<Post>(Dialect::Postgres)
        .unwrap();
    assert!(matches!(
        bob.one(&COVER, 1i64, &every).await,
        Err(AttachError::Denied)
    ));
    // ...and the admission: as bob, post 1 is not there; as the login
    // role, which has no grant on posts, the database refuses.
    let Err(forged) = bob.admit::<Post>(&Pred::Always, 1i64).await else {
        panic!("as bob, post 1 is not there");
    };
    assert!(matches!(forged, AttachError::Denied), "{forged:?}");
    let Err(forged) = s.attachments.admit::<Post>(&Pred::Always, 1i64).await else {
        panic!("the login role has no grant on posts");
    };
    assert!(
        forged.to_string().contains("permission denied"),
        "{forged:?}"
    );

    // The attach and the detach: a witness asked as ada and spent as bob.
    // The check inside the write runs as bob, and finds no row.
    let witness = s.may_edit(1, "ada").await.unwrap();
    let refused = bob
        .attach(&COVER, witness, upload("b.bin", b"bob's", "bob"))
        .await;
    assert!(matches!(refused, Err(AttachError::Denied)), "{refused:?}");
    let witness = s.may_edit(1, "ada").await.unwrap();
    let refused = bob.detach(&COVER, witness, held.id).await;
    assert!(matches!(refused, Err(AttachError::Denied)), "{refused:?}");
    // Ada's file is still hers.
    assert_eq!(s.claimed(&held.key).await, Some(true));
    let read = s
        .as_("ada")
        .one(&COVER, 1i64, &s.read_rule("ada"))
        .await
        .unwrap();
    assert_eq!(read.map(|f| f.id), Some(held.id));
    s.drop().await;
}

#[tokio::test]
async fn the_request_role_writes_no_file_row_and_no_attachment() {
    let Some(url) = url() else {
        skipped();
        return;
    };
    let s = Scratch::new(&url).await;
    let held = s
        .as_("ada")
        .attach(
            &COVER,
            s.may_edit(1, "ada").await.unwrap(),
            upload("a.bin", b"ada's", "ada"),
        )
        .await
        .expect("attached");

    // Its own file: readable, and no request changes or deletes the row.
    assert_eq!(
        s.as_request("ada", "SELECT 1 FROM brocanth_files")
            .await
            .unwrap(),
        1
    );
    for sql in [
        "UPDATE brocanth_files SET claimed_at = NULL",
        "DELETE FROM brocanth_files",
    ] {
        assert_eq!(s.as_request("ada", sql).await.unwrap(), 0, "{sql}");
    }
    assert_eq!(s.claimed(&held.key).await, Some(true));
    let insert = s
        .as_request(
            "ada",
            "INSERT INTO brocanth_files (store, address, size, content_type) \
             VALUES ('default', decode(repeat('ab', 32), 'hex'), 1, 'text/plain')",
        )
        .await;
    assert!(denied(&insert), "{insert:?}");

    // The attachments table: no grant at all.
    for sql in [
        "SELECT 1 FROM brocanth_attachments",
        "DELETE FROM brocanth_attachments",
        "UPDATE brocanth_attachments SET position = 1",
    ] {
        let result = s.as_request("ada", sql).await;
        assert!(denied(&result), "{sql}: {result:?}");
    }
    let id: i64 = sqlx::query_scalar(AssertSqlSafe(format!(
        "SELECT id FROM {}.brocanth_files LIMIT 1",
        s.n.schema
    )))
    .fetch_one(s.admin.pool())
    .await
    .unwrap();
    let insert = s
        .as_request(
            "ada",
            &format!(
                "INSERT INTO brocanth_attachments (record_type, record_id, name, position, store, address) \
                 SELECT 'posts', '2', 'cover', 0, store, address FROM brocanth_files WHERE id = {id}"
            ),
        )
        .await;
    assert!(denied(&insert), "{insert:?}");
    s.drop().await;
}

/// `permission denied` from Postgres.
fn denied(result: &Result<u64, DbError>) -> bool {
    matches!(result, Err(e) if e.to_string().contains("permission denied"))
}
