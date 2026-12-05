//! The files index on a real Postgres (`docs/object-storage.md` §10.6):
//! the decorator, the rows it writes, the pages, and the reconcile.
//!
//! Skipped, loudly, without `BROCANTH_TEST_DATABASE_URL`. Each test works
//! in a schema of its own and drops it, so nothing shared is truncated.
//! The reconcile also runs on MinIO with `BROCANTH_STORAGE_TEST_S3` and on
//! fake-gcs-server with `BROCANTH_STORAGE_TEST_GCS` (features `s3`, `gcs`),
//! each under a prefix of its own.

use std::str::FromStr as _;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use brocanth_db::sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use brocanth_db::sqlx::{self, AssertSqlSafe, PgPool};
use brocanth_db::Db;

use super::{reconcile, FileIndex, FilesQuery, Indexed, Inventory, Mode, TypeFilter};
use crate::conformance::{storage, Can};
use crate::meta::{ContentType, ObjectInfo, ObjectMeta};
use crate::{FsBucket, LocalDisk, ObjectKey, ObjectStorage, Storage, StorageError, VariantSpec};

const PNG: &[u8] = b"\x89PNG\r\n\x1a\nan index test";

fn reactor() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a reactor")
}

fn skip(what: &str) {
    use std::io::Write as _;
    let _ = std::io::stderr().write_all(
        format!(
            "!! SKIPPED {what}: set BROCANTH_TEST_DATABASE_URL (docs/object-storage.md §10.6)\n"
        )
        .as_bytes(),
    );
}

/// A schema of this test's own, a pool whose `search_path` is it, and the
/// pool that drops it.
struct Scoped {
    db: Db,
    admin: PgPool,
    schema: String,
}

impl Scoped {
    async fn open(url: &str) -> Scoped {
        static N: AtomicU32 = AtomicU32::new(0);
        let schema = format!(
            "brocanth_files_t{}_{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        );
        let admin = PgPoolOptions::new()
            .max_connections(1)
            .connect(url)
            .await
            .expect("connecting to the test database");
        sqlx::raw_sql(AssertSqlSafe(format!(
            "DROP SCHEMA IF EXISTS {schema} CASCADE; CREATE SCHEMA {schema};"
        )))
        .execute(&admin)
        .await
        .expect("making the test schema");
        let options = PgConnectOptions::from_str(url)
            .expect("a Postgres URL")
            .options([("search_path", schema.as_str())]);
        let pool = PgPoolOptions::new()
            .max_connections(4)
            .connect_with(options)
            .await
            .expect("connecting to the test schema");
        Scoped {
            db: Db::from_pool(pool),
            admin,
            schema,
        }
    }

    async fn index(&self) -> FileIndex {
        let index = FileIndex::new(self.db.clone());
        index.migrate().await.expect("creating brocanth_files");
        index
    }

    async fn close(self) {
        self.db.pool().close().await;
        let _ = sqlx::raw_sql(AssertSqlSafe(format!(
            "DROP SCHEMA IF EXISTS {} CASCADE",
            self.schema
        )))
        .execute(&self.admin)
        .await;
    }
}

/// Runs `body` on a schema of its own, or says it skipped.
fn with_db(what: &str, body: impl AsyncFnOnce(&Scoped)) {
    let Some(url) = std::env::var("BROCANTH_TEST_DATABASE_URL")
        .ok()
        .filter(|u| !u.trim().is_empty())
    else {
        skip(what);
        return;
    };
    reactor().block_on(async move {
        let scoped = Scoped::open(&url).await;
        body(&scoped).await;
        scoped.close().await;
    });
}

async fn all(index: &FileIndex, store: &str) -> Vec<super::FileRow> {
    let query = FilesQuery {
        limit: 100,
        ..FilesQuery::default()
    };
    index.page(store, &query, None, None).await.unwrap().rows
}

#[test]
fn a_put_records_one_row_and_a_delete_takes_the_object_its_variants_and_the_row() {
    with_db("index_put", async |db| {
        let index = db.index().await;
        let dir = tempfile::tempdir().unwrap();
        let store = Indexed::new(
            LocalDisk::open(dir.path()).unwrap(),
            "default",
            index.clone(),
        );

        let about = ObjectInfo::new()
            .with_filename("cat.png")
            .with_declared_type("text/html")
            .with_owner("7");
        let key = store.put(PNG, &about).await.expect("put");
        let rows = all(&index, "default").await;
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!(row.address, key.to_hex());
        assert_eq!(row.size, PNG.len() as i64);
        assert_eq!(row.content_type, "image/png", "the sniffed type");
        assert_eq!(row.filename.as_deref(), Some("cat.png"));
        assert_eq!(row.owner.as_deref(), Some("7"));
        assert!(!row.backfilled);
        assert!(row.created_at > 1_700_000_000);

        // The same bytes again, by somebody else: the first row stays.
        let again = ObjectInfo::new().with_filename("dog.png").with_owner("8");
        assert_eq!(store.put(PNG, &again).await.unwrap(), key);
        let rows = all(&index, "default").await;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].owner.as_deref(), Some("7"));
        assert_eq!(rows[0].filename.as_deref(), Some("cat.png"));

        // `put_at` writes a row too; no owner is NULL.
        let random = ObjectKey::random().unwrap();
        store
            .put_at(
                &random,
                b"a document",
                &ObjectInfo::new().with_declared_type("text/plain"),
            )
            .await
            .unwrap();
        let rows = all(&index, "default").await;
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].address, random.to_hex(), "newest first");
        assert_eq!(rows[0].owner, None);
        assert_eq!(rows[0].content_type, "text/plain");

        // A delete takes the object, its variants and the row.
        let spec = VariantSpec::parse("150x150t").unwrap();
        store.put_variant(&key, spec, b"thumb").await.unwrap();
        store.delete(&key).await.unwrap();
        assert!(!store.exists(&key).await.unwrap());
        assert_eq!(store.get_variant(&key, spec).await.unwrap(), None);
        let rows = all(&index, "default").await;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].address, random.to_hex());
        // Idempotent, as the store's delete is.
        store.delete(&key).await.unwrap();
    });
}

#[test]
fn a_failed_insert_fails_the_put_and_leaves_the_object() {
    with_db("index_failed_insert", async |db| {
        // No table: the insert fails.
        let index = FileIndex::new(db.db.clone());
        let dir = tempfile::tempdir().unwrap();
        let disk = LocalDisk::open(dir.path()).unwrap();
        let store = Indexed::new(disk.clone(), "default", index);
        let e = store
            .put(PNG, &ObjectInfo::new())
            .await
            .expect_err("the index refused");
        let said = e.to_string();
        assert!(matches!(e, StorageError::Backend(_)), "{said}");
        assert!(said.contains("help:") && said.contains("--apply"), "{said}");
        assert!(
            disk.exists(&disk.address_of(PNG)).await.unwrap(),
            "the object stays"
        );

        // An index whose pool never came fails the same way.
        let late = Indexed::new(disk.clone(), "default", FileIndex::late());
        let e = late.put(b"late", &ObjectInfo::new()).await.unwrap_err();
        assert!(e.to_string().contains("no database pool"), "{e}");
    });
}

#[test]
fn two_stores_keep_separate_rows() {
    with_db("index_two_stores", async |db| {
        let index = db.index().await;
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let default = Indexed::new(LocalDisk::open(a.path()).unwrap(), "default", index.clone());
        let public = Indexed::new(LocalDisk::open(b.path()).unwrap(), "public", index.clone());
        let key = default
            .put(PNG, &ObjectInfo::new().with_owner("1"))
            .await
            .unwrap();
        assert_eq!(
            public
                .put(PNG, &ObjectInfo::new().with_owner("2"))
                .await
                .unwrap(),
            key
        );
        assert_eq!(all(&index, "default").await[0].owner.as_deref(), Some("1"));
        assert_eq!(all(&index, "public").await[0].owner.as_deref(), Some("2"));
        public.delete(&key).await.unwrap();
        assert!(all(&index, "public").await.is_empty());
        assert_eq!(all(&index, "default").await.len(), 1);
        assert_eq!(index.stores().await.unwrap(), ["default"]);
    });
}

/// The decorator changes no behaviour of the store below it.
#[test]
fn an_indexed_store_keeps_the_storage_contract() {
    with_db("index_conformance", async |db| {
        let index = db.index().await;
        let dir = tempfile::tempdir().unwrap();
        let can = || Can {
            limit: Some(4096),
            signs: false,
            fetch: None,
            big: false,
            create_only: true,
            verifies: false,
            disposition: false,
            copies: true,
        };
        let objects = ObjectStorage::new(Arc::new(FsBucket::open(dir.path()).unwrap()))
            .with_max_object_bytes(4096);
        storage(
            Arc::new(Indexed::new(objects, "objects", index.clone())),
            can(),
        )
        .await;
        let other = tempfile::tempdir().unwrap();
        let disk = LocalDisk::open(other.path()).unwrap();
        storage(
            Arc::new(Indexed::new(disk, "disk", index)),
            Can {
                limit: None,
                ..can()
            },
        )
        .await;
    });
}

#[test]
fn a_page_is_newest_first_with_a_keyset_that_neither_skips_nor_repeats() {
    with_db("index_pages", async |db| {
        let index = db.index().await;
        let meta = |n: u32, ty: &str, name: &str| ObjectMeta {
            key: ObjectKey::of(format!("row {n}").as_bytes()),
            size: u64::from(n),
            content_type: ContentType::parse(ty).unwrap(),
            filename: crate::meta::Filename::sanitise(name),
        };
        for n in 0..25 {
            let (ty, name) = if n % 5 == 0 {
                ("image/png", format!("cat_{n}.png"))
            } else {
                ("application/pdf", format!("report {n}.pdf"))
            };
            let owner = if n % 2 == 0 { "ada" } else { "bob" };
            index
                .record("default", &meta(n, ty, &name), Some(owner), n == 24)
                .await
                .unwrap();
        }
        index
            .record("other", &meta(99, "image/png", "x.png"), None, false)
            .await
            .unwrap();

        // Three pages of ten, ten and five: every row once, newest first.
        let mut seen = Vec::new();
        let mut query = FilesQuery {
            limit: 10,
            ..FilesQuery::default()
        };
        loop {
            let page = index.page("default", &query, None, None).await.unwrap();
            seen.extend(page.rows.iter().map(|r| r.size));
            match page.next {
                Some(next) => query.cursor = Some(next),
                None => break,
            }
        }
        assert_eq!(seen, (0..25).rev().map(i64::from).collect::<Vec<_>>());

        let sizes = |q: FilesQuery| {
            let index = index.clone();
            async move {
                let q = FilesQuery { limit: 100, ..q };
                let page = index.page("default", &q, None, None).await.unwrap();
                page.rows.iter().map(|r| r.size).collect::<Vec<_>>()
            }
        };
        assert_eq!(
            sizes(FilesQuery {
                kind: Some(TypeFilter::Image),
                ..FilesQuery::default()
            })
            .await,
            [20, 15, 10, 5, 0]
        );
        assert_eq!(
            sizes(FilesQuery {
                kind: TypeFilter::parse("application/pdf"),
                owner: Some("ada".into()),
                ..FilesQuery::default()
            })
            .await,
            [24, 22, 18, 16, 14, 12, 8, 6, 4, 2]
        );
        // A filename prefix; `_` is a character, not a wildcard.
        assert_eq!(
            sizes(FilesQuery {
                name: Some("cat_1".into()),
                ..FilesQuery::default()
            })
            .await,
            [15, 10]
        );
        assert!(sizes(FilesQuery {
            name: Some("cat%".into()),
            ..FilesQuery::default()
        })
        .await
        .is_empty());
        assert_eq!(
            sizes(FilesQuery {
                backfilled: Some(true),
                ..FilesQuery::default()
            })
            .await,
            [24]
        );
        assert!(sizes(FilesQuery {
            before: Some(1),
            ..FilesQuery::default()
        })
        .await
        .is_empty());
        assert_eq!(
            sizes(FilesQuery {
                after: Some(1),
                ..FilesQuery::default()
            })
            .await
            .len(),
            25
        );
        // At most a hundred rows, whatever the call asks.
        let huge = FilesQuery {
            limit: 10_000,
            ..FilesQuery::default()
        };
        assert_eq!(
            index
                .page("default", &huge, None, None)
                .await
                .unwrap()
                .rows
                .len(),
            25
        );
        let one = index
            .page("default", &query, None, None)
            .await
            .unwrap()
            .rows[0]
            .clone();
        assert_eq!(
            index.get("default", one.id, None, None).await.unwrap(),
            Some(one.clone())
        );
        assert_eq!(index.get("other", one.id, None, None).await.unwrap(), None);
    });
}

/// One run of the reconcile over `raw`, the store with no decorator, and
/// the inventory that lists it.
async fn reconciles(index: &FileIndex, name: &str, raw: Arc<dyn Storage>, inventory: Inventory) {
    let indexed = Indexed::new(Arc::clone(&raw), name, index.clone());
    // Three through the decorator, with rows.
    for n in 0..3 {
        let bytes = format!("recorded {n} {}", ObjectKey::random().unwrap());
        indexed
            .put(bytes.as_bytes(), &ObjectInfo::new().with_owner("7"))
            .await
            .unwrap();
    }
    // Two written past it, at the two ends of the layout: the first shard
    // and the last.
    let low = ObjectKey::from_bytes([0x00; 32]);
    let high = ObjectKey::from_bytes([0xff; 32]);
    raw.put_at(&low, b"low", &ObjectInfo::new().with_filename("low.txt"))
        .await
        .unwrap();
    raw.put_at(&high, PNG, &ObjectInfo::new()).await.unwrap();
    // One row whose object is gone.
    let gone = ObjectMeta {
        key: ObjectKey::random().unwrap(),
        size: 1,
        content_type: ContentType::octet_stream(),
        filename: None,
    };
    assert!(index.record(name, &gone, Some("7"), false).await.unwrap());
    // In a bucket, a staging object two days old: a process stopped
    // mid-upload (D78).
    let staged = match &inventory {
        Inventory::Bucket(bucket) => {
            let then = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs()
                - 2 * 86_400;
            let path = crate::bucket::ObjectPath::parse(&format!(
                "{}{then}-ab12",
                crate::objects::STAGING_PREFIX
            ))
            .unwrap();
            bucket
                .put(
                    &path,
                    b"left".as_slice().into(),
                    crate::bucket::PutOptions::new(),
                )
                .await
                .unwrap();
            1
        }
        Inventory::Postgres(_) => 0,
    };

    let report = reconcile(index, name, &inventory, raw.as_ref(), Mode::default())
        .await
        .unwrap();
    assert_eq!(
        (report.stale_staging, report.staging_deleted),
        (staged, 0),
        "{report}"
    );
    assert_eq!(
        (
            report.objects,
            report.rows,
            report.unrecorded,
            report.dangling
        ),
        (5, 4, 2, 1),
        "{report}"
    );
    assert_eq!((report.added, report.pruned), (0, 0));
    assert_eq!(all(index, name).await.len(), 4, "the report writes nothing");

    let applied = reconcile(
        index,
        name,
        &inventory,
        raw.as_ref(),
        Mode {
            apply: true,
            prune: false,
        },
    )
    .await
    .unwrap();
    assert_eq!(applied.added, 2, "{applied}");
    assert_eq!(applied.staging_deleted, staged, "{applied}");
    let rows = all(index, name).await;
    assert_eq!(rows.len(), 6);
    let low_row = rows.iter().find(|r| r.address == low.to_hex()).unwrap();
    assert!(low_row.backfilled);
    assert_eq!(low_row.owner, None);
    assert_eq!(low_row.filename.as_deref(), Some("low.txt"));
    let high_row = rows.iter().find(|r| r.address == high.to_hex()).unwrap();
    assert_eq!(high_row.content_type, "image/png");

    let pruned = reconcile(
        index,
        name,
        &inventory,
        raw.as_ref(),
        Mode {
            apply: false,
            prune: true,
        },
    )
    .await
    .unwrap();
    assert_eq!(pruned.pruned, 1, "{pruned}");
    let clean = reconcile(index, name, &inventory, raw.as_ref(), Mode::default())
        .await
        .unwrap();
    assert_eq!(
        (clean.objects, clean.rows, clean.unrecorded, clean.dangling),
        (5, 5, 0, 0),
        "{clean}"
    );
    assert_eq!(clean.stale_staging, 0, "{clean}");
}

#[test]
fn the_reconcile_reports_then_applies_then_prunes_on_a_disk() {
    with_db("reconcile_disk", async |db| {
        let index = db.index().await;
        let dir = tempfile::tempdir().unwrap();
        let disk: Arc<dyn Storage> = Arc::new(LocalDisk::open(dir.path()).unwrap());
        reconciles(
            &index,
            "default",
            disk,
            Inventory::disk(dir.path()).unwrap(),
        )
        .await;

        // `ObjectStorage` on a disk lists through its bucket.
        let other = tempfile::tempdir().unwrap();
        let bucket = Arc::new(FsBucket::open(other.path()).unwrap());
        let objects: Arc<dyn Storage> = Arc::new(ObjectStorage::new(bucket.clone()));
        reconciles(&index, "objects", objects, Inventory::bucket(bucket)).await;

        // A row of a store the project does not have: the reconcile names
        // it, and prints the statement, which it never runs.
        let meta = ObjectMeta {
            key: ObjectKey::random().unwrap(),
            size: 1,
            content_type: ContentType::octet_stream(),
            filename: None,
        };
        index.record("gone", &meta, None, false).await.unwrap();
        assert_eq!(
            index.stores().await.unwrap(),
            ["default", "gone", "objects"]
        );
        assert_eq!(
            super::delete_store_statement("gone"),
            "DELETE FROM brocanth_files WHERE store = 'gone'"
        );
        assert_eq!(all(&index, "gone").await.len(), 1);
    });
}

/// Every shard, `objects/00/` to `objects/ff/`, is listed: a run finds
/// each of many objects at random addresses, and no other.
#[test]
fn the_shards_cover_the_whole_layout() {
    with_db("reconcile_shards", async |db| {
        let index = db.index().await;
        let dir = tempfile::tempdir().unwrap();
        let disk = LocalDisk::open(dir.path()).unwrap();
        for n in 0..300 {
            let key = ObjectKey::random().unwrap();
            disk.put_at(&key, format!("{n}").as_bytes(), &ObjectInfo::new())
                .await
                .unwrap();
        }
        let report = reconcile(
            &index,
            "default",
            &Inventory::disk(dir.path()).unwrap(),
            &disk,
            Mode::default(),
        )
        .await
        .unwrap();
        assert_eq!((report.objects, report.unrecorded), (300, 300), "{report}");
    });
}

#[test]
fn the_reconcile_lists_a_postgres_store_from_its_table() {
    with_db("reconcile_postgres", async |db| {
        let index = db.index().await;
        let pg = crate::PgStorage::from_pool(db.db.pool().clone());
        pg.migrate().await.unwrap();
        let pool = pg.pool().clone();
        reconciles(&index, "default", Arc::new(pg), Inventory::postgres(pool)).await;
    });
}

/// A prefix of its own, under the bucket the conformance runs name.
#[cfg(any(feature = "s3", feature = "gcs", feature = "azure"))]
fn run_prefix() -> String {
    format!("index-{}", &ObjectKey::random().unwrap().to_hex()[..16])
}

#[cfg(feature = "s3")]
#[test]
fn the_reconcile_lists_an_s3_bucket_by_shard() {
    use crate::cloud::{CloudBucket, S3Config};
    use crate::tests::cloud::{target, Target};
    let Some(Target {
        endpoint,
        user,
        bucket,
    }) = target("BROCANTH_STORAGE_TEST_S3")
    else {
        skip("reconcile_s3 (and BROCANTH_STORAGE_TEST_S3)");
        return;
    };
    with_db("reconcile_s3", async |db| {
        let index = db.index().await;
        let b = Arc::new(
            CloudBucket::s3(&S3Config {
                bucket,
                region: "us-east-1".into(),
                endpoint: Some(endpoint),
                path_style: true,
                access_key_id: user.as_ref().map(|u| u.0.clone()),
                secret_access_key: user.as_ref().map(|u| u.1.clone()),
                session_token: None,
                prefix: Some(run_prefix()),
                ..S3Config::default()
            })
            .expect("a client"),
        );
        let objects = ObjectStorage::new(b.clone()).with_max_object_bytes(4096);
        // The decorator over a bucket keeps the contract too.
        storage(
            Arc::new(Indexed::new(objects.clone(), "conformance", index.clone())),
            Can {
                limit: Some(4096),
                signs: true,
                fetch: None,
                big: false,
                create_only: true,
                verifies: true,
                disposition: true,
                copies: true,
            },
        )
        .await;
        reconciles(&index, "default", Arc::new(objects), Inventory::bucket(b)).await;
    });
}

/// An Azure container lists through its bucket too (§11 of
/// `docs/object-storage.md`): the decorator keeps the contract over it, and
/// the reconcile reads it shard by shard.
#[cfg(feature = "azure")]
#[test]
fn the_reconcile_lists_an_azure_container_by_shard() {
    use crate::cloud::CloudBucket;
    use crate::tests::azure::{config, create_container};
    use crate::tests::cloud::target;
    let Some(t) = target("BROCANTH_STORAGE_TEST_AZURE") else {
        skip("reconcile_azure (and BROCANTH_STORAGE_TEST_AZURE)");
        return;
    };
    with_db("reconcile_azure", async |db| {
        create_container(&t).await;
        let index = db.index().await;
        let b = Arc::new(CloudBucket::azure(&config(&t, Some(run_prefix()))).expect("a client"));
        let objects = ObjectStorage::new(b.clone()).with_max_object_bytes(4096);
        storage(
            Arc::new(Indexed::new(objects.clone(), "conformance", index.clone())),
            Can {
                limit: Some(4096),
                signs: true,
                fetch: None,
                big: false,
                create_only: true,
                verifies: false,
                disposition: true,
                copies: true,
            },
        )
        .await;
        reconciles(&index, "default", Arc::new(objects), Inventory::bucket(b)).await;
    });
}

#[cfg(feature = "gcs")]
#[test]
fn the_reconcile_lists_a_gcs_bucket_by_shard() {
    use crate::cloud::{CloudBucket, GcsConfig};
    use crate::tests::cloud::{target, Target};
    let Some(Target {
        endpoint, bucket, ..
    }) = target("BROCANTH_STORAGE_TEST_GCS")
    else {
        skip("reconcile_gcs (and BROCANTH_STORAGE_TEST_GCS)");
        return;
    };
    with_db("reconcile_gcs", async |db| {
        // The emulator takes a bucket with no credential.
        let made = reqwest::Client::new()
            .post(format!("{endpoint}/storage/v1/b?project=brocanth"))
            .header("content-type", "application/json")
            .body(format!(r#"{{"name":"{bucket}"}}"#))
            .send()
            .await
            .expect("the emulator answers");
        assert!(made.status().is_success() || made.status().as_u16() == 409);
        let index = db.index().await;
        let b = Arc::new(
            CloudBucket::gcs(&GcsConfig {
                bucket,
                credentials: None,
                endpoint: Some(endpoint),
                prefix: Some(run_prefix()),
            })
            .expect("a client"),
        );
        reconciles(
            &index,
            "default",
            Arc::new(ObjectStorage::new(b.clone())),
            Inventory::bucket(b),
        )
        .await;
    });
}

/// Moves the last put of every row of `store` back by `hours`.
async fn age(db: &Scoped, hours: u32) {
    sqlx::raw_sql(AssertSqlSafe(format!(
        "UPDATE {}.brocanth_files SET put_at = put_at - interval '{hours} hours'",
        db.schema
    )))
    .execute(&db.admin)
    .await
    .unwrap();
}

/// The sweep (D66 to D68): off until `sweep_after` is set, at least an
/// hour; a report first; then each unclaimed, written row older than
/// `sweep_after` goes with its object and its variants. A claimed row, a
/// backfilled row, a fresh row and a row put again stay.
#[test]
fn the_sweep_deletes_only_the_uploads_no_record_claimed_in_time() {
    with_db("index_sweep", async |db| {
        let index = db.index().await;
        let dir = tempfile::tempdir().unwrap();
        let store = index.wrap(
            "default",
            Arc::new(LocalDisk::open(dir.path()).unwrap()),
            None,
        );
        let said = index.sweep("default", false).await.unwrap_err().to_string();
        assert!(
            said.contains("sweep is off") && said.contains("help:"),
            "{said}"
        );
        index.set_sweep_after(std::time::Duration::from_secs(60));
        let said = index.sweep("default", false).await.unwrap_err().to_string();
        assert!(
            said.contains("under the hour") && said.contains("help:"),
            "{said}"
        );
        index.set_sweep_after(std::time::Duration::from_secs(3600));
        let said = index.sweep("public", false).await.unwrap_err().to_string();
        assert!(said.contains("no store `public`"), "{said}");

        let put = |bytes: &'static [u8]| {
            let store = Arc::clone(&store);
            async move { store.put(bytes, &ObjectInfo::new()).await.unwrap() }
        };
        let abandoned = put(b"abandoned").await;
        let claimed = put(b"claimed").await;
        let again = put(b"put again").await;
        let spec = VariantSpec::parse("150x150t").unwrap();
        store.put_variant(&abandoned, spec, b"thumb").await.unwrap();
        // A backfilled row: the reconcile's, owner and time unknown.
        let backfilled = put(b"backfilled").await;
        let meta = store.meta(&backfilled).await.unwrap();
        index.forget("default", &backfilled).await.unwrap();
        assert!(index.record("default", &meta, None, true).await.unwrap());

        assert!(index.claim("default", &claimed).await.unwrap());
        assert!(
            index.claim("default", &claimed).await.unwrap(),
            "idempotent"
        );
        age(db, 2).await;
        // A second put of the same bytes moves its last put to now: the
        // form that sent it is still being filled.
        assert_eq!(put(b"put again").await, again);
        let fresh = put(b"fresh").await;

        let report = index.sweep("default", false).await.unwrap();
        assert_eq!((report.unclaimed, report.deleted), (1, 0), "{report}");
        assert_eq!(report.bytes, b"abandoned".len() as u64);
        assert!(
            store.exists(&abandoned).await.unwrap(),
            "a report deletes nothing"
        );

        let report = index.sweep("default", true).await.unwrap();
        assert_eq!(report.deleted, 1, "{report}");
        assert!(!store.exists(&abandoned).await.unwrap());
        assert_eq!(store.get_variant(&abandoned, spec).await.unwrap(), None);
        for kept in [claimed, again, backfilled, fresh] {
            assert!(store.exists(&kept).await.unwrap());
        }
        assert_eq!(all(&index, "default").await.len(), 4);
        // A claim of a swept file says no: the record must not keep it.
        assert!(!index.claim("default", &abandoned).await.unwrap());
    });
}

/// A claim of a row whose object is gone says no, and the row goes.
#[test]
fn a_claim_of_a_row_with_no_object_says_no() {
    with_db("index_claim_missing", async |db| {
        let index = db.index().await;
        let dir = tempfile::tempdir().unwrap();
        let disk = Arc::new(LocalDisk::open(dir.path()).unwrap());
        let store = index.wrap("default", disk.clone(), None);
        let key = store.put(PNG, &ObjectInfo::new()).await.unwrap();
        disk.delete(&key).await.unwrap();
        assert!(!index.claim("default", &key).await.unwrap());
        assert!(all(&index, "default").await.is_empty());
    });
}

/// A table from before the sweep gains its columns, and each row it held
/// counts as claimed: the sweep never takes it (D68).
#[test]
fn a_table_from_before_the_sweep_keeps_its_rows_from_the_sweep() {
    with_db("index_upgrade", async |db| {
        sqlx::raw_sql(AssertSqlSafe(format!(
            "CREATE TABLE {s}.brocanth_files (
                id bigserial PRIMARY KEY, store text NOT NULL,
                address bytea NOT NULL CHECK (octet_length(address) = 32),
                size bigint NOT NULL, content_type text NOT NULL, filename text,
                owner text, created_at timestamptz NOT NULL DEFAULT now(),
                backfilled boolean NOT NULL DEFAULT false, UNIQUE (store, address));
             INSERT INTO {s}.brocanth_files (store, address, size, content_type, created_at)
             VALUES ('default', decode(repeat('ab', 32), 'hex'), 1, 'text/plain',
                     now() - interval '3 days');",
            s = db.schema
        )))
        .execute(&db.admin)
        .await
        .unwrap();
        let index = db.index().await;
        index.migrate().await.expect("a second run changes nothing");
        index.set_sweep_after(std::time::Duration::from_secs(3600));
        let dir = tempfile::tempdir().unwrap();
        index.wrap(
            "default",
            Arc::new(LocalDisk::open(dir.path()).unwrap()),
            None,
        );
        let report = index.sweep("default", true).await.unwrap();
        assert_eq!((report.unclaimed, report.deleted), (0, 0), "{report}");
        assert_eq!(all(&index, "default").await.len(), 1);
    });
}

/// A page counts the rows its filters match, on every page, up to the
/// cap (D70). A change of owner moves a row between owners (D69).
#[test]
fn a_page_counts_its_matches_up_to_the_cap() {
    with_db("index_total", async |db| {
        let index = db.index().await;
        for i in 0..3u8 {
            let meta = ObjectMeta {
                key: ObjectKey::from_bytes([i; 32]),
                size: 1,
                content_type: ContentType::parse("text/plain").unwrap(),
                filename: None,
            };
            index
                .record(
                    "default",
                    &meta,
                    Some(if i == 0 { "ada" } else { "bob" }),
                    false,
                )
                .await
                .unwrap();
        }
        let page = |owner: Option<&str>, limit: u32| {
            let index = index.clone();
            let query = FilesQuery {
                owner: owner.map(str::to_string),
                limit,
                ..FilesQuery::default()
            };
            async move { index.page("default", &query, None, None).await.unwrap() }
        };
        let first = page(None, 2).await;
        assert_eq!((first.total, first.more, first.rows.len()), (3, false, 2));
        assert_eq!(page(Some("bob"), 1).await.total, 2);
        let id = page(Some("ada"), 1).await.rows[0].id;
        assert!(index.set_owner("default", id, Some("bob")).await.unwrap());
        assert_eq!(page(Some("bob"), 1).await.total, 3);
        assert!(!index.set_owner("default", 999_999, None).await.unwrap());

        sqlx::raw_sql(AssertSqlSafe(format!(
            "INSERT INTO {}.brocanth_files (store, address, size, content_type)
             SELECT 'default', sha256(int4send(n)), 1, 'text/plain'
             FROM generate_series(1, {}) AS n",
            db.schema,
            super::COUNT_CAP
        )))
        .execute(&db.admin)
        .await
        .unwrap();
        let capped = page(None, 1).await;
        assert_eq!((capped.total, capped.more), (super::COUNT_CAP, true));
    });
}
