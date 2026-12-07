//! The uploader scenarios of tests/archiver.rs over each cloud bucket, with
//! synthetic spool files. They run with `BROCANTH_STORAGE_TEST_S3`, `_GCS`
//! and `_AZURE` (the database job of CI starts MinIO, fake-gcs-server and
//! Azurite) and the features `s3`, `gcs` and `azure`; each run works under
//! a prefix of its own. Without them each test says it skipped.

#![cfg_attr(
    not(any(feature = "s3", feature = "gcs", feature = "azure")),
    allow(dead_code)
)]

mod common;

use std::sync::Arc;

use brocanth_storage::Bucket;
use common::*;

/// `http://key:secret@host:port/bucket`, as its parts, the user
/// percent-decoded.
struct Target {
    endpoint: String,
    user: Option<(String, String)>,
    bucket: String,
}

fn target(var: &str) -> Option<Target> {
    let raw = std::env::var(var).ok().filter(|v| !v.trim().is_empty())?;
    let (scheme, rest) = raw.split_once("://")?;
    let (authority, bucket) = rest.split_once('/')?;
    let (user, host) = match authority.rsplit_once('@') {
        Some((user, host)) => {
            let (k, s) = user.split_once(':')?;
            (Some((unescape(k), unescape(s))), host)
        }
        None => (None, authority),
    };
    Some(Target {
        endpoint: format!("{scheme}://{host}"),
        user,
        bucket: bucket.trim_end_matches('/').to_string(),
    })
}

fn unescape(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes
            .get(i + 1..i + 3)
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match (bytes[i], hex) {
            (b'%', Some(b)) => {
                out.push(b);
                i += 3;
            }
            (b, _) => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).expect("UTF-8")
}

/// A prefix of its own for one run: `wal-<random>`.
fn run_prefix() -> String {
    format!(
        "wal-{}",
        &brocanth_storage::ObjectKey::random().unwrap().to_hex()[..16]
    )
}

fn skipped(name: &str, var: &str) {
    eprintln!("{name}: skipped, {var} is not set\nhelp: start the server as CI does (ci.yml) and set {var}");
}

/// Every scenario, each in a spool and a prefix of its own. Without
/// `create_only` (the GCS emulator ignores `ifGenerationMatch`, as
/// brocanth-storage's conformance suite records), the two scenarios that
/// need a refused second put do not run; real GCS honours it.
async fn scenarios(bucket: Arc<dyn Bucket>, create_only: bool) {
    let dir = tempfile::tempdir().expect("a directory");
    let prefix = run_prefix();
    let spool = |name: &str| {
        let spool = dir.path().join(name);
        std::fs::create_dir_all(&spool).unwrap();
        spool
    };
    sends_each_file_once(bucket.clone(), &format!("{prefix}/a"), &spool("a")).await;
    if create_only {
        a_retry_of_the_same_file_succeeds(bucket.clone(), &format!("{prefix}/b"), &spool("b"))
            .await;
        other_bytes_under_a_stored_name_halt(bucket.clone(), &format!("{prefix}/c"), &spool("c"))
            .await;
    }
    a_higher_timeline_fences(bucket, &format!("{prefix}/d"), &spool("d")).await;
}

#[cfg(feature = "s3")]
#[tokio::test]
async fn the_uploader_runs_on_s3() {
    use brocanth_storage::cloud::{CloudBucket, S3Config};
    let Some(t) = target("BROCANTH_STORAGE_TEST_S3") else {
        return skipped("S3", "BROCANTH_STORAGE_TEST_S3");
    };
    let bucket = CloudBucket::s3(&S3Config {
        bucket: t.bucket.clone(),
        region: "us-east-1".into(),
        endpoint: Some(t.endpoint.clone()),
        path_style: true,
        access_key_id: t.user.as_ref().map(|u| u.0.clone()),
        secret_access_key: t.user.as_ref().map(|u| u.1.clone()),
        ..S3Config::default()
    })
    .expect("a client");
    scenarios(Arc::new(bucket), true).await;
}

#[cfg(feature = "gcs")]
#[tokio::test]
async fn the_uploader_runs_on_gcs() {
    use brocanth_storage::cloud::{CloudBucket, GcsConfig};
    let Some(t) = target("BROCANTH_STORAGE_TEST_GCS") else {
        return skipped("GCS", "BROCANTH_STORAGE_TEST_GCS");
    };
    // The emulator starts with no bucket: make it, or find it made.
    let made = reqwest::Client::new()
        .post(format!("{}/storage/v1/b?project=brocanth", t.endpoint))
        .header("content-type", "application/json")
        .body(format!(r#"{{"name":"{}"}}"#, t.bucket))
        .send()
        .await
        .expect("the emulator answers");
    assert!(
        made.status().is_success() || made.status().as_u16() == 409,
        "{}",
        made.status()
    );
    let bucket = CloudBucket::gcs(&GcsConfig {
        bucket: t.bucket.clone(),
        credentials: None,
        endpoint: Some(t.endpoint.clone()),
        prefix: None,
    })
    .expect("a client");
    scenarios(Arc::new(bucket), false).await;
}

#[cfg(feature = "azure")]
#[tokio::test]
async fn the_uploader_runs_on_azure() {
    use brocanth_storage::cloud::{AzureConfig, CloudBucket};
    let Some(t) = target("BROCANTH_STORAGE_TEST_AZURE") else {
        return skipped("Azure", "BROCANTH_STORAGE_TEST_AZURE");
    };
    let (account, key) = t.user.clone().expect("account:key before @");
    let bucket = CloudBucket::azure(&AzureConfig {
        endpoint: Some(format!("{}/{account}", t.endpoint)),
        account,
        container: t.bucket.clone(),
        access_key: Some(key),
        prefix: None,
    })
    .expect("a client");
    create_container(&t).await;
    scenarios(Arc::new(bucket), true).await;
}

/// Azurite starts with no container, and `object_store` has no call that
/// makes one: one REST call, signed with the account key (Shared Key), as
/// brocanth-storage's conformance suite sends it. 409: it is there.
#[cfg(feature = "azure")]
async fn create_container(t: &Target) {
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;
    use hmac::{Hmac, KeyInit, Mac};
    let (account, key) = t.user.clone().expect("account:key before @");
    let url = format!("{}/{account}/{}?restype=container", t.endpoint, t.bucket);
    let date = http_date(std::time::SystemTime::now());
    let version = "2021-08-06";
    // PUT, eleven empty standard headers, the `x-ms-` headers, then the
    // account and the path with the query.
    let to_sign = format!(
        "PUT\n\n\n\n\n\n\n\n\n\n\n\nx-ms-date:{date}\nx-ms-version:{version}\n/{account}/{account}/{}\nrestype:container",
        t.bucket
    );
    let key = STANDARD.decode(key).expect("the account key is base64");
    let mut mac = <Hmac<sha2::Sha256> as KeyInit>::new_from_slice(&key).expect("any length");
    mac.update(to_sign.as_bytes());
    let signature = STANDARD.encode(mac.finalize().into_bytes());
    let r = reqwest::Client::new()
        .put(&url)
        .header("x-ms-date", &date)
        .header("x-ms-version", version)
        .header("content-length", "0")
        .header("authorization", format!("SharedKey {account}:{signature}"))
        .send()
        .await
        .expect("the emulator answers");
    let status = r.status().as_u16();
    assert!(
        status == 201 || status == 409,
        "creating the container: {status}"
    );
}

/// An HTTP date, `Sun, 06 Nov 1994 08:49:37 GMT`, with no date crate.
#[cfg(feature = "azure")]
fn http_date(at: std::time::SystemTime) -> String {
    let secs = at
        .duration_since(std::time::UNIX_EPOCH)
        .expect("after 1970")
        .as_secs();
    let (days, rest) = (secs / 86_400, secs % 86_400);
    let weekday = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"][(days % 7) as usize];
    // Days to a civil date (Howard Hinnant's algorithm).
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    let name = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ][(month - 1) as usize];
    format!(
        "{weekday}, {day:02} {name} {year} {:02}:{:02}:{:02} GMT",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}
