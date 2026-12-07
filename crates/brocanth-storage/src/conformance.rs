//! The conformance suites: what every backend must do, run against every
//! backend.
//!
//! [`storage`] holds a [`Storage`] to the content-addressed contract;
//! [`bucket`] holds a [`Bucket`] to the raw one. A backend is correct when
//! both pass on it, so a new backend adds a runner and no case.
//! `docs/object-storage.md` §7 has the table of who runs what, and when.
//!
//! Each run works under its own addresses and its own prefix, so one
//! server serves parallel runs with no cleanup between them.

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;

use crate::bucket::{
    Body, Bucket, ByteRange, ByteStream, ObjectPath, PutOptions, SignedGet, SignedMethod,
};
use crate::error::StorageError;
use crate::key::ObjectKey;
use crate::meta::{ContentType, ObjectInfo};
use crate::spec::VariantSpec;
use crate::storage::Storage;
use crate::sweep::{sweep_variants, ServedVariants, VariantInventory};

/// Reads and writes a signed URL, for the backends that sign. A test
/// passes one built on `reqwest`; the disk passes none.
pub trait Fetch: Sync {
    /// `GET url`, answering the body, or an error with the status.
    fn get<'a>(&'a self, url: &'a str) -> crate::conformance::Fut<'a, Result<Vec<u8>, String>>;
    /// `PUT url` with `body`.
    fn put<'a>(
        &'a self,
        url: &'a str,
        body: Vec<u8>,
    ) -> crate::conformance::Fut<'a, Result<(), String>>;
    /// `method url`, answering the status, the headers and the body
    /// whatever the status.
    fn send<'a>(
        &'a self,
        method: &'a str,
        url: &'a str,
    ) -> crate::conformance::Fut<'a, Result<Fetched, String>>;
}

/// What [`Fetch::send`] answers.
#[derive(Debug)]
pub struct Fetched {
    /// The status code.
    pub status: u16,
    /// The headers, names lowercased.
    pub headers: Vec<(String, String)>,
    /// The body.
    pub body: Vec<u8>,
}

impl Fetched {
    /// The first value of a header.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }
}

/// A boxed future, for [`Fetch`].
pub type Fut<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

/// What a backend can do beyond the common contract.
pub struct Can<'a> {
    /// The store refuses an object past this many bytes; the suite stores
    /// one byte past it.
    pub limit: Option<u64>,
    /// The store signs URLs. With a fetcher, the suite reads (and for a
    /// bucket, writes) through them; without one it checks only that a URL
    /// comes back.
    pub signs: bool,
    /// Reads a signed URL back.
    pub fetch: Option<&'a dyn Fetch>,
    /// Puts a body large enough to go up in parts.
    pub big: bool,
    /// The server honours a create-only put. Every real service does; the
    /// GCS emulator ignores `ifGenerationMatch`, so its run says `false`
    /// and the suite checks only that the put succeeds on a free path.
    pub create_only: bool,
    /// The server checks a signed URL: its signature, its expiry and its
    /// method. MinIO does; the GCS emulator checks none of them, so its run
    /// says `false` and the suite reads the URL instead.
    pub verifies: bool,
    /// The server keeps a stored `Content-Disposition` and answers it on a
    /// `head`. S3 does, and real GCS; the emulator drops it from an
    /// XML-API put, and a disk keeps none.
    pub disposition: bool,
    /// A copy keeps the media type and the metadata. Every backend does,
    /// real GCS included (the XML API copies them unless told not to);
    /// the GCS emulator drops them, so its run says `false`, and the
    /// suite checks only the bytes of a copy there, and of a streamed put,
    /// which is published by a copy (D73).
    pub copies: bool,
}

/// The query of a URL as decoded pairs.
fn query_pairs(url: &str) -> Vec<(String, String)> {
    let query = url.split_once('?').map_or("", |(_, q)| q);
    let decode = |s: &str| {
        let bytes = s.as_bytes();
        let mut out = Vec::with_capacity(bytes.len());
        let mut i = 0;
        while i < bytes.len() {
            match bytes[i] {
                b'+' => out.push(b' '),
                b'%' if i + 2 < bytes.len() => {
                    let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("zz");
                    match u8::from_str_radix(hex, 16) {
                        Ok(b) => {
                            out.push(b);
                            i += 2;
                        }
                        Err(_) => out.push(b'%'),
                    }
                }
                b => out.push(b),
            }
            i += 1;
        }
        String::from_utf8_lossy(&out).into_owned()
    };
    query
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|pair| {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            (decode(k), decode(v))
        })
        .collect()
}

/// The decoded value of one query parameter, by name, any case. An
/// override goes by its S3 and GCS name, and an Azure SAS names it `rsct`
/// or `rscd`: either is taken.
fn query_value(url: &str, name: &str) -> Option<String> {
    query_pairs(url)
        .into_iter()
        .find(|(k, _)| named(k, name))
        .map(|(_, v)| v)
}

/// `key` is `name`, or the Azure SAS name of the override `name`.
fn named(key: &str, name: &str) -> bool {
    let azure = match name {
        "response-content-type" => "rsct",
        "response-content-disposition" => "rscd",
        other => other,
    };
    key.eq_ignore_ascii_case(name) || key.eq_ignore_ascii_case(azure)
}

/// The URL with one query parameter taken out: what a bearer who wants the
/// object rendered would try.
fn without_param(url: &str, name: &str) -> String {
    let Some((base, query)) = url.split_once('?') else {
        return url.to_string();
    };
    let kept: Vec<&str> = query
        .split('&')
        .filter(|pair| !named(pair.split('=').next().unwrap_or(""), name))
        .collect();
    format!("{base}?{}", kept.join("&"))
}

/// A PNG header and some bytes no other run stores.
fn unique_png(what: &str) -> Vec<u8> {
    let key = ObjectKey::random().expect("randomness");
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    out.extend_from_slice(format!("conformance {what} {key}").as_bytes());
    out
}

/// The `Storage` contract.
pub async fn storage(store: Arc<dyn Storage>, can: Can<'_>) {
    // put, get, meta: the type from the bytes, the name defanged.
    let body = unique_png("round trip");
    let about = ObjectInfo::new()
        .with_filename("../ünï cødé%41.png")
        .with_declared_type("text/html");
    let key = store.put(&body, &about).await.expect("put");
    assert_eq!(store.get(&key).await.expect("get"), body);
    let meta = store.meta(&key).await.expect("meta");
    assert_eq!(meta.key, key);
    assert_eq!(meta.size, body.len() as u64);
    assert_eq!(
        meta.content_type.as_str(),
        "image/png",
        "sniffed, not declared"
    );
    assert_eq!(
        meta.filename.as_ref().map(|f| f.as_str()),
        Some("ünï cødé%41.png")
    );
    assert!(store.exists(&key).await.expect("exists"));

    // A second put of the same bytes: same address, the first metadata.
    let again = store
        .put(
            &body,
            &ObjectInfo::new()
                .with_filename("other.png")
                .with_declared_type("application/pdf"),
        )
        .await
        .expect("second put");
    assert_eq!(again, key);
    assert_eq!(
        store.meta(&key).await.expect("meta").filename,
        meta.filename
    );

    // A declared type is believed only when the bytes say nothing.
    let text = format!("plain {}", ObjectKey::random().unwrap()).into_bytes();
    let k = store
        .put(&text, &ObjectInfo::new().with_declared_type("text/html"))
        .await
        .expect("put text");
    let ct = store.meta(&k).await.expect("meta").content_type;
    assert!(!ct.is_safe_to_inline(), "{ct} must not be served inline");
    store.delete(&k).await.expect("delete");

    // put_at a random address.
    let random = ObjectKey::random().unwrap();
    store
        .put_at(&random, b"at a random address", &ObjectInfo::new())
        .await
        .expect("put_at");
    assert_eq!(store.get(&random).await.unwrap(), b"at a random address");

    // Ranges.
    let r = |s, e| ByteRange::new(s, e).unwrap();
    assert_eq!(store.get_range(&random, r(3, 9)).await.unwrap(), b"a rand");
    assert_eq!(
        store.get_range(&random, ByteRange::from(12)).await.unwrap(),
        b"address"
    );
    assert_eq!(
        store.get_range(&random, r(12, 500)).await.unwrap(),
        b"address"
    );
    assert!(matches!(
        store.get_range(&random, ByteRange::from(19)).await,
        Err(StorageError::InvalidRange)
    ));

    // Missing.
    let missing = ObjectKey::random().unwrap();
    assert!(!store.exists(&missing).await.unwrap());
    assert!(matches!(
        store.get(&missing).await,
        Err(StorageError::NotFound)
    ));
    assert!(matches!(
        store.meta(&missing).await,
        Err(StorageError::NotFound)
    ));
    assert!(matches!(
        store.get_range(&missing, r(0, 1)).await,
        Err(StorageError::NotFound)
    ));
    assert_eq!(
        store
            .get_variant(&missing, VariantSpec::parse("10x10").unwrap())
            .await
            .unwrap(),
        None
    );

    // Variants: refused for a missing object, kept, and gone with it.
    let spec = VariantSpec::parse("300x200t").unwrap();
    let other = VariantSpec::parse("150x150").unwrap();
    assert!(matches!(
        store.put_variant(&missing, spec, b"x").await,
        Err(StorageError::NotFound)
    ));
    assert_eq!(store.get_variant(&key, spec).await.unwrap(), None);
    store
        .put_variant(&key, spec, b"small")
        .await
        .expect("put variant");
    store
        .put_variant(&key, spec, b"small")
        .await
        .expect("again");
    store
        .put_variant(&key, other, b"smaller")
        .await
        .expect("other");
    assert_eq!(
        store.get_variant(&key, spec).await.unwrap().unwrap(),
        b"small"
    );
    // A variant is named by its cache name (`docs/image-variants.md`
    // D117): a format and a quality each name another variant.
    let jpeg = spec.with_format(Some(crate::spec::VariantFormat::Jpeg));
    let q70 = jpeg.with_quality(Some(crate::spec::Quality::new(70).unwrap()));
    let q71 = jpeg.with_quality(Some(crate::spec::Quality::new(71).unwrap()));
    store.put_variant(&key, q70, b"q70").await.expect("q70");
    assert_eq!(store.get_variant(&key, q70).await.unwrap().unwrap(), b"q70");
    assert_eq!(store.get_variant(&key, q71).await.unwrap(), None);
    assert_eq!(store.get_variant(&key, jpeg).await.unwrap(), None);
    assert_eq!(
        store.get_variant(&key, spec).await.unwrap().unwrap(),
        b"small"
    );
    // The listing: each variant by cache name, with its size, sorted
    // (`docs/image-variants.md` D121).
    let listed = store.variants(&key).await.expect("variants");
    let mut want = vec![
        (spec.cache_name(), 5),
        (other.cache_name(), 7),
        (q70.cache_name(), 3),
    ];
    want.sort();
    let got: Vec<(String, u64)> = listed.into_iter().map(|v| (v.name, v.size)).collect();
    assert_eq!(got, want);
    assert!(store.variants(&missing).await.unwrap().is_empty());
    // The drop keeps what `keep` accepts, and the object stays.
    let q70_name = q70.cache_name();
    assert_eq!(
        store
            .drop_variants(&key, &|name| name == q70_name)
            .await
            .expect("drop variants"),
        2
    );
    assert_eq!(store.get_variant(&key, spec).await.unwrap(), None);
    assert_eq!(store.get_variant(&key, other).await.unwrap(), None);
    assert_eq!(store.get_variant(&key, q70).await.unwrap().unwrap(), b"q70");
    let names: Vec<String> = store
        .variants(&key)
        .await
        .unwrap()
        .into_iter()
        .map(|v| v.name)
        .collect();
    assert_eq!(names, vec![q70_name.clone()]);
    assert!(store.exists(&key).await.unwrap(), "the object stays");
    assert_eq!(store.drop_variants(&missing, &|_| false).await.unwrap(), 0);
    // A dropped variant is written again, as on a first render.
    store
        .put_variant(&key, spec, b"small")
        .await
        .expect("again");
    store.delete(&key).await.expect("delete");
    assert!(!store.exists(&key).await.unwrap());
    assert!(store.variants(&key).await.unwrap().is_empty());
    assert_eq!(store.get_variant(&key, spec).await.unwrap(), None);
    assert_eq!(store.get_variant(&key, other).await.unwrap(), None);
    assert_eq!(store.get_variant(&key, q70).await.unwrap(), None);
    store.delete(&key).await.expect("delete is idempotent");

    // The limit, refused before anything is stored.
    if let Some(limit) = can.limit {
        let mut big = unique_png("too large");
        big.resize(limit as usize + 1, b'x');
        match store.put(&big, &ObjectInfo::new()).await {
            Err(StorageError::TooLarge { size, limit: l }) => {
                assert_eq!(l, limit);
                assert_eq!(size, limit + 1);
            }
            other => panic!("expected TooLarge, got {other:?}"),
        }
        // A stream stops at the store's own limit when the caller's is
        // higher.
        let pieces = vec![big[..100].to_vec(), big[100..].to_vec()];
        match store
            .put_stream(stream_of(pieces, false), &ObjectInfo::new(), u64::MAX)
            .await
        {
            Err(StorageError::TooLarge { limit: l, .. }) => assert_eq!(l, limit),
            other => panic!("expected TooLarge from a stream, got {other:?}"),
        }
    }

    // Signed URLs carry the download rule (D29): a non-image as an
    // attachment of type `octet-stream`, a sniffed image inline as its type.
    assert!(!can.signs || store.can_sign());
    let url = store
        .signed_url(&random, Duration::from_secs(60))
        .await
        .expect("signed url");
    let png = unique_png("signed");
    let png_key = store
        .put(&png, &ObjectInfo::new().with_filename("p.png"))
        .await
        .expect("put png");
    let png_url = store
        .signed_url(&png_key, Duration::from_secs(60))
        .await
        .expect("signed url of a png");
    if can.signs {
        let url = url.expect("this backend signs");
        assert!(url.starts_with("http"), "a signed URL is a URL");
        assert_eq!(
            query_value(&url, "response-content-type").as_deref(),
            Some("application/octet-stream")
        );
        assert_eq!(
            query_value(&url, "response-content-disposition").as_deref(),
            Some("attachment; filename=\"download\"")
        );
        let png_url = png_url.expect("this backend signs");
        assert_eq!(
            query_value(&png_url, "response-content-type").as_deref(),
            Some("image/png")
        );
        assert_eq!(query_value(&png_url, "response-content-disposition"), None);
        if let Some(fetch) = can.fetch {
            assert_eq!(
                fetch.get(&url).await.expect("fetch"),
                b"at a random address"
            );
            if can.verifies {
                let got = fetch.send("GET", &url).await.expect("fetch");
                assert_eq!(got.status, 200);
                assert_eq!(got.header("content-type"), Some("application/octet-stream"));
                assert_eq!(
                    got.header("content-disposition"),
                    Some("attachment; filename=\"download\"")
                );
                let got = fetch.send("GET", &png_url).await.expect("fetch");
                assert_eq!(got.status, 200);
                assert_eq!(got.header("content-type"), Some("image/png"));
                assert_eq!(got.body, png);
            }
        }
        assert!(matches!(
            store.signed_url(&missing, Duration::from_secs(60)).await,
            Err(StorageError::NotFound)
        ));
        let origin = store
            .signing_origin()
            .await
            .expect("signs a probe")
            .expect("an origin");
        assert!(url.starts_with(&origin), "{url} is not under {origin}");
    } else {
        assert_eq!(url, None);
        assert_eq!(png_url, None);
        assert_eq!(store.signing_origin().await.expect("answers"), None);
    }
    store.delete(&png_key).await.unwrap();
    store.delete(&random).await.unwrap();
}

/// Writes a variant under any name, as an older build or a crash would
/// have left it: a test plants what `put_variant` cannot write.
async fn plant(inventory: &VariantInventory, key: &ObjectKey, name: &str, bytes: &[u8]) {
    match inventory {
        VariantInventory::Bucket(bucket) => {
            let hex = key.to_hex();
            let path = ObjectPath::parse(&format!(
                "variants/{}/{}/{hex}/{name}",
                &hex[0..2],
                &hex[2..4]
            ))
            .expect("a variant path");
            bucket
                .put(
                    &path,
                    Bytes::copy_from_slice(bytes).into(),
                    PutOptions::new(),
                )
                .await
                .expect("plant a variant");
        }
        #[cfg(feature = "postgres")]
        VariantInventory::Postgres(pool) => {
            sqlx::query(
                "INSERT INTO brocanth_object_variants (key, spec, content) VALUES ($1, $2, $3)",
            )
            .bind(&key.as_bytes()[..])
            .bind(name)
            .bind(bytes)
            .execute(pool)
            .await
            .expect("plant a variant");
        }
    }
}

/// The sweep of one whole store (`docs/image-variants.md` D121, D147):
/// the report drops nothing; `apply` drops the names of an old render
/// revision, the specs no route serves and, where the backend can hold
/// one, the variants of an object that is gone; it keeps what the routes
/// serve. `store` must be this run's alone: the sweep reads all of it.
pub async fn sweep(store: Arc<dyn Storage>) {
    let inventory = store.variant_inventory().expect("an inventory");
    let orphans = matches!(inventory, VariantInventory::Bucket(_));
    let served_spec = VariantSpec::parse("300x200t")
        .unwrap()
        .with_format(Some(crate::spec::VariantFormat::Jpeg));
    let removed_spec = VariantSpec::parse("600x600f").unwrap();
    let served = ServedVariants::new([served_spec]);

    let key = store
        .put(&unique_png("sweep"), &ObjectInfo::new())
        .await
        .expect("put");
    store.put_variant(&key, served_spec, b"kept").await.unwrap();
    store
        .put_variant(&key, removed_spec, b"removed")
        .await
        .unwrap();
    // A name of render revision 1: the spec alone (D117).
    plant(&inventory, &key, "300x200t.jpeg", b"rev1").await;
    let gone = ObjectKey::random().unwrap();
    if orphans {
        plant(&inventory, &gone, &served_spec.cache_name(), b"orphan").await;
    }

    let report = sweep_variants("run", store.as_ref(), &served, false)
        .await
        .expect("a report");
    assert_eq!(report.objects, 1 + u64::from(orphans), "{report}");
    assert_eq!(report.variants, 3 + u64::from(orphans), "{report}");
    assert_eq!(report.old_revision, 1, "{report}");
    assert_eq!(report.not_served, 1, "{report}");
    assert_eq!(report.orphaned, u64::from(orphans), "{report}");
    assert_eq!(report.stale_bytes, 4 + 7 + 6 * u64::from(orphans));
    assert_eq!(report.dropped, 0);
    assert!(report.to_string().starts_with("run: "), "{report}");
    assert_eq!(
        store.variants(&key).await.unwrap().len(),
        3,
        "the report deletes nothing"
    );

    let applied = sweep_variants("run", store.as_ref(), &served, true)
        .await
        .expect("a sweep");
    assert_eq!(applied.dropped, applied.stale(), "{applied}");
    assert_eq!(applied.dropped, 2 + u64::from(orphans), "{applied}");
    let names: Vec<String> = store
        .variants(&key)
        .await
        .unwrap()
        .into_iter()
        .map(|v| v.name)
        .collect();
    assert_eq!(names, vec![served_spec.cache_name()]);
    assert_eq!(
        store.get_variant(&key, served_spec).await.unwrap().unwrap(),
        b"kept"
    );
    assert!(store.variants(&gone).await.unwrap().is_empty());

    let again = sweep_variants("run", store.as_ref(), &served, false)
        .await
        .unwrap();
    assert_eq!((again.variants, again.stale()), (1, 0), "{again}");
    store.delete(&key).await.unwrap();
}

/// What a cloud put stores beside the bytes (D31): a non-image carries
/// `Content-Disposition: attachment`, a sniffed image none. Read back with
/// the bucket's `head`.
#[cfg(any(feature = "s3", feature = "azure"))]
pub async fn stored_disposition(store: &crate::objects::ObjectStorage) {
    let text = format!("<html>{}</html>", ObjectKey::random().unwrap()).into_bytes();
    let k = store
        .put(
            &text,
            &ObjectInfo::new()
                .with_filename("page.html")
                .with_declared_type("text/html"),
        )
        .await
        .expect("put html");
    let head = store
        .bucket()
        .head(&crate::objects::object_path(&k))
        .await
        .expect("head");
    assert_eq!(
        head.content_disposition.as_deref(),
        Some("attachment; filename=\"page.html\"")
    );
    let png = unique_png("disposition");
    let p = store.put(&png, &ObjectInfo::new()).await.expect("put png");
    let head = store
        .bucket()
        .head(&crate::objects::object_path(&p))
        .await
        .expect("head");
    assert_eq!(head.content_disposition, None);
    store.delete(&k).await.unwrap();
    store.delete(&p).await.unwrap();
}

fn path(base: &str, rest: &str) -> ObjectPath {
    ObjectPath::parse(&format!("{base}/{rest}")).expect("a test path")
}

/// The text a [`failing`] stream fails with.
const STREAM_FAULT: &str = "the client sent a broken chunk";

/// A stream of `parts`, then, with `fail`, an error.
fn stream_of(parts: Vec<Vec<u8>>, fail: bool) -> ByteStream {
    struct Chunks(std::vec::IntoIter<Vec<u8>>, bool);
    impl futures_core::Stream for Chunks {
        type Item = Result<Bytes, StorageError>;
        fn poll_next(
            mut self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Option<Self::Item>> {
            std::task::Poll::Ready(match self.0.next() {
                Some(c) => Some(Ok(Bytes::from(c))),
                None if self.1 => {
                    self.1 = false;
                    Some(Err(StorageError::backend(STREAM_FAULT)))
                }
                None => None,
            })
        }
    }
    Box::pin(Chunks(parts.into_iter(), fail))
}

fn chunks(parts: Vec<Vec<u8>>) -> Body {
    Body::Stream(stream_of(parts, false))
}

/// `bytes` cut in pieces of odd sizes that cycle: no piece lines up with a
/// part, a sniff window or a disk chunk.
fn odd_pieces(bytes: &[u8]) -> Vec<Vec<u8>> {
    const SIZES: [usize; 6] = [3, 65_537, 1, 1_000_003, 509, 131_071];
    let mut out = Vec::new();
    let mut at = 0;
    for size in SIZES.iter().cycle() {
        if at >= bytes.len() {
            break;
        }
        let end = (at + size).min(bytes.len());
        out.push(bytes[at..end].to_vec());
        at = end;
    }
    out
}

/// Reads a whole stream.
async fn drain(mut body: ByteStream) -> Result<Vec<u8>, StorageError> {
    let mut out = Vec::new();
    while let Some(chunk) = crate::bucket::next(&mut body).await {
        out.extend_from_slice(&chunk?);
    }
    Ok(out)
}

/// Nothing is left under the staging prefix of the bucket below an
/// `ObjectStorage`.
async fn no_staging(below: Option<&Arc<dyn Bucket>>) {
    if let Some(b) = below {
        let left = b.list(crate::objects::STAGING_PREFIX).await.expect("list");
        assert!(left.is_empty(), "staging objects stayed: {left:?}");
    }
}

/// The streaming half of the `Storage` contract (`docs/object-storage.md`
/// §13.8). `store` takes objects of `big` megabytes when `can.big`; the
/// caller's limits here are the streams' own. `below` is the bucket under
/// an `ObjectStorage`, to check the staging prefix and the stored
/// disposition.
pub async fn storage_streams(
    store: Arc<dyn Storage>,
    below: Option<Arc<dyn Bucket>>,
    can: Can<'_>,
) {
    const NO_LIMIT: u64 = u64::MAX;

    // A stream in odd pieces gets the address `put` gives the same bytes:
    // 20 MiB, so a cloud puts it in parts, where the backend can.
    let size = if can.big {
        20 * 1024 * 1024
    } else {
        300 * 1024
    };
    let mut bytes = unique_png("a large stream");
    let mut n: u32 = 0;
    while bytes.len() < size {
        n = n.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        bytes.extend_from_slice(&n.to_le_bytes());
    }
    bytes.truncate(size);
    let about = ObjectInfo::new().with_filename("first.png");
    let key = store
        .put_stream(stream_of(odd_pieces(&bytes), false), &about, NO_LIMIT)
        .await
        .expect("put_stream");
    let meta = store.meta(&key).await.expect("meta");
    assert_eq!(meta.size, size as u64);
    if can.copies {
        assert_eq!(meta.content_type.as_str(), "image/png");
    }
    let opened = store.open(&key, None).await.expect("open");
    assert_eq!(opened.range, 0..size as u64);
    if can.copies {
        assert_eq!(opened.meta, meta);
    }
    assert_eq!(opened.meta.size, meta.size);
    assert!(
        drain(opened.body).await.expect("read") == bytes,
        "the bytes come back"
    );
    no_staging(below.as_ref()).await;

    // The same bytes again: the same address, and the first filename.
    let again = store
        .put_stream(
            stream_of(odd_pieces(&bytes), false),
            &ObjectInfo::new().with_filename("second.png"),
            NO_LIMIT,
        )
        .await
        .expect("a second put_stream");
    assert_eq!(again, key);
    if can.copies {
        assert_eq!(
            store.meta(&key).await.unwrap().filename.unwrap().as_str(),
            "first.png"
        );
    }
    // And `put` of them finds the same address.
    assert_eq!(store.put(&bytes, &ObjectInfo::new()).await.unwrap(), key);
    no_staging(below.as_ref()).await;
    store.delete(&key).await.unwrap();
    drop(bytes);

    // Open with ranges.
    let small = format!("0123456789 {}", ObjectKey::random().unwrap()).into_bytes();
    let k = store
        .put_stream(
            stream_of(vec![small.clone()], false),
            &ObjectInfo::new(),
            4096,
        )
        .await
        .expect("put a small stream");
    let r = |s, e| ByteRange::new(s, e).unwrap();
    let opened = store.open(&k, Some(r(3, 9))).await.expect("bounded");
    assert_eq!(opened.range, 3..9);
    assert_eq!(opened.meta.size, small.len() as u64);
    assert_eq!(drain(opened.body).await.unwrap(), b"345678");
    let opened = store
        .open(&k, Some(ByteRange::from(5)))
        .await
        .expect("open");
    assert_eq!(opened.range, 5..small.len() as u64);
    assert_eq!(drain(opened.body).await.unwrap(), &small[5..]);
    let opened = store.open(&k, Some(r(8, 5000))).await.expect("cut");
    assert_eq!(drain(opened.body).await.unwrap(), &small[8..]);
    assert!(matches!(
        store
            .open(&k, Some(ByteRange::from(small.len() as u64)))
            .await,
        Err(StorageError::InvalidRange)
    ));
    let missing = ObjectKey::random().unwrap();
    assert!(matches!(
        store.open(&missing, None).await,
        Err(StorageError::NotFound)
    ));
    store.delete(&k).await.unwrap();

    // The type from a stream whose first chunk is three bytes; a declared
    // type is believed only when the bytes say nothing.
    let png = unique_png("sniffed");
    let k = store
        .put_stream(
            stream_of(vec![png[..3].to_vec(), png[3..].to_vec()], false),
            &ObjectInfo::new().with_declared_type("text/html"),
            4096,
        )
        .await
        .expect("put a png stream");
    if can.copies {
        assert_eq!(
            store.meta(&k).await.unwrap().content_type.as_str(),
            "image/png"
        );
    }
    // A caller's address takes no copy, so every backend shows the sniff.
    let at = ObjectKey::random().unwrap();
    store
        .put_stream_at(
            &at,
            stream_of(vec![png[..3].to_vec(), png[3..].to_vec()], false),
            &ObjectInfo::new().with_declared_type("text/html"),
            4096,
        )
        .await
        .expect("put a png stream at an address");
    assert_eq!(
        store.meta(&at).await.unwrap().content_type.as_str(),
        "image/png"
    );
    store.delete(&at).await.unwrap();
    let html = format!("<html>{}</html>", ObjectKey::random().unwrap()).into_bytes();
    let h = store
        .put_stream(
            stream_of(vec![html[..3].to_vec(), html[3..].to_vec()], false),
            &ObjectInfo::new()
                .with_filename("page.html")
                .with_declared_type("text/html"),
            4096,
        )
        .await
        .expect("put an html stream");
    let ct = store.meta(&h).await.unwrap().content_type;
    assert!(!ct.is_safe_to_inline(), "{ct} must not be served inline");
    if let (true, Some(b)) = (can.disposition, below.as_ref()) {
        let head = b.head(&crate::objects::object_path(&h)).await.unwrap();
        assert_eq!(
            head.content_disposition.as_deref(),
            Some("attachment; filename=\"page.html\""),
            "D31 on a streamed put"
        );
        let head = b.head(&crate::objects::object_path(&k)).await.unwrap();
        assert_eq!(head.content_disposition, None);
    }
    store.delete(&k).await.unwrap();
    store.delete(&h).await.unwrap();

    // Past the caller's limit: TooLarge, and nothing stored or staged.
    let random = ObjectKey::random().unwrap();
    let over = vec![vec![b'x'; 600], vec![b'y'; 600], vec![b'z'; 600]];
    match store
        .put_stream(stream_of(over.clone(), false), &ObjectInfo::new(), 1000)
        .await
    {
        Err(StorageError::TooLarge { limit, size }) => {
            assert_eq!(limit, 1000);
            assert!(size > 1000);
        }
        other => panic!("expected TooLarge, got {other:?}"),
    }
    assert!(matches!(
        store
            .put_stream_at(&random, stream_of(over, false), &ObjectInfo::new(), 1000)
            .await,
        Err(StorageError::TooLarge { limit: 1000, .. })
    ));
    assert!(!store.exists(&random).await.unwrap());
    no_staging(below.as_ref()).await;

    // A stream that fails half way: its error comes back, and nothing is
    // stored or staged.
    let half = vec![vec![b'a'; 700], vec![b'b'; 700]];
    for result in [
        store
            .put_stream(stream_of(half.clone(), true), &ObjectInfo::new(), NO_LIMIT)
            .await
            .map(drop),
        store
            .put_stream_at(&random, stream_of(half, true), &ObjectInfo::new(), NO_LIMIT)
            .await,
    ] {
        match result {
            Err(StorageError::Backend(why)) => assert!(why.contains(STREAM_FAULT), "{why}"),
            other => panic!("expected the stream's error, got {other:?}"),
        }
    }
    assert!(!store.exists(&random).await.unwrap());
    no_staging(below.as_ref()).await;

    // put_stream_at a caller's address; a second one there is a no-op.
    store
        .put_stream_at(
            &random,
            stream_of(vec![b"at a ".to_vec(), b"random address".to_vec()], false),
            &ObjectInfo::new().with_filename("one.bin"),
            4096,
        )
        .await
        .expect("put_stream_at");
    store
        .put_stream_at(
            &random,
            stream_of(vec![b"other bytes".to_vec()], false),
            &ObjectInfo::new().with_filename("two.bin"),
            4096,
        )
        .await
        .expect("a second put_stream_at");
    assert_eq!(store.get(&random).await.unwrap(), b"at a random address");
    let meta = store.meta(&random).await.unwrap();
    assert_eq!(meta.filename.unwrap().as_str(), "one.bin");
    store.delete(&random).await.unwrap();
    no_staging(below.as_ref()).await;

    // The sweep of the staging prefix takes what is older than a day, by
    // the time in the name, and only with `delete` (D78).
    if let Some(b) = below.as_ref() {
        use crate::objects::{sweep_staging, StagingSweep, STAGING_PREFIX, STAGING_STALE};
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let old = ObjectPath::parse(&format!("{STAGING_PREFIX}{}-ab12", now - 2 * 86_400)).unwrap();
        let new = ObjectPath::parse(&format!("{STAGING_PREFIX}{now}-cd34")).unwrap();
        let foreign = ObjectPath::parse(&format!("{STAGING_PREFIX}notes.txt")).unwrap();
        for p in [&old, &new, &foreign] {
            b.put(p, b"staged".as_slice().into(), PutOptions::new())
                .await
                .expect("put a staging object");
        }
        let found = sweep_staging(b.as_ref(), STAGING_STALE, false)
            .await
            .expect("a sweep");
        assert_eq!(
            found,
            StagingSweep {
                stale: 1,
                deleted: 0
            }
        );
        assert!(b.head(&old).await.is_ok(), "a report deletes nothing");
        let swept = sweep_staging(b.as_ref(), STAGING_STALE, true)
            .await
            .expect("a sweep");
        assert_eq!(
            swept,
            StagingSweep {
                stale: 1,
                deleted: 1
            }
        );
        assert!(matches!(b.head(&old).await, Err(StorageError::NotFound)));
        assert!(b.head(&new).await.is_ok(), "a young one stays");
        assert!(b.head(&foreign).await.is_ok(), "a name with no time stays");
        b.delete(&new).await.unwrap();
        b.delete(&foreign).await.unwrap();
        no_staging(below.as_ref()).await;
    }
}

/// The `Bucket` contract, under `base`, a prefix no other run uses.
pub async fn bucket(b: Arc<dyn Bucket>, base: &str, can: Can<'_>) {
    b.probe().await.expect("probe");

    // put with a type and metadata; head and get answer them.
    let p = path(base, "one/a.bin");
    let options = PutOptions::new()
        .with_content_type("application/x-test")
        .with_metadata("filename", "ünï cødé %41.png");
    let head = b
        .put(&p, b"0123456789".as_slice().into(), options)
        .await
        .expect("put");
    assert_eq!(head.size, 10);
    let head = b.head(&p).await.expect("head");
    assert_eq!(head.size, 10);
    assert_eq!(head.path, p);
    assert_eq!(head.content_type.as_deref(), Some("application/x-test"));
    assert_eq!(
        head.metadata.get("filename").map(String::as_str),
        Some("ünï cødé %41.png")
    );
    let got = b.get(&p, None).await.expect("get");
    assert_eq!(got.range, 0..10);
    assert_eq!(got.head.content_type.as_deref(), Some("application/x-test"));
    assert_eq!(got.bytes().await.unwrap(), b"0123456789");

    // Ranges.
    let got = b
        .get(&p, Some(ByteRange::new(2, 5).unwrap()))
        .await
        .expect("range");
    assert_eq!(got.range, 2..5);
    assert_eq!(got.bytes().await.unwrap(), b"234");
    let got = b
        .get(&p, Some(ByteRange::from(7)))
        .await
        .expect("open range");
    assert_eq!(got.bytes().await.unwrap(), b"789");
    let got = b
        .get(&p, Some(ByteRange::new(8, 100).unwrap()))
        .await
        .expect("cut range");
    assert_eq!(got.bytes().await.unwrap(), b"89");
    assert!(matches!(
        b.get(&p, Some(ByteRange::from(10))).await,
        Err(StorageError::InvalidRange)
    ));

    // Metadata keys (D151): the framework's own keys and a portable key
    // round-trip; a key Azure cannot store is refused on every backend,
    // before anything is stored.
    let m = path(base, "one/metadata");
    let options = PutOptions::new()
        .with_metadata(crate::objects::FILENAME, "a.png")
        .with_metadata("plainsha256", "0f");
    b.put(&m, b"m".as_slice().into(), options)
        .await
        .expect("put with portable metadata keys");
    let head = b.head(&m).await.expect("head");
    assert_eq!(
        head.metadata
            .get(crate::objects::FILENAME)
            .map(String::as_str),
        Some("a.png")
    );
    assert_eq!(
        head.metadata.get("plainsha256").map(String::as_str),
        Some("0f")
    );
    let refused = path(base, "one/refused-metadata");
    for key in ["plain-sha256", "plain_sha256", "1st", "Filename"] {
        match b
            .put(
                &refused,
                b"r".as_slice().into(),
                PutOptions::new().with_metadata(key, "x"),
            )
            .await
        {
            Err(StorageError::Backend(why)) => assert!(why.contains("help:"), "{key}: {why}"),
            other => panic!("{key}: a key Azure cannot store was not refused: {other:?}"),
        }
    }
    assert!(matches!(
        b.head(&refused).await,
        Err(StorageError::NotFound)
    ));
    b.delete(&m).await.expect("delete");

    // A stream, in chunks.
    let s = path(base, "one/streamed");
    let head = b
        .put(
            &s,
            chunks(vec![b"abc".to_vec(), b"".to_vec(), b"defg".to_vec()]),
            PutOptions::new(),
        )
        .await
        .expect("streamed put");
    assert_eq!(head.size, 7);
    assert_eq!(
        b.get(&s, None).await.unwrap().bytes().await.unwrap(),
        b"abcdefg"
    );

    // The limit, for bytes and for a stream: nothing is stored.
    let l = path(base, "one/limited");
    assert!(matches!(
        b.put(
            &l,
            vec![0u8; 11].into(),
            PutOptions::new().with_max_bytes(10)
        )
        .await,
        Err(StorageError::TooLarge {
            size: 11,
            limit: 10
        })
    ));
    assert!(matches!(
        b.put(
            &l,
            chunks(vec![vec![0u8; 6], vec![0u8; 6]]),
            PutOptions::new().with_max_bytes(10)
        )
        .await,
        Err(StorageError::TooLarge { limit: 10, .. })
    ));
    assert!(matches!(b.head(&l).await, Err(StorageError::NotFound)));

    // Create only refuses a taken path and keeps what is there; a plain
    // put replaces.
    if can.create_only {
        assert!(matches!(
            b.put(
                &p,
                b"other".as_slice().into(),
                PutOptions::new().create_only()
            )
            .await,
            Err(StorageError::Exists)
        ));
        assert_eq!(
            b.get(&p, None).await.unwrap().bytes().await.unwrap(),
            b"0123456789"
        );
    }
    b.put(&p, b"replaced".as_slice().into(), PutOptions::new())
        .await
        .expect("overwrite");
    assert_eq!(
        b.get(&p, None).await.unwrap().bytes().await.unwrap(),
        b"replaced"
    );
    let fresh = path(base, "one/fresh");
    b.put(
        &fresh,
        b"new".as_slice().into(),
        PutOptions::new().create_only(),
    )
    .await
    .expect("create only on a free path");

    // A body large enough to go up in parts.
    if can.big {
        let big = path(base, "big");
        let part = vec![7u8; 3 * 1024 * 1024];
        let head = b
            .put(
                &big,
                chunks(vec![part.clone(), part.clone(), part.clone(), part]),
                PutOptions::new().with_content_type("application/octet-stream"),
            )
            .await
            .expect("multipart put");
        assert_eq!(head.size, 12 * 1024 * 1024);
        assert_eq!(b.head(&big).await.unwrap().size, 12 * 1024 * 1024);
        let tail = b
            .get(&big, Some(ByteRange::from(12 * 1024 * 1024 - 3)))
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
        assert_eq!(tail, [7, 7, 7]);
        b.delete(&big).await.unwrap();
    }

    // List: by directory, by string prefix, and the whole run.
    for name in ["l/a/1", "l/a/2", "l/a/b/3", "l/ab/4"] {
        b.put(&path(base, name), name.as_bytes().into(), PutOptions::new())
            .await
            .expect("put for list");
    }
    let names = |list: Vec<crate::bucket::Listed>| {
        let mut out: Vec<String> = list
            .into_iter()
            .map(|l| l.path.as_str()[base.len() + 1..].to_string())
            .collect();
        out.sort();
        out
    };
    assert_eq!(
        names(b.list(&format!("{base}/l/a/")).await.unwrap()),
        ["l/a/1", "l/a/2", "l/a/b/3"]
    );
    assert_eq!(
        names(b.list(&format!("{base}/l/a")).await.unwrap()),
        ["l/a/1", "l/a/2", "l/a/b/3", "l/ab/4"]
    );
    let all = b.list(&format!("{base}/")).await.unwrap();
    assert!(all.iter().any(|l| l.path == p && l.size == 8), "{all:?}");
    assert!(b.list("../").await.is_err());

    // Delete is idempotent.
    b.delete(&path(base, "l/a/1")).await.unwrap();
    b.delete(&path(base, "l/a/1")).await.unwrap();
    assert!(matches!(
        b.head(&path(base, "l/a/1")).await,
        Err(StorageError::NotFound)
    ));
    assert!(matches!(
        b.get(&path(base, "l/a/1"), None).await,
        Err(StorageError::NotFound)
    ));
    assert_eq!(b.list(&format!("{base}/l/a/")).await.unwrap().len(), 2);

    // Signed URLs, both ways.
    assert!(!can.signs || b.can_sign());
    let ttl = Duration::from_secs(120);
    let none = SignedGet::none();
    let get = b
        .signed_url(SignedMethod::Get, &p, ttl, &none)
        .await
        .expect("sign");
    let put_path = path(base, "signed/put");
    let put = b
        .signed_url(SignedMethod::Put, &put_path, ttl, &none)
        .await
        .expect("sign");
    // A GET with the download rule's overrides, inside the signature.
    let overrides = SignedGet::for_object(&ContentType::octet_stream(), None);
    let with = b
        .signed_url(SignedMethod::Get, &p, ttl, &overrides)
        .await
        .expect("sign with overrides");
    if can.signs {
        let (get, put) = (get.expect("signs a get"), put.expect("signs a put"));
        let with = with.expect("signs a get with overrides");
        assert_eq!(
            query_value(&with, "response-content-type").as_deref(),
            Some("application/octet-stream")
        );
        assert_eq!(
            query_value(&with, "response-content-disposition").as_deref(),
            Some("attachment; filename=\"download\"")
        );
        // The signature covers them: S3 and GCS list the query in the
        // canonical request, and name the signed headers in the URL; an
        // Azure SAS names them in its string to sign, and carries `sig`.
        assert!(
            query_value(&with, "X-Amz-SignedHeaders").is_some()
                || query_value(&with, "X-Goog-SignedHeaders").is_some()
                || query_value(&with, "sig").is_some(),
            "{with}"
        );
        assert!(
            b.signed_url(SignedMethod::Put, &put_path, ttl, &overrides)
                .await
                .is_err(),
            "a PUT takes no overrides"
        );
        if let Some(fetch) = can.fetch {
            assert_eq!(fetch.get(&get).await.expect("signed get"), b"replaced");
            fetch
                .put(&put, b"through a signed url".to_vec())
                .await
                .expect("signed put");
            assert_eq!(
                b.get(&put_path, None).await.unwrap().bytes().await.unwrap(),
                b"through a signed url"
            );
            let got = fetch.send("GET", &with).await.expect("signed get");
            assert_eq!(got.status, 200, "{got:?}");
            assert_eq!(got.body, b"replaced");
            if can.verifies {
                // Both overrides come back as response headers.
                assert_eq!(got.header("content-type"), Some("application/octet-stream"));
                assert_eq!(
                    got.header("content-disposition"),
                    Some("attachment; filename=\"download\"")
                );
                // The bearer cannot drop the attachment: the signature then
                // fails.
                let tampered = without_param(&with, "response-content-disposition");
                assert_ne!(tampered, with);
                let got = fetch.send("GET", &tampered).await.expect("tampered");
                assert_eq!(got.status, 403, "a tampered URL must be refused");
                // A URL signed for GET refuses HEAD: the reason the route
                // answers HEAD itself (D30). An Azure SAS grants a
                // permission, not a method: `sp=r` reads the properties
                // too, so it takes HEAD.
                let got = fetch.send("HEAD", &with).await.expect("head");
                if query_value(&with, "sig").is_some() {
                    assert_eq!(got.status, 200, "a read SAS takes HEAD");
                } else {
                    assert_eq!(got.status, 403, "a GET URL must refuse HEAD");
                }
                // An expired URL is refused.
                let short = b
                    .signed_url(SignedMethod::Get, &p, Duration::from_secs(1), &overrides)
                    .await
                    .expect("sign")
                    .expect("a url");
                std::thread::sleep(Duration::from_secs(3));
                let got = fetch.send("GET", &short).await.expect("expired");
                assert_eq!(got.status, 403, "an expired URL must be refused");
            } else {
                // The emulator may not echo the overrides; when it does,
                // they are right.
                if let Some(ct) = got.header("content-type") {
                    if got.header("content-disposition").is_some() {
                        assert_eq!(ct, "application/octet-stream");
                    }
                }
                if let Some(cd) = got.header("content-disposition") {
                    assert_eq!(cd, "attachment; filename=\"download\"");
                }
            }
        }
    } else {
        assert_eq!((get, put, with), (None, None, None));
    }

    // A stored disposition comes back on a cloud head; a disk keeps none.
    let d = path(base, "one/disposed");
    b.put(
        &d,
        b"x".as_slice().into(),
        PutOptions::new().with_content_disposition("attachment; filename=\"d.bin\""),
    )
    .await
    .expect("put with a disposition");
    let stored = b.head(&d).await.expect("head").content_disposition;
    if can.disposition {
        assert_eq!(stored.as_deref(), Some("attachment; filename=\"d.bin\""));
    } else if !can.signs {
        assert_eq!(stored, None, "a disk keeps no disposition");
    }

    // Copy: the bytes, the type, the metadata, and the disposition where the
    // backend keeps one (D74).
    let from = path(base, "copy/from");
    b.put(
        &from,
        b"copied bytes".as_slice().into(),
        PutOptions::new()
            .with_content_type("application/x-copied")
            .with_content_disposition("attachment; filename=\"c.bin\"")
            .with_metadata("filename", "ünï c.bin"),
    )
    .await
    .expect("put a copy source");
    let to = path(base, "copy/to");
    b.copy(&from, &to, true).await.expect("copy to a free path");
    let head = b.head(&to).await.expect("head of a copy");
    assert_eq!(head.size, 12);
    if can.copies {
        assert_eq!(head.content_type.as_deref(), Some("application/x-copied"));
        assert_eq!(
            head.metadata.get("filename").map(String::as_str),
            Some("ünï c.bin")
        );
    }
    if can.disposition {
        assert_eq!(
            head.content_disposition.as_deref(),
            Some("attachment; filename=\"c.bin\"")
        );
    }
    assert_eq!(
        b.get(&to, None).await.unwrap().bytes().await.unwrap(),
        b"copied bytes"
    );
    assert_eq!(b.head(&from).await.unwrap().size, 12, "the source stays");
    let other = path(base, "copy/other");
    b.put(&other, b"other".as_slice().into(), PutOptions::new())
        .await
        .expect("put another source");
    if can.create_only {
        assert!(matches!(
            b.copy(&other, &to, true).await,
            Err(StorageError::Exists)
        ));
        assert_eq!(
            b.get(&to, None).await.unwrap().bytes().await.unwrap(),
            b"copied bytes"
        );
    }
    b.copy(&other, &to, false)
        .await
        .expect("copy that replaces");
    assert_eq!(
        b.get(&to, None).await.unwrap().bytes().await.unwrap(),
        b"other"
    );
    assert!(matches!(
        b.copy(&path(base, "copy/missing"), &path(base, "copy/x"), true)
            .await,
        Err(StorageError::NotFound)
    ));

    // Clean the run's prefix.
    for listed in b.list(&format!("{base}/")).await.unwrap() {
        b.delete(&listed.path).await.unwrap();
    }
    assert!(b.list(&format!("{base}/")).await.unwrap().is_empty());
}
