//! The files index with its policy, under row-level security, behind the
//! upload route and in the Files tab, on a real Postgres
//! (`docs/object-storage.md` §10.6).
//!
//! The policy below is the one the `storage-index` module writes into a
//! project with `policy` and `rls`: an account sees and deletes its own
//! files, staff see and delete every file, a row with no owner is staff
//! only, and no request writes a row. Only the `storage_index` role, which
//! the index runs as, inserts, reads and deletes any row
//! (`RulePolicies::writer`, D45).
//!
//! ```sh
//! BROCANTH_TEST_DATABASE_URL=postgres://brocanth:brocanth@localhost:5432/brocanth \
//!   cargo test -p brocanth-storage --features admin,routes --test files_index
//! ```
//!
//! The URL's user must be a superuser: the RLS test creates roles. Without
//! a URL, each test says `!! SKIPPED` on stderr and passes.
#![cfg(all(feature = "admin", feature = "routes"))]
#![allow(missing_docs)]

use std::str::FromStr as _;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use brocanth::plugin_hooks::{Request, RequestState};
use brocanth_admin::form::Submission;
use brocanth_admin::panel::remote::{Grants, Loopback};
use brocanth_admin::policy::{policy_fn, Principal};
use brocanth_admin::{Admin, AdminConfig, Fixture};
use brocanth_db::sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use brocanth_db::sqlx::{self, AssertSqlSafe};
use brocanth_db::{Db, DbConfig, DbIdentity};
use brocanth_policy::{Dialect, Policy as _};
use brocanth_rls::{Command, Policy, Role, RulePolicies, Schema, SqlExpr};
use brocanth_storage::admin::{
    FileRule, FileView, FilesAnswer, FilesCall, FilesData, FilesPanel, FilesSource, Preview,
};
use brocanth_storage::index::{FileIndex, FileRow, FilesPage, FilesQuery, Indexed, SCHEMA};
use brocanth_storage::routes::{
    FileRoutes, GuardFuture, RoutesConfig, UploadGuard, UploaderFuture,
};
use brocanth_storage::{
    CachedVariant, FileTokenKey, FileTokens, LocalDisk, ObjectInfo, ObjectKey, Storage,
    VariantFormat, VariantSpec,
};

/// The subject: the two attributes the files policy reads.
#[derive(Clone, Debug, Default, brocanth_policy::Subject)]
pub struct Visitor {
    /// The signed-in account, as text.
    #[attr]
    pub account: Option<String>,
    /// Staff.
    #[attr]
    pub admin: bool,
}

brocanth_policy::policy! {
    pub entity FileRecord in "brocanth_files" {
        #[key] id: i64,
        store: String,
        owner: String,
        content_type: String,
        backfilled: bool,
    }

    #[db]
    pub policy FilePolicy(who: &Visitor) for FileRecord {
        list {
            who.admin => always,
            owner == who.account else deny,
        }
        create: never,
        #[app_only("only the storage_index role deletes a row, after the tab checked this rule")]
        delete {
            who.admin => always,
            owner == who.account.clone() else deny,
        }
        #[app_only("only the storage_index role changes a row, after the tab checked this rule")]
        update {
            who.admin => always,
        }
        db {
            subjects: [
                Visitor::default(),
                Visitor { account: Some("1".to_string()), ..Visitor::default() },
                Visitor { admin: true, ..Visitor::default() },
            ],
        }
    }
}

/// The database policies the module's `db_policies` writes: the request
/// role reads through the rule and deletes and changes nothing, the writer
/// runs its four commands on any row.
fn db_policies(role: &Role, writer: Role) -> RulePolicies {
    Policy::from_rules::<FilePolicy>(role)
        .manual(Command::Delete, SqlExpr::never())
        .manual(Command::Update, SqlExpr::never())
        .writer(
            writer,
            [
                Command::Select,
                Command::Insert,
                Command::Update,
                Command::Delete,
            ],
        )
        .sequence("brocanth_files_id_seq")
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
    member: String,
    writer: String,
    login: String,
}

impl Names {
    fn unique() -> Names {
        static N: AtomicU32 = AtomicU32::new(0);
        let prefix = format!(
            "files_rls_{}_{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        );
        Names {
            schema: prefix.clone(),
            member: format!("{prefix}_member"),
            writer: format!("{prefix}_writer"),
            login: format!("{prefix}_login"),
        }
    }

    fn role(&self) -> Role {
        Role::new(&self.member).member(&self.login)
    }

    fn writer(&self) -> Role {
        Role::new(&self.writer).member(&self.login)
    }

    async fn teardown(&self, admin: &Db) {
        let mut sql = format!("DROP SCHEMA IF EXISTS {} CASCADE;", self.schema);
        for role in [&self.member, &self.writer, &self.login] {
            sql.push_str(&format!(
                "DO $$ BEGIN IF EXISTS (SELECT FROM pg_roles WHERE rolname = '{role}') THEN
                     EXECUTE 'DROP OWNED BY {role} CASCADE'; EXECUTE 'DROP ROLE {role}';
                 END IF; END $$;"
            ));
        }
        exec(admin, &sql).await;
    }
}

fn reader(n: &Names, who: &Visitor) -> DbIdentity {
    brocanth_rls::identity(&n.role(), who)
}

fn ada() -> Visitor {
    Visitor {
        account: Some("ada".into()),
        ..Visitor::default()
    }
}

fn staff() -> Visitor {
    Visitor {
        admin: true,
        ..Visitor::default()
    }
}

/// A file's metadata, as a store answers it.
fn meta(n: u32) -> brocanth_storage::ObjectMeta {
    brocanth_storage::ObjectMeta {
        key: ObjectKey::of(format!("file {n}").as_bytes()),
        size: u64::from(n),
        content_type: brocanth_storage::ContentType::octet_stream(),
        filename: brocanth_storage::Filename::sanitise(&format!("f{n}.bin")),
    }
}

fn everything() -> FilesQuery {
    FilesQuery {
        limit: 100,
        ..FilesQuery::default()
    }
}

#[tokio::test]
async fn each_account_reads_its_own_rows_and_only_the_writer_writes_on_a_forced_table() {
    let Some(url) = url() else {
        skipped();
        return;
    };
    let n = Names::unique();
    let admin = Db::connect(&DbConfig::new(&url)).await.expect("connect");
    n.teardown(&admin).await;
    let schema = Schema::new()
        .role(n.role())
        .role(Role::existing(&n.login))
        .policies(db_policies(&n.role(), n.writer()));
    let sql = schema.create_sql().expect("the policy translates");
    exec(
        &admin,
        &format!(
            "CREATE ROLE {login} LOGIN PASSWORD 'pw' NOINHERIT;
             CREATE SCHEMA {s};
             SET search_path = {s};
             {table};
             {sql}
             GRANT USAGE ON SCHEMA {s} TO {member}, {writer};
             RESET search_path;",
            login = n.login,
            member = n.member,
            writer = n.writer,
            s = n.schema,
            table = SCHEMA.join(";\n"),
        ),
    )
    .await;
    let snapshot = schema.snapshot().expect("a snapshot");
    let table = &snapshot.tables["brocanth_files"];
    assert!(table.force);
    let grants =
        |role: &str| -> Vec<String> { table.grants[role].iter().map(|p| p.to_string()).collect() };
    assert_eq!(grants(&n.writer), ["SELECT", "INSERT", "UPDATE", "DELETE"]);
    assert!(!grants(&n.member).contains(&"INSERT".to_string()));

    let options = PgConnectOptions::from_str(&url)
        .expect("a Postgres URL")
        .username(&n.login)
        .password("pw")
        .options([("search_path", n.schema.as_str())]);
    let login = Db::from_pool(
        PgPoolOptions::new()
            .max_connections(2)
            .connect_with(options)
            .await
            .expect("connect as the login role"),
    );
    let writer = DbIdentity::new().role(n.writer.as_str());
    let index = FileIndex::new(login.clone()).as_writer(writer.clone());
    for (i, owner) in [
        (1, Some("ada")),
        (2, Some("ada")),
        (3, Some("bob")),
        (4, None),
    ] {
        assert!(index
            .record("default", &meta(i), owner, false)
            .await
            .unwrap());
    }
    // The writer reads every row: the reconcile needs it.
    assert_eq!(
        index
            .addresses("default", meta(4).key.as_bytes()[0])
            .await
            .unwrap()
            .len(),
        1
    );
    let sizes = |page: FilesPage| page.rows.iter().map(|r| r.size).collect::<Vec<_>>();
    let as_ = |who: Visitor| {
        let index = index.clone();
        let me = reader(&n, &who);
        async move {
            sizes(
                index
                    .page("default", &everything(), None, Some(&me))
                    .await
                    .unwrap(),
            )
        }
    };
    assert_eq!(as_(ada()).await, [2, 1], "an account reads its own rows");
    assert_eq!(as_(staff()).await, [4, 3, 2, 1], "staff read every row");
    assert!(
        as_(Visitor::default()).await.is_empty(),
        "a NULL owner is staff only"
    );

    // A request role writes nothing: no `INSERT` grant, and `DELETE`
    // reaches no row.
    let me = reader(&n, &ada());
    let inserted = login
        .transact_as(&me, async |tx| {
            sqlx::query(
                "INSERT INTO brocanth_files (store, address, size, content_type, owner) \
                 VALUES ('default', $1, 1, 'text/plain', 'ada')",
            )
            .bind(vec![9_u8; 32])
            .execute(tx.connection())
            .await
            .map_err(brocanth_db::DbError::from)
        })
        .await
        .expect_err("a request may not insert");
    assert_eq!(inserted.code(), Some("42501"), "{inserted}");
    let deleted = login
        .transact_as(&me, async |tx| {
            Ok(sqlx::query("DELETE FROM brocanth_files")
                .execute(tx.connection())
                .await?
                .rows_affected())
        })
        .await
        .unwrap_or(0);
    assert_eq!(deleted, 0);
    let updated = login
        .transact_as(&me, async |tx| {
            Ok(sqlx::query("UPDATE brocanth_files SET owner = 'ada'")
                .execute(tx.connection())
                .await?
                .rows_affected())
        })
        .await
        .unwrap_or(0);
    assert_eq!(updated, 0, "a request changes no row");
    assert_eq!(as_(staff()).await.len(), 4);

    // The tab's data side, as Ada and as staff: the rule in the `WHERE`,
    // the identity one floor down.
    let dir = tempfile::tempdir().unwrap();
    let store: Arc<dyn Storage> = Arc::new(Indexed::new(
        LocalDisk::open(dir.path()).unwrap(),
        "default",
        index.clone(),
    ));
    let role = n.role();
    let source = FilesSource::new("default", store, index.clone(), tokens(b"t"))
        .policy(scope)
        .identity(move |p: &Principal<'_>| brocanth_rls::identity(&role, &visitor_of(p)));
    let ada_who = Who::new(ada(), &["files.edit"]);
    let page = source
        .page(&Principal::new(&ada_who), everything())
        .await
        .unwrap();
    assert_eq!(sizes(page), [2, 1]);
    let bob_row = index
        .page("default", &everything(), None, Some(&writer))
        .await
        .unwrap()
        .rows[1]
        .id;
    assert!(source
        .file(&Principal::new(&ada_who), bob_row)
        .await
        .unwrap()
        .is_none());
    assert!(source
        .delete(&Principal::new(&ada_who), bob_row)
        .await
        .is_err());
    let staff_who = Who::new(staff(), &["files.edit"]);
    // Ada may not give Bob's file to herself; staff may (D69).
    assert!(source
        .set_owner(&Principal::new(&ada_who), bob_row, Some("ada".into()))
        .await
        .is_err());
    source
        .set_owner(&Principal::new(&staff_who), bob_row, Some("ada".into()))
        .await
        .unwrap();
    assert_eq!(as_(ada()).await, [3, 2, 1], "the file is Ada's now");
    source
        .set_owner(&Principal::new(&staff_who), bob_row, Some(" ".into()))
        .await
        .unwrap();
    assert_eq!(as_(ada()).await, [2, 1], "an empty owner is nobody");
    // The writer deletes the row: the object was never stored here.
    source
        .delete(&Principal::new(&staff_who), bob_row)
        .await
        .unwrap();
    assert_eq!(as_(staff()).await, [4, 2, 1]);

    // With the sweep on, the writer moves the last put, claims and
    // sweeps under row-level security: `UPDATE` and `FOR UPDATE` need
    // its fourth command.
    index.set_sweep_after(std::time::Duration::from_secs(3600));
    let disk = Arc::new(LocalDisk::open(dir.path()).unwrap());
    let swept = index.wrap("default", disk, None);
    let kept = swept
        .put(b"kept", &brocanth_storage::ObjectInfo::new())
        .await
        .unwrap();
    let gone = swept
        .put(b"gone", &brocanth_storage::ObjectInfo::new())
        .await
        .unwrap();
    assert!(!index
        .record("default", &swept.meta(&kept).await.unwrap(), None, false)
        .await
        .unwrap());
    assert!(index.claim("default", &kept).await.unwrap());
    exec(
        &admin,
        &format!(
            "UPDATE {}.brocanth_files SET put_at = now() - interval '2 hours'",
            n.schema
        ),
    )
    .await;
    // Every unclaimed row goes: the three recorded above, which never had
    // an object here, and `gone`. Only the claimed one stays.
    let report = index.sweep("default", true).await.unwrap();
    assert_eq!(report.deleted, 4, "{report}");
    assert_eq!(as_(staff()).await.len(), 1);
    assert!(swept.exists(&kept).await.unwrap());
    assert!(!swept.exists(&gone).await.unwrap());

    login.close().await;
    n.teardown(&admin).await;
    admin.close().await;
}

/// Who calls the tab in a test: the RBAC grants and the policy's subject.
struct Who {
    grants: Grants,
    visitor: Visitor,
}

impl Who {
    fn new(visitor: Visitor, permissions: &[&str]) -> Who {
        Who {
            grants: Grants {
                superuser: false,
                permissions: permissions.iter().map(|p| p.to_string()).collect(),
            },
            visitor,
        }
    }
}

fn visitor_of(p: &Principal<'_>) -> Visitor {
    p.downcast::<Who>()
        .map(|who| who.visitor.clone())
        .unwrap_or_default()
}

/// The project's scope function: `FilePolicy`, compiled for the call.
fn scope(p: &Principal<'_>, rule: FileRule) -> Result<Option<brocanth_policy::Condition>, String> {
    let who = visitor_of(p);
    let pred = match rule {
        FileRule::List => FilePolicy.list(&who),
        FileRule::View => FilePolicy.view(&who),
        FileRule::Delete => FilePolicy.delete(&who),
        FileRule::Update => FilePolicy.update(&who),
    };
    pred.condition::<FileRecord>(Dialect::Postgres)
        .map(Some)
        .map_err(|e| e.to_string())
}

/// `html` with the value of each `token=` cut out.
///
/// A preview token carries its expiry, in seconds from the render. Two
/// renders a second apart differ there and nowhere else, and on a loaded
/// machine the local and the wire render of one page are often seconds
/// apart. Each token still has to be there.
fn without_tokens(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(at) = rest.find("token=") {
        let (head, tail) = rest.split_at(at + "token=".len());
        out.push_str(head);
        out.push('…');
        let end = tail.find(['&', '"']).unwrap_or(tail.len());
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

fn tokens(secret: &[u8]) -> FileTokens {
    FileTokens::new(FileTokenKey::from_secret(secret))
}

/// A schema of the test's own, as the login superuser: no row-level
/// security, so the policy alone narrows the page.
async fn plain_index(url: &str) -> (Db, Db, String) {
    static N: AtomicU32 = AtomicU32::new(0);
    let schema = format!(
        "files_tab_{}_{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    );
    let admin = Db::connect(&DbConfig::new(url)).await.expect("connect");
    exec(
        &admin,
        &format!("DROP SCHEMA IF EXISTS {schema} CASCADE; CREATE SCHEMA {schema};"),
    )
    .await;
    let options = PgConnectOptions::from_str(url)
        .expect("a Postgres URL")
        .options([("search_path", schema.as_str())]);
    let db = Db::from_pool(
        PgPoolOptions::new()
            .max_connections(4)
            .connect_with(options)
            .await
            .unwrap(),
    );
    (admin, db, schema)
}

const PNG: &[u8] = b"\x89PNG\r\n\x1a\nthe files tab";

#[tokio::test]
async fn the_files_tab_is_the_same_over_the_wire_and_its_data_side_holds_the_rule() {
    for call in [
        FilesCall::Page(FilesQuery {
            owner: Some("ada".into()),
            cursor: Some(9),
            limit: 10,
            ..FilesQuery::default()
        }),
        FilesCall::File { id: 3 },
        FilesCall::Delete { id: 3 },
        FilesCall::Variants { id: 3 },
        FilesCall::DropVariants { id: 3 },
    ] {
        let text = serde_json::to_string(&call).unwrap();
        assert_eq!(serde_json::from_str::<FilesCall>(&text).unwrap(), call);
    }
    let row = FileRow {
        id: 3,
        store: "default".into(),
        address: "ab".repeat(32),
        size: 9,
        content_type: "image/png".into(),
        filename: Some("cat.png".into()),
        owner: None,
        created_at: 1,
        backfilled: true,
    };
    for answer in [
        FilesAnswer::Page(FilesPage {
            rows: vec![row.clone()],
            next: Some(3),
            total: 10_000,
            more: true,
        }),
        FilesAnswer::File(Some(FileView {
            row,
            missing: false,
            preview: Preview::Thumbnail("/files/x".into()),
            shared: true,
        })),
        FilesAnswer::Done,
        // Names and sizes cross the wire, never bytes (D127).
        FilesAnswer::Variants(Some(vec![CachedVariant {
            name: "r2_150x150t.webp".into(),
            size: 512,
        }])),
        FilesAnswer::Variants(None),
        FilesAnswer::Dropped(2),
    ] {
        let text = serde_json::to_string(&answer).unwrap();
        assert_eq!(serde_json::from_str::<FilesAnswer>(&text).unwrap(), answer);
    }

    let Some(url) = url() else {
        skipped();
        return;
    };
    let (admin, db, schema) = plain_index(&url).await;
    let index = FileIndex::new(db.clone());
    index.migrate().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let disk = LocalDisk::open(dir.path()).unwrap();
    let store: Arc<dyn Storage> = Arc::new(Indexed::new(disk, "default", index.clone()));
    // Ada has three files among sixty of Bob's, stored first: a page of
    // two for Ada is full only when the rule is in the `WHERE`.
    let mut adas = Vec::new();
    for i in 0..3 {
        let about = ObjectInfo::new()
            .with_filename(&format!("ada {i}.txt"))
            .with_owner("ada");
        adas.push(
            store
                .put(format!("ada {i}").as_bytes(), &about)
                .await
                .unwrap(),
        );
    }
    for i in 0..60 {
        let about = ObjectInfo::new().with_owner("bob");
        store
            .put(format!("bob {i}").as_bytes(), &about)
            .await
            .unwrap();
    }
    let image = store
        .put(
            PNG,
            &ObjectInfo::new().with_filename("cat.png").with_owner("ada"),
        )
        .await
        .unwrap();
    let file_tokens = tokens(b"default store");
    let source = FilesSource::new("default", store.clone(), index.clone(), file_tokens.clone())
        .routes("/files")
        .thumbnails("150x150t")
        .dedupe(true)
        .policy(scope);

    let ada_reader = Who::new(ada(), &["files.read"]);
    let page = source
        .page(
            &Principal::new(&ada_reader),
            FilesQuery {
                limit: 2,
                ..FilesQuery::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(
        page.rows.len(),
        2,
        "full, not short: the scope is before LIMIT"
    );
    assert!(page.rows.iter().all(|r| r.owner.as_deref() == Some("ada")));
    let rest = source
        .page(
            &Principal::new(&ada_reader),
            FilesQuery {
                limit: 2,
                cursor: page.next,
                ..FilesQuery::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(rest.rows.len(), 2);
    assert_eq!(rest.next, None);
    let mut seen: Vec<i64> = page.rows.iter().chain(&rest.rows).map(|r| r.id).collect();
    seen.dedup();
    assert_eq!(seen.len(), 4, "neither skipped nor repeated");

    // The preview: a thumbnail for the image, a link for the rest, each
    // with a token that opens that address in that store only.
    let rows = index
        .page("default", &everything(), None, None)
        .await
        .unwrap()
        .rows;
    let image_row = rows.iter().find(|r| r.address == image.to_hex()).unwrap();
    let text_row = rows.iter().find(|r| r.address == adas[0].to_hex()).unwrap();
    let view = source
        .file(&Principal::new(&ada_reader), image_row.id)
        .await
        .unwrap()
        .unwrap();
    assert!(view.shared, "a deduplicating store warns");
    let Preview::Thumbnail(thumb) = &view.preview else {
        panic!("{:?}", view.preview);
    };
    assert!(
        thumb.starts_with(&format!("/files/{}?token=", image.to_hex())),
        "{thumb}"
    );
    assert!(thumb.ends_with("&thumb=150x150t"), "{thumb}");
    let token = thumb
        .split("token=")
        .nth(1)
        .unwrap()
        .split('&')
        .next()
        .unwrap();
    assert_eq!(file_tokens.verify(token).ok(), Some(image));
    assert!(tokens(b"another store").verify(token).is_err());
    let view = source
        .file(&Principal::new(&ada_reader), text_row.id)
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(&view.preview, Preview::Download(url) if !url.contains("thumb=")),
        "a non-image never previews inline: {:?}",
        view.preview
    );

    // The screens: the same in this process and over the loopback, and the
    // data side checks the grant of each call.
    let allow = || policy_fn(|_: &Principal<'_>, _: brocanth_admin::policy::Request<'_>| true);
    let application = AdminConfig::new().panel(FilesPanel::new(source.clone()));
    let wire = application
        .panel_serves()
        .into_iter()
        .fold(
            Loopback::new(|p: &Principal<'_>| {
                p.downcast::<Who>()
                    .map(|who| who.grants.clone())
                    .unwrap_or_default()
            }),
            |wire, (tab, serve)| wire.panel(tab, serve),
        )
        .shared();
    let here = Admin::new(Arc::new(Fixture::blog()), application.with_policy(allow()));
    let there = Admin::new(
        Arc::new(Fixture::blog()),
        AdminConfig::new()
            .panel(FilesPanel::late("default", Default::default()))
            .panels_through(wire)
            .with_policy(allow()),
    );
    async fn send(
        admin: &Admin,
        who: &Who,
        method: &str,
        path: &str,
        form: &[(&str, &str)],
    ) -> Result<(u16, String), String> {
        let submission = Submission::from_pairs(form.iter().copied());
        admin
            .dispatch(Principal::new(who), method, path, "", &submission)
            .await
            .map(|page| (page.status(), page.html().unwrap_or_default().to_string()))
            .map_err(|e| e.to_string())
    }
    for path in [
        "/admin/files".to_string(),
        format!("/admin/files/{}", image_row.id),
    ] {
        let local = send(&here, &ada_reader, "GET", &path, &[]).await;
        let remote = send(&there, &ada_reader, "GET", &path, &[]).await;
        assert_eq!(
            local.map(|(status, html)| (status, without_tokens(&html))),
            remote
                .clone()
                .map(|(status, html)| (status, without_tokens(&html))),
            "{path}"
        );
        let (status, html) = remote.unwrap();
        assert_eq!(status, 200);
        assert!(!html.contains("bob"), "{html}");
    }
    let (_, detail) = send(
        &there,
        &Who::new(ada(), &["files.edit"]),
        "GET",
        &format!("/admin/files/{}", image_row.id),
        &[],
    )
    .await
    .unwrap();
    assert!(
        detail.contains("identical uploads share these bytes"),
        "{detail}"
    );
    assert!(detail.contains("<img src=\"/files/"), "{detail}");
    assert!(detail.contains("Change owner"), "{detail}");
    // The list says how many files match (D70).
    let (_, list) = send(&there, &ada_reader, "GET", "/admin/files", &[])
        .await
        .unwrap();
    assert!(list.contains("files match."), "{list}");

    // The variants of a file (`docs/image-variants.md` D127): listed with
    // their sizes in this process and over the wire, the same screen both
    // ways; dropped with `files.edit` only, and only on a file the
    // policy's `delete` admits.
    let thumb = VariantSpec::parse("150x150t").unwrap();
    let webp = thumb.with_format(Some(VariantFormat::WebP));
    store.put_variant(&image, thumb, b"a thumb").await.unwrap();
    store
        .put_variant(&image, webp, b"a webp thumb")
        .await
        .unwrap();
    let listed = source
        .variants(&Principal::new(&ada_reader), image_row.id)
        .await
        .unwrap()
        .expect("Ada may view her image");
    let mut want = vec![(thumb.cache_name(), 7), (webp.cache_name(), 12)];
    want.sort();
    assert_eq!(
        listed
            .iter()
            .map(|v| (v.name.clone(), v.size))
            .collect::<Vec<_>>(),
        want
    );
    let bobs_row = rows
        .iter()
        .find(|r| r.owner.as_deref() == Some("bob"))
        .unwrap();
    let bobs_key = bobs_row.key().unwrap();
    store.put_variant(&bobs_key, thumb, b"bob's").await.unwrap();
    assert_eq!(
        source
            .variants(&Principal::new(&ada_reader), bobs_row.id)
            .await
            .unwrap(),
        None,
        "a row the policy's `view` refuses lists nothing"
    );
    let detail_path = format!("/admin/files/{}", image_row.id);
    let local = send(&here, &ada_reader, "GET", &detail_path, &[]).await;
    let remote = send(&there, &ada_reader, "GET", &detail_path, &[]).await;
    assert_eq!(local, remote, "the variants screen over the wire");
    let (_, detail) = remote.unwrap();
    assert!(detail.contains(&thumb.cache_name()), "{detail}");
    assert!(detail.contains("12 bytes"), "{detail}");
    assert!(detail.contains("2 cached, 19 bytes."), "{detail}");
    assert!(detail.contains("Drop variants"), "{detail}");
    let drop = format!("/admin/files/{}/variants/drop", image_row.id);
    let refused = send(&there, &ada_reader, "POST", &drop, &[]).await;
    assert!(
        refused.as_ref().is_err_and(|e| e.contains("files.edit")),
        "{refused:?}"
    );
    assert_eq!(store.variants(&image).await.unwrap().len(), 2);
    let ada_editor = Who::new(ada(), &["files.edit"]);
    let theirs = send(
        &there,
        &ada_editor,
        "POST",
        &format!("/admin/files/{}/variants/drop", bobs_row.id),
        &[],
    )
    .await;
    assert!(
        theirs
            .as_ref()
            .is_err_and(|e| e.contains("whose variants you may drop")),
        "{theirs:?}"
    );
    assert_eq!(store.variants(&bobs_key).await.unwrap().len(), 1);
    let dropped = send(&there, &ada_editor, "POST", &drop, &[]).await;
    assert_eq!(dropped.map(|(s, _)| s), Ok(303));
    assert!(store.variants(&image).await.unwrap().is_empty());
    assert!(store.exists(&image).await.unwrap(), "the file stays");
    let (_, detail) = send(&there, &ada_reader, "GET", &detail_path, &[])
        .await
        .unwrap();
    assert!(detail.contains("No cached variant."), "{detail}");

    // A change of owner over the wire: refused without `files.edit`, and
    // refused for Ada, who is not staff, under the policy's `update` (D69).
    let owner = format!("/admin/files/{}/owner", text_row.id);
    let refused = send(&there, &ada_reader, "POST", &owner, &[("owner", "eve")]).await;
    assert!(
        refused.as_ref().is_err_and(|e| e.contains("files.edit")),
        "{refused:?}"
    );
    let refused = send(
        &there,
        &Who::new(ada(), &["files.edit"]),
        "POST",
        &owner,
        &[("owner", "eve")],
    )
    .await;
    assert!(
        refused
            .as_ref()
            .is_err_and(|e| e.contains("owner you may change")),
        "{refused:?}"
    );

    // A delete without `files.edit` is refused on the data side.
    let delete = format!("/admin/files/{}/delete", text_row.id);
    let refused = send(&there, &ada_reader, "POST", &delete, &[("confirm", "yes")]).await;
    assert!(
        refused.as_ref().is_err_and(|e| e.contains("files.edit")),
        "{refused:?}"
    );
    assert!(store.exists(&adas[0]).await.unwrap());
    // No confirmation: back to the detail, nothing deleted.
    let editor = Who::new(ada(), &["files.edit"]);
    let unconfirmed = send(&there, &editor, "POST", &delete, &[]).await.unwrap();
    assert_eq!(unconfirmed.0, 303);
    assert!(store.exists(&adas[0]).await.unwrap());
    // Bob's file is not Ada's to delete, whatever her grant.
    let bobs = rows
        .iter()
        .find(|r| r.owner.as_deref() == Some("bob"))
        .unwrap();
    let theirs = send(
        &there,
        &editor,
        "POST",
        &format!("/admin/files/{}/delete", bobs.id),
        &[("confirm", "yes")],
    )
    .await;
    assert!(theirs.is_err(), "{theirs:?}");
    // Her own, confirmed: the object, and its row.
    let done = send(&there, &editor, "POST", &delete, &[("confirm", "yes")]).await;
    assert_eq!(done.map(|(s, _)| s), Ok(303));
    assert!(!store.exists(&adas[0]).await.unwrap());
    assert!(index
        .get("default", text_row.id, None, None)
        .await
        .unwrap()
        .is_none());

    db.close().await;
    exec(&admin, &format!("DROP SCHEMA IF EXISTS {schema} CASCADE")).await;
    admin.close().await;
}

/// A guard that lets every upload through and names its uploader.
struct Signed;

impl UploadGuard for Signed {
    fn may_upload<'a>(&'a self, _: &'a Request, _: &'a RequestState) -> GuardFuture<'a> {
        Box::pin(std::future::ready(true))
    }

    fn uploader<'a>(&'a self, _: &'a Request, _: &'a RequestState) -> UploaderFuture<'a> {
        Box::pin(std::future::ready(Some("42".to_string())))
    }
}

fn upload(body: &str) -> Request {
    let form = format!(
        "--b\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.txt\"\r\n\
         Content-Type: text/plain\r\n\r\n{body}\r\n--b--\r\n"
    );
    http::Request::builder()
        .method("POST")
        .uri("/files")
        .header("content-type", "multipart/form-data; boundary=b")
        .body(form.into_bytes())
        .unwrap()
}

#[tokio::test]
async fn an_upload_records_the_uploader_its_guard_names() {
    let Some(url) = url() else {
        skipped();
        return;
    };
    let (admin, db, schema) = plain_index(&url).await;
    let index = FileIndex::new(db.clone());
    index.migrate().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let store: Arc<dyn Storage> = Arc::new(Indexed::new(
        LocalDisk::open(dir.path()).unwrap(),
        "default",
        index.clone(),
    ));
    let signed =
        FileRoutes::new(store.clone(), tokens(b"t"), RoutesConfig::default(), Signed).unwrap();
    let state = RequestState::new();
    assert_eq!(signed.upload(&upload("signed"), &state).await.status(), 201);
    // A guard with no `uploader`, such as a closure: no owner.
    let open = FileRoutes::new(
        store,
        tokens(b"t"),
        RoutesConfig::default(),
        |_: &Request, _: &RequestState| true,
    )
    .unwrap();
    assert_eq!(open.upload(&upload("open"), &state).await.status(), 201);
    let rows = index
        .page("default", &everything(), None, None)
        .await
        .unwrap()
        .rows;
    let owners: Vec<Option<&str>> = rows.iter().map(|r| r.owner.as_deref()).collect();
    assert_eq!(owners, [None, Some("42")]);
    assert!(rows.iter().all(|r| r.filename.as_deref() == Some("a.txt")));

    db.close().await;
    exec(&admin, &format!("DROP SCHEMA IF EXISTS {schema} CASCADE")).await;
    admin.close().await;
}
