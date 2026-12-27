//! The file widget (feature `attachments`): a page under each post that
//! uploads, previews and removes the files of a field, under the record's
//! rules. Against a real Postgres, in a schema of its own.
//!
//! Without `BROCANTH_TEST_DATABASE_URL`, each test says `!! SKIPPED` on
//! stderr and passes.
#![cfg(feature = "attachments")]

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use brocanth_admin::late::Late;
use brocanth_admin::policy::{policy_fn, Action, AllowAllUnsafeForDevelopment, Policy};
use brocanth_admin::{
    Admin, AdminConfig, Discovery, Fixture, Principal, Response, Submission, SubmittedFile,
};
use brocanth_admin_model::attachments::{file_page, Links};
use brocanth_attachments::policy::{Column, Entity, Ident};
use brocanth_attachments::{Attachments, Many};
use brocanth_db::sqlx::{self, AssertSqlSafe};
use brocanth_db::{Db, DbConfig};
use brocanth_storage::index::FileIndex;
use brocanth_storage::{LocalDisk, Storage};
use brocanth_test::Html;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum PostColumn {
    Id,
}

impl Column for PostColumn {
    const ALL: &'static [Self] = &[PostColumn::Id];
    fn name(&self) -> &'static str {
        "id"
    }
}

struct Post;

impl Entity for Post {
    type Column = PostColumn;
    const TABLE: Ident = Ident::must("post");
    const PRIMARY_KEY: PostColumn = PostColumn::Id;
}

const PHOTOS: Many<Post> = Many::new("photos").max(2);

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
    sqlx::query(AssertSqlSafe(sql.to_owned()))
        .execute(db.pool())
        .await
        .unwrap_or_else(|e| panic!("{sql}: {e}"));
}

struct Scratch {
    attachments: Attachments,
    admin: Db,
    schema: String,
    store: Arc<dyn Storage>,
    _dir: tempfile::TempDir,
}

impl Scratch {
    async fn new(url: &str) -> Scratch {
        static N: AtomicU32 = AtomicU32::new(0);
        let schema = format!(
            "brocanth_admin_files_t{}_{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        );
        let admin = Db::connect(&DbConfig::new(url)).await.expect("connect");
        exec(&admin, &format!("CREATE SCHEMA {schema}")).await;
        let mut cfg = DbConfig::new(url);
        cfg.search_path = vec![schema.clone()];
        let db = Db::connect(&cfg).await.expect("connect");
        let dir = tempfile::tempdir().expect("a directory");
        let index = FileIndex::new(db.clone());
        let raw: Arc<dyn Storage> = Arc::new(LocalDisk::open(dir.path()).expect("a disk"));
        let store = index.wrap("default", raw, None);
        let attachments = Attachments::new(db, index);
        attachments.migrate().await.expect("the table");
        Scratch {
            attachments,
            admin,
            schema,
            store,
            _dir: dir,
        }
    }

    fn admin(&self, policy: impl Policy) -> Admin {
        let late = Late::ready(self.attachments.clone());
        let links = Arc::new(|file: &brocanth_attachments::Attachment| Links {
            download: format!("/files/{}?token=t", file.key.to_hex()),
            preview: Some(format!(
                "/files/{}?token=t&thumb=150x150t",
                file.key.to_hex()
            )),
        });
        Admin::new(
            Arc::new(Fixture::blog()),
            AdminConfig::new()
                .at("/admin")
                .discovering(Discovery::new().under("blog::models"))
                .unscoped_rows_unsafe_for_development()
                .with_policy(policy)
                .model("post", move |m| {
                    m.record_page_async("photos", "Photos", file_page(PHOTOS, late, links))
                }),
        )
    }

    async fn drop(self) {
        exec(&self.admin, &format!("DROP SCHEMA {} CASCADE", self.schema)).await;
    }
}

async fn send(admin: &Admin, method: &str, form: &Submission) -> Response {
    admin
        .dispatch(
            Principal::anonymous(),
            method,
            "/admin/post/1/photos",
            "",
            form,
        )
        .await
        .expect("an answer")
}

fn png() -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    image::RgbImage::new(2, 2)
        .write_to(&mut out, image::ImageFormat::Png)
        .expect("a png");
    out.into_inner()
}

fn upload(name: &str, bytes: Vec<u8>) -> Submission {
    Submission::new().with_file(SubmittedFile {
        name: "photos-new".to_string(),
        filename: name.to_string(),
        declared_type: "application/octet-stream".to_string(),
        bytes,
    })
}

#[tokio::test]
async fn the_widget_uploads_previews_and_removes_a_file() {
    let Some(url) = url() else {
        skipped();
        return;
    };
    let s = Scratch::new(&url).await;
    let admin = s.admin(AllowAllUnsafeForDevelopment);

    let empty = send(&admin, "GET", &Submission::new()).await;
    assert_eq!(empty.status(), 200, "{empty:?}");
    let page = Html::new(empty.html().unwrap());
    assert!(page.text().contains("No file."), "{}", page.text());
    let form = page.forms().into_iter().next().expect("a form");
    assert_eq!(form.attr("enctype"), Some("multipart/form-data"));
    let input = page.field("photos-new").expect("a file input");
    assert_eq!(input.attr("type"), Some("file"));

    // An image previews; a text file is a link.
    for (name, bytes) in [("cat.png", png()), ("notes.txt", b"hello".to_vec())] {
        let saved = send(&admin, "POST", &upload(name, bytes)).await;
        assert_eq!(saved.location(), Some("/admin/post/1/photos"), "{saved:?}");
    }
    let shown = send(&admin, "GET", &Submission::new()).await;
    let page = Html::new(shown.html().unwrap());
    let images = page.within("ul", "class", "files").tags("img");
    assert_eq!(images.len(), 1, "a preview for the image only");
    assert!(images[0].attr("src").unwrap().contains("thumb=150x150t"));
    assert_eq!(images[0].attr("alt"), Some("cat.png"));
    assert!(page.text().contains("notes.txt"));
    // Full at two: no more file input.
    assert!(page.field("photos-new").is_none());

    // Remove the first, by the inline names.
    let files = s.attachments.trusted().list(&PHOTOS, "1").await.unwrap();
    let first = files[0].clone();
    let removed = send(
        &admin,
        "POST",
        &Submission::new()
            .with("photos-0-pk", first.id.to_string())
            .with("photos-0-delete", "on")
            .with("photos-1-pk", files[1].id.to_string()),
    )
    .await;
    assert_eq!(removed.status(), 303, "{removed:?}");
    let left = s.attachments.trusted().list(&PHOTOS, "1").await.unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].label(), "notes.txt");
    // Released, not deleted: the sweep takes it later.
    assert!(s.store.exists(&first.key).await.unwrap());

    // A forged key writes nothing.
    let forged = send(
        &admin,
        "POST",
        &Submission::new()
            .with("photos-0-pk", "999999")
            .with("photos-0-delete", "on"),
    )
    .await;
    assert!(
        forged.html().unwrap().contains("does not hold"),
        "{forged:?}"
    );
    assert_eq!(
        s.attachments
            .trusted()
            .list(&PHOTOS, "1")
            .await
            .unwrap()
            .len(),
        1
    );
    s.drop().await;
}

#[tokio::test]
async fn a_reader_who_may_not_update_sees_no_form_and_cannot_post() {
    let Some(url) = url() else {
        skipped();
        return;
    };
    let s = Scratch::new(&url).await;
    let admin = s.admin(policy_fn(|_, request| request.action != Action::Update));
    let page = send(&admin, "GET", &Submission::new()).await;
    assert_eq!(page.status(), 200);
    let page = Html::new(page.html().unwrap());
    assert!(page.field("photos-new").is_none(), "{}", page.source());
    let refused = send(&admin, "POST", &upload("a.txt", b"a".to_vec())).await;
    assert_eq!(refused.status(), 403, "{refused:?}");
    assert!(s
        .attachments
        .trusted()
        .list(&PHOTOS, "1")
        .await
        .unwrap()
        .is_empty());
    s.drop().await;
}
