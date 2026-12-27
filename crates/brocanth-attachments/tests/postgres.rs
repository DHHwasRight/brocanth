//! The attachments against a real Postgres. Each test makes its own schema,
//! points its pool's `search_path` at it, and drops it at the end, so the
//! tests run in parallel and truncate nothing.
//!
//! ```sh
//! BROCANTH_TEST_DATABASE_URL=postgres://postgres:pg@localhost:55510/postgres \
//!   cargo test -p brocanth-attachments
//! ```
//!
//! Without a URL, each test says `!! SKIPPED` on stderr and passes.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use brocanth_attachments::policy::{Column, Dialect, Entity, Ident, Pred, Verified};
use brocanth_attachments::{AttachError, Attachments, Field, Many, One, Source};
use brocanth_db::sqlx::{self, AssertSqlSafe};
use brocanth_db::{Db, DbConfig};
use brocanth_storage::index::FileIndex;
use brocanth_storage::{LocalDisk, ObjectInfo, Storage};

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

/// The record a file belongs to: a post with an author.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum PostColumn {
    Id,
    Author,
}

impl Column for PostColumn {
    const ALL: &'static [Self] = &[PostColumn::Id, PostColumn::Author];
    fn name(&self) -> &'static str {
        match self {
            PostColumn::Id => "id",
            PostColumn::Author => "author",
        }
    }
}

struct Post;

impl Entity for Post {
    type Column = PostColumn;
    const TABLE: Ident = Ident::must("posts");
    const PRIMARY_KEY: PostColumn = PostColumn::Id;
}

const COVER: One<Post> = One::new("cover").variants(&["card"]);
const PHOTOS: Many<Post> = Many::new("photos").max(3);

/// A 1×1 PNG.
fn png() -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    image::RgbImage::new(1, 1)
        .write_to(&mut out, image::ImageFormat::Png)
        .expect("a png");
    out.into_inner()
}

/// The attachments in a schema of their own, a disk store under the files
/// index, and a `posts` table with posts 1 (by ada) and 2 (by bob).
struct Scratch {
    attachments: Attachments,
    db: Db,
    admin: Db,
    schema: String,
    store: Arc<dyn Storage>,
    _dir: tempfile::TempDir,
}

impl Scratch {
    async fn new(url: &str) -> Scratch {
        static N: AtomicU32 = AtomicU32::new(0);
        let schema = format!(
            "brocanth_attachments_t{}_{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        );
        let admin = Db::connect(&DbConfig::new(url)).await.expect("connect");
        exec(&admin, &format!("CREATE SCHEMA {schema}")).await;
        let mut cfg = DbConfig::new(url);
        cfg.search_path = vec![schema.clone()];
        let db = Db::connect(&cfg).await.expect("connect");
        exec(
            &db,
            "CREATE TABLE posts (id bigint PRIMARY KEY, author text NOT NULL)",
        )
        .await;
        exec(&db, "INSERT INTO posts VALUES (1, 'ada'), (2, 'bob')").await;
        let dir = tempfile::tempdir().expect("a directory");
        let index = FileIndex::new(db.clone());
        index.set_sweep_after(Duration::from_secs(3600));
        let raw: Arc<dyn Storage> = Arc::new(LocalDisk::open(dir.path()).expect("a disk"));
        let store = index.wrap("default", raw, None);
        let attachments = Attachments::new(db.clone(), index);
        attachments.migrate().await.expect("the table");
        // Twice: a second replica runs it too.
        attachments.migrate().await.expect("idempotent");
        Scratch {
            attachments,
            db,
            admin,
            schema,
            store,
            _dir: dir,
        }
    }

    /// The update witness of post `id` for `who`: only its author.
    async fn may_edit(&self, id: i64, who: &str) -> Result<Verified<Post>, AttachError> {
        let admission = Pred::eq(PostColumn::Author, who.to_string())
            .admission::<Post>(Dialect::Postgres, id)
            .expect("compiles");
        let (sql, binds) = (
            admission.query().sql().to_string(),
            admission.query().binds().to_vec(),
        );
        let mut query = sqlx::query(AssertSqlSafe(sql));
        for value in &binds {
            query = match value {
                brocanth_attachments::policy::Value::Int(n) => query.bind(*n),
                brocanth_attachments::policy::Value::Text(t) => query.bind(t.clone()),
                other => panic!("{other:?}"),
            };
        }
        let rows = query.fetch_all(self.db.pool()).await.expect("admission");
        admission
            .resolve(rows.len())
            .map_err(|_| AttachError::Denied)
    }

    /// The read rule: a post is public.
    fn read(&self) -> brocanth_attachments::policy::Condition {
        Pred::<PostColumn>::Always
            .condition::<Post>(Dialect::Postgres)
            .expect("compiles")
    }

    async fn claimed(&self, key: &brocanth_storage::ObjectKey) -> Option<bool> {
        sqlx::query_scalar::<_, bool>(
            "SELECT claimed_at IS NOT NULL FROM brocanth_files WHERE address = $1",
        )
        .bind(key.as_bytes().as_slice())
        .fetch_optional(self.db.pool())
        .await
        .expect("read")
    }

    async fn drop(self) {
        exec(&self.admin, &format!("DROP SCHEMA {} CASCADE", self.schema)).await;
    }
}

fn upload(name: &str, bytes: &[u8]) -> Source {
    Source::upload(bytes.to_vec(), name, "application/octet-stream").owned_by("ada")
}

#[tokio::test]
async fn attach_reads_back_and_one_replaces_the_file_it_held() {
    let Some(url) = url() else {
        skipped();
        return;
    };
    let s = Scratch::new(&url).await;
    let a = &s.attachments;
    let first = a
        .attach(
            &COVER,
            s.may_edit(1, "ada").await.unwrap(),
            upload("a.png", &png()),
        )
        .await
        .expect("attached");
    assert_eq!(first.name, "cover");
    assert_eq!(first.position, 0);
    assert_eq!(first.filename.as_deref(), Some("a.png"));
    assert_eq!(first.content_type, "image/png", "sniffed");
    assert!(first.is_image());
    assert_eq!(s.claimed(&first.key).await, Some(true));

    let second = a
        .attach(
            &COVER,
            s.may_edit(1, "ada").await.unwrap(),
            upload("b.txt", b"hello"),
        )
        .await
        .expect("replaced");
    assert!(!second.is_image(), "a text file has no variant");
    let read = a.one(&COVER, 1i64, &s.read()).await.unwrap();
    assert_eq!(read.as_ref().map(|r| r.id), Some(second.id), "one file");
    // The old file is released for the sweep, not deleted.
    assert_eq!(s.claimed(&first.key).await, Some(false));
    assert!(s.store.exists(&first.key).await.unwrap());
    // Post 2 holds nothing.
    assert!(a.list(&COVER, 2i64, &s.read()).await.unwrap().is_empty());
    s.drop().await;
}

#[tokio::test]
async fn many_keeps_its_order_its_cap_and_a_replace_keeps_the_place() {
    let Some(url) = url() else {
        skipped();
        return;
    };
    let s = Scratch::new(&url).await;
    let a = &s.attachments;
    let mut ids = Vec::new();
    for n in 0..3 {
        let file = a
            .attach(
                &PHOTOS,
                s.may_edit(1, "ada").await.unwrap(),
                upload(&format!("{n}.bin"), format!("photo {n}").as_bytes()),
            )
            .await
            .expect("attached");
        assert_eq!(file.position, n);
        ids.push(file.id);
    }
    let full = a
        .attach(
            &PHOTOS,
            s.may_edit(1, "ada").await.unwrap(),
            upload("x", b"x"),
        )
        .await;
    assert!(
        matches!(full, Err(AttachError::Full { max: 3, .. })),
        "{full:?}"
    );

    let middle = a
        .replace(
            &PHOTOS,
            s.may_edit(1, "ada").await.unwrap(),
            ids[1],
            upload("new.bin", b"new"),
        )
        .await
        .expect("replaced");
    assert_eq!((middle.id, middle.position), (ids[1], 1));

    assert!(a
        .detach(&PHOTOS, s.may_edit(1, "ada").await.unwrap(), ids[0])
        .await
        .unwrap());
    let names: Vec<String> = a
        .list(&PHOTOS, 1i64, &s.read())
        .await
        .unwrap()
        .into_iter()
        .map(|f| f.label())
        .collect();
    assert_eq!(names, ["new.bin", "2.bin"]);
    // A field is its own list: the cover of post 1 is empty.
    assert!(a.list(&COVER, 1i64, &s.read()).await.unwrap().is_empty());
    // An id of another record or field detaches nothing.
    assert!(!a
        .detach(&COVER, s.may_edit(1, "ada").await.unwrap(), ids[2])
        .await
        .unwrap());
    s.drop().await;
}

#[tokio::test]
async fn the_record_policy_refuses_and_a_lost_race_writes_nothing() {
    let Some(url) = url() else {
        skipped();
        return;
    };
    let s = Scratch::new(&url).await;
    let a = &s.attachments;
    // Bob is not the author of post 1: no witness at all.
    assert!(matches!(
        s.may_edit(1, "bob").await,
        Err(AttachError::Denied)
    ));
    // Ada checked, then the post changed hands before the write: the
    // condition inside the write refuses it.
    let witness = s.may_edit(1, "ada").await.unwrap();
    exec(&s.db, "UPDATE posts SET author = 'bob' WHERE id = 1").await;
    let refused = a.attach(&COVER, witness, upload("a", b"a")).await;
    assert!(matches!(refused, Err(AttachError::Denied)), "{refused:?}");
    assert!(a.list(&COVER, 1i64, &s.read()).await.unwrap().is_empty());
    // A read rule that refuses the record is the same refusal.
    let nobody = Pred::<PostColumn>::Never
        .condition::<Post>(Dialect::Postgres)
        .unwrap();
    assert!(matches!(
        a.list(&COVER, 1i64, &nobody).await,
        Err(AttachError::Denied)
    ));
    // And a record that is not there.
    assert!(matches!(
        a.list(&COVER, 9i64, &s.read()).await,
        Err(AttachError::Denied)
    ));
    s.drop().await;
}

#[tokio::test]
async fn a_detached_file_is_purged_by_the_sweep_and_a_shared_one_stays() {
    let Some(url) = url() else {
        skipped();
        return;
    };
    let s = Scratch::new(&url).await;
    let a = &s.attachments;
    let index = a.index();
    // One stored file, held by two posts.
    let key = s
        .store
        .put(b"shared", &ObjectInfo::new().with_filename("s.txt"))
        .await
        .unwrap();
    let on1 = a
        .attach(
            &COVER,
            s.may_edit(1, "ada").await.unwrap(),
            Source::stored(key),
        )
        .await
        .unwrap();
    a.attach(
        &COVER,
        s.may_edit(2, "bob").await.unwrap(),
        Source::stored(key),
    )
    .await
    .unwrap();
    let alone = a
        .attach(
            &PHOTOS,
            s.may_edit(1, "ada").await.unwrap(),
            upload("p", b"p"),
        )
        .await
        .unwrap();

    assert!(a
        .detach(&COVER, s.may_edit(1, "ada").await.unwrap(), on1.id)
        .await
        .unwrap());
    assert_eq!(s.claimed(&key).await, Some(true), "post 2 still holds it");

    let witness = s.may_edit(1, "ada").await.unwrap();
    assert_eq!(a.detach_all(&witness).await.unwrap(), 1);
    witness.release();
    assert_eq!(s.claimed(&alone.key).await, Some(false), "released");

    // The sweep waits `sweep_after` from the release: nothing yet.
    let report = index.sweep("default", true).await.unwrap();
    assert_eq!(report.deleted, 0);
    assert!(s.store.exists(&alone.key).await.unwrap());
    // An hour later, as the clock would have it.
    exec(
        &s.db,
        "UPDATE brocanth_files SET put_at = now() - interval '2 hours'",
    )
    .await;
    let report = index.sweep("default", true).await.unwrap();
    assert_eq!(report.deleted, 1, "{report}");
    assert!(!s.store.exists(&alone.key).await.unwrap(), "purged");
    assert!(s.store.exists(&key).await.unwrap(), "still held");
    assert_eq!(a.list(&COVER, 2i64, &s.read()).await.unwrap().len(), 1);
    s.drop().await;
}

#[tokio::test]
async fn a_stored_file_the_index_does_not_know_is_gone_and_a_files_tab_delete_detaches() {
    let Some(url) = url() else {
        skipped();
        return;
    };
    let s = Scratch::new(&url).await;
    let a = &s.attachments;
    let stranger = brocanth_storage::ObjectKey::random().unwrap();
    let gone = a
        .attach(
            &COVER,
            s.may_edit(1, "ada").await.unwrap(),
            Source::stored(stranger),
        )
        .await;
    assert!(matches!(gone, Err(AttachError::Gone)), "{gone:?}");

    let file = a
        .attach(
            &COVER,
            s.may_edit(1, "ada").await.unwrap(),
            upload("a", b"a"),
        )
        .await
        .unwrap();
    // Moderation deletes the file through the index: the attachment goes
    // with its row (A2).
    s.store.delete(&file.key).await.unwrap();
    assert!(a.list(&COVER, 1i64, &s.read()).await.unwrap().is_empty());
    s.drop().await;
}

#[test]
fn a_field_names_its_variants() {
    assert!(COVER.has_variant("card"));
    assert!(!COVER.has_variant("thumb"));
    assert!(Field::variants(&PHOTOS).is_empty());
}
