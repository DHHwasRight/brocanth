//! An Azure blob SAS that carries the download overrides inside its
//! signature (`docs/object-storage.md` D60 to D62).
//!
//! `object_store` 0.14.2 signs a SAS with `rscd` and `rsct` left empty, and
//! takes no extra pair (§11.1), so a URL from it cannot carry the D29 rule.
//! This module writes the string to sign itself, in the format of version
//! 2020-12-06 and later, with the same `sv` as `object_store`:
//!
//! - a **service SAS**, signed with the account key, when the store knows
//!   the key (the `access_key` setting, or `AZURE_STORAGE_ACCESS_KEY`);
//! - a **user delegation SAS** otherwise, signed with a user delegation key
//!   that the identity of the credential chain asks for. The key is kept
//!   and reused while it outlives the URL.
//!
//! A credential that is itself a SAS cannot sign, and says so.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use hmac::{Hmac, Mac as _};
use object_store::azure::{AzureCredential, MicrosoftAzure};
use object_store::client::{HttpClient, HttpRequestBody};

use super::clock;
use crate::bucket::{SignedGet, SignedMethod};

/// The service version a SAS names: the one `object_store` 0.14.2 sends.
pub(crate) const VERSION: &str = "2023-11-03";

/// The longest a user delegation key lives: seven days, Azure's limit.
const KEY_MAX: u64 = 7 * 24 * 3600;

/// A new user delegation key lives at least this long, so one key signs
/// many URLs.
const KEY_MIN: u64 = 24 * 3600;

/// What signs: the account key, or a user delegation key.
pub(crate) struct AzureSas {
    account: String,
    container: String,
    /// The account's URL: `https://<account>.blob.core.windows.net`, or an
    /// emulator's `http://host:port/<account>`.
    endpoint: String,
    /// The decoded account key, when the store knows it.
    key: Option<Vec<u8>>,
    /// The client, for the credential chain's bearer token.
    azure: Arc<MicrosoftAzure>,
    http: HttpClient,
    /// The last user delegation key, reused while it outlives a new URL.
    delegation: Mutex<Option<DelegationKey>>,
}

/// A user delegation key, as `Get User Delegation Key` answers it.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct DelegationKey {
    pub(crate) oid: String,
    pub(crate) tid: String,
    pub(crate) start: String,
    pub(crate) expiry: String,
    pub(crate) service: String,
    pub(crate) version: String,
    /// The key, decoded.
    pub(crate) value: Vec<u8>,
    /// `expiry` in seconds since 1970.
    pub(crate) expires_at: u64,
}

impl std::fmt::Debug for DelegationKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DelegationKey")
            .field("expiry", &self.expiry)
            .field("value", &"<redacted>")
            .finish_non_exhaustive()
    }
}

/// The fields one SAS signs.
pub(crate) struct Grant<'a> {
    /// `r` for a read, `w` for a write.
    pub(crate) permissions: &'a str,
    /// `st`, or `None`: a SAS without a start is valid at once, so a clock
    /// a little behind the service refuses nothing.
    pub(crate) start: Option<&'a str>,
    /// `se`.
    pub(crate) expiry: &'a str,
    /// The blob's path inside the container, as the URL holds it.
    pub(crate) blob: &'a str,
    pub(crate) overrides: &'a SignedGet,
}

impl AzureSas {
    pub(crate) fn new(
        account: &str,
        container: &str,
        endpoint: &str,
        key: Option<Vec<u8>>,
        azure: Arc<MicrosoftAzure>,
        http: HttpClient,
    ) -> Self {
        Self {
            account: account.to_string(),
            container: container.to_string(),
            endpoint: endpoint.trim_end_matches('/').to_string(),
            key,
            azure,
            http,
            delegation: Mutex::new(None),
        }
    }

    /// A URL for `method` on the blob at `blob` (the full path, prefix
    /// included), valid for `ttl`, with the overrides inside the signature.
    pub(crate) async fn sign(
        &self,
        method: SignedMethod,
        blob: &str,
        ttl: Duration,
        overrides: &SignedGet,
    ) -> Result<String, String> {
        let expires_at = clock::now() + ttl.as_secs();
        let expiry = clock::rfc3339(expires_at);
        let grant = Grant {
            permissions: match method {
                SignedMethod::Get => "r",
                SignedMethod::Put => "w",
            },
            start: None,
            expiry: &expiry,
            blob,
            overrides,
        };
        let query = match &self.key {
            Some(key) => service_sas(&self.account, &self.container, key, &grant),
            None => {
                let key = self.delegation_key(expires_at).await?;
                user_delegation_sas(&self.account, &self.container, &key, &grant)
            }
        };
        Ok(format!(
            "{}/{}/{blob}?{query}",
            self.endpoint, self.container
        ))
    }

    /// A user delegation key that outlives `until`: the kept one, or a new
    /// one from the service.
    async fn delegation_key(&self, until: u64) -> Result<DelegationKey, String> {
        if let Some(key) = self.kept(until) {
            return Ok(key);
        }
        let credential = self
            .azure
            .credentials()
            .get_credential()
            .await
            .map_err(|e| format!("the credential chain gave no identity: {e}"))?;
        let token = match credential.as_ref() {
            AzureCredential::BearerToken(token) => token.clone(),
            AzureCredential::SASToken(_) => {
                return Err("a SAS credential cannot sign another SAS".to_string())
            }
            // The chain found a key the settings did not name (an
            // `AZURE_*` variable read after the build): it holds it
            // privately, so it cannot sign here.
            AzureCredential::AccessKey(_) => {
                return Err("the account key is not in the settings".to_string())
            }
        };
        let now = clock::now();
        let expires_at = until.max(now + KEY_MIN).min(now + KEY_MAX);
        let body = format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?><KeyInfo><Start>{}</Start><Expiry>{}</Expiry></KeyInfo>",
            clock::rfc3339(now.saturating_sub(300)),
            clock::rfc3339(expires_at)
        );
        let request = http::Request::builder()
            .method("POST")
            .uri(format!(
                "{}/?restype=service&comp=userdelegationkey",
                self.endpoint
            ))
            .header("authorization", format!("Bearer {token}"))
            .header("x-ms-version", VERSION)
            .header("content-type", "application/xml")
            .body(HttpRequestBody::from(body))
            .map_err(|e| e.to_string())?;
        let answer = self
            .http
            .execute(request)
            .await
            .map_err(|e| format!("Get User Delegation Key failed: {e}"))?;
        let status = answer.status();
        let body = answer
            .into_body()
            .bytes()
            .await
            .map_err(|e| format!("Get User Delegation Key failed: {e}"))?;
        let text = String::from_utf8_lossy(&body);
        if !status.is_success() {
            return Err(format!(
                "Get User Delegation Key answered {status}: {}",
                tag(&text, "Code").unwrap_or_default()
            ));
        }
        let key = delegation_key_from(&text)
            .ok_or("Get User Delegation Key answered no key".to_string())?;
        if let Ok(mut kept) = self.delegation.lock() {
            *kept = Some(key.clone());
        }
        Ok(key)
    }

    fn kept(&self, until: u64) -> Option<DelegationKey> {
        let kept = self.delegation.lock().ok()?;
        kept.as_ref()
            .filter(|key| key.expires_at >= until + 60)
            .cloned()
    }
}

/// The query of a service SAS, `sig` last.
pub(crate) fn service_sas(account: &str, container: &str, key: &[u8], grant: &Grant<'_>) -> String {
    let (rsct, rscd) = overrides(grant.overrides);
    let to_sign = [
        grant.permissions,
        grant.start.unwrap_or(""),
        grant.expiry,
        &resource(account, container, grant.blob),
        "", // signed identifier
        "", // signed IP
        "", // signed protocol
        VERSION,
        "b", // signed resource: a blob
        "",  // snapshot time
        "",  // encryption scope
        "",  // rscc
        rscd,
        "", // rsce
        "", // rscl
        rsct,
    ]
    .join("\n");
    let mut pairs = vec![("sv", VERSION.to_string())];
    if let Some(start) = grant.start {
        pairs.push(("st", start.to_string()));
    }
    pairs.extend([
        ("se", grant.expiry.to_string()),
        ("sr", "b".to_string()),
        ("sp", grant.permissions.to_string()),
    ]);
    finish(pairs, grant.overrides, key, &to_sign)
}

/// The query of a user delegation SAS, `sig` last.
pub(crate) fn user_delegation_sas(
    account: &str,
    container: &str,
    key: &DelegationKey,
    grant: &Grant<'_>,
) -> String {
    let (rsct, rscd) = overrides(grant.overrides);
    let to_sign = [
        grant.permissions,
        grant.start.unwrap_or(""),
        grant.expiry,
        &resource(account, container, grant.blob),
        &key.oid,
        &key.tid,
        &key.start,
        &key.expiry,
        &key.service,
        &key.version,
        "", // authorized user object id
        "", // unauthorized user object id
        "", // correlation id
        "", // signed IP
        "", // signed protocol
        VERSION,
        "b", // signed resource: a blob
        "",  // snapshot time
        "",  // encryption scope
        "",  // rscc
        rscd,
        "", // rsce
        "", // rscl
        rsct,
    ]
    .join("\n");
    let mut pairs = vec![("sv", VERSION.to_string())];
    if let Some(start) = grant.start {
        pairs.push(("st", start.to_string()));
    }
    pairs.extend([
        ("se", grant.expiry.to_string()),
        ("sr", "b".to_string()),
        ("sp", grant.permissions.to_string()),
        ("skoid", key.oid.clone()),
        ("sktid", key.tid.clone()),
        ("skt", key.start.clone()),
        ("ske", key.expiry.clone()),
        ("sks", key.service.clone()),
        ("skv", key.version.clone()),
    ]);
    finish(pairs, grant.overrides, &key.value, &to_sign)
}

/// `rsct` and `rscd`: the response type and disposition, or empty.
fn overrides(o: &SignedGet) -> (&str, &str) {
    (
        o.content_type.as_deref().unwrap_or(""),
        o.content_disposition.as_deref().unwrap_or(""),
    )
}

/// The canonical resource of a blob: `/blob/<account>/<container>/<path>`.
fn resource(account: &str, container: &str, blob: &str) -> String {
    format!("/blob/{account}/{container}/{blob}")
}

/// The pairs, the overrides, then `sig`: HMAC-SHA256 of the string to sign
/// under `key`, in base64. Each value percent-encoded.
fn finish(
    mut pairs: Vec<(&'static str, String)>,
    overrides: &SignedGet,
    key: &[u8],
    to_sign: &str,
) -> String {
    if let Some(ct) = &overrides.content_type {
        pairs.push(("rsct", ct.clone()));
    }
    if let Some(cd) = &overrides.content_disposition {
        pairs.push(("rscd", cd.clone()));
    }
    let mut mac = <Hmac<sha2::Sha256> as hmac::KeyInit>::new_from_slice(key)
        .expect("HMAC takes a key of any length");
    mac.update(to_sign.as_bytes());
    pairs.push(("sig", STANDARD.encode(mac.finalize().into_bytes())));
    pairs
        .iter()
        .map(|(name, value)| format!("{name}={}", encode(value)))
        .collect::<Vec<_>>()
        .join("&")
}

/// Percent-encodes every byte but the unreserved ones (RFC 3986).
fn encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The text of the first `<name>` element.
fn tag(xml: &str, name: &str) -> Option<String> {
    let open = format!("<{name}>");
    let start = xml.find(&open)? + open.len();
    let end = start + xml[start..].find('<')?;
    Some(xml[start..end].to_string())
}

/// A `UserDelegationKey` answer.
pub(crate) fn delegation_key_from(xml: &str) -> Option<DelegationKey> {
    let expiry = tag(xml, "SignedExpiry")?;
    Some(DelegationKey {
        oid: tag(xml, "SignedOid")?,
        tid: tag(xml, "SignedTid")?,
        start: tag(xml, "SignedStart")?,
        expires_at: clock::parse_rfc3339(&expiry)?,
        expiry,
        service: tag(xml, "SignedService")?,
        version: tag(xml, "SignedVersion")?,
        value: STANDARD.decode(tag(xml, "Value")?).ok()?,
    })
}

#[cfg(test)]
mod tests {
    use std::io::{Read as _, Write as _};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    use object_store::azure::MicrosoftAzureBuilder;
    use object_store::client::{HttpConnector as _, ReqwestConnector};
    use object_store::path::Path;
    use object_store::signer::Signer as _;
    use object_store::ClientOptions;

    use super::*;

    /// A test key: not any account's.
    const KEY: &str = "dGVzdC1rZXktbm90LWFueS1hY2NvdW50cy10ZXN0LWtleQ==";

    fn query(url: &str, name: &str) -> Option<String> {
        let query = url.split_once('?')?.1;
        query.split('&').find_map(|pair| {
            let (n, v) = pair.split_once('=')?;
            (n == name).then(|| decode(v))
        })
    }

    fn decode(v: &str) -> String {
        let b = v.as_bytes();
        let mut out = Vec::new();
        let mut i = 0;
        while i < b.len() {
            if b[i] == b'%' && i + 2 < b.len() {
                if let Ok(byte) = u8::from_str_radix(&v[i + 1..i + 3], 16) {
                    out.push(byte);
                    i += 3;
                    continue;
                }
            }
            out.push(if b[i] == b'+' { b' ' } else { b[i] });
            i += 1;
        }
        String::from_utf8(out).unwrap()
    }

    fn reactor() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    }

    /// With no override, the service SAS is the one `object_store` signs:
    /// the same string to sign, so the same `sig`, for the same `st` and
    /// `se`. The client is the known vector; ours adds only `rscd` and
    /// `rsct` (D60).
    #[test]
    fn a_service_sas_with_no_override_is_the_clients() {
        let azure = MicrosoftAzureBuilder::new()
            .with_account("acct")
            .with_container_name("uploads")
            .with_access_key(KEY)
            .build()
            .unwrap();
        let key = STANDARD.decode(KEY).unwrap();
        for (method, permissions) in [(http::Method::GET, "r"), (http::Method::PUT, "w")] {
            let theirs = reactor()
                .block_on(azure.signed_url(
                    method,
                    &Path::from("app/objects/ab"),
                    Duration::from_secs(300),
                ))
                .unwrap()
                .to_string();
            let (st, se) = (query(&theirs, "st").unwrap(), query(&theirs, "se").unwrap());
            let ours = service_sas(
                "acct",
                "uploads",
                &key,
                &Grant {
                    permissions,
                    start: Some(&st),
                    expiry: &se,
                    blob: "app/objects/ab",
                    overrides: &SignedGet::none(),
                },
            );
            let ours = format!("https://acct.blob.core.windows.net/uploads/app/objects/ab?{ours}");
            for name in ["sv", "sp", "sr", "sig"] {
                assert_eq!(query(&ours, name), query(&theirs, name), "{name}");
            }
        }
    }

    #[test]
    fn the_overrides_are_in_the_query_and_in_the_signature() {
        let key = STANDARD.decode(KEY).unwrap();
        let overrides = SignedGet {
            content_type: Some("application/octet-stream".into()),
            content_disposition: Some("attachment; filename=\"a b.html\"".into()),
        };
        let grant = |overrides| Grant {
            permissions: "r",
            start: None,
            expiry: "2026-12-02T10:00:00Z",
            blob: "objects/ab",
            overrides,
        };
        let with = format!("?{}", service_sas("acct", "c", &key, &grant(&overrides)));
        let without = format!(
            "?{}",
            service_sas("acct", "c", &key, &grant(&SignedGet::none()))
        );
        assert_eq!(
            query(&with, "rsct").as_deref(),
            Some("application/octet-stream")
        );
        assert_eq!(
            query(&with, "rscd").as_deref(),
            Some("attachment; filename=\"a b.html\"")
        );
        assert_eq!(query(&with, "st"), None);
        assert_ne!(query(&with, "sig"), query(&without, "sig"));
        assert_eq!(query(&without, "rscd"), None);
    }

    const DELEGATION: &str = "<?xml version=\"1.0\" encoding=\"utf-8\"?><UserDelegationKey>\
        <SignedOid>11111111-1111-1111-1111-111111111111</SignedOid>\
        <SignedTid>22222222-2222-2222-2222-222222222222</SignedTid>\
        <SignedStart>2026-12-01T00:00:00Z</SignedStart>\
        <SignedExpiry>2099-12-31T00:00:00Z</SignedExpiry>\
        <SignedService>b</SignedService><SignedVersion>2023-11-03</SignedVersion>\
        <Value>dGVzdC1kZWxlZ2F0aW9uLWtleS1ub3QtYS1yZWFsLW9uZQ==</Value></UserDelegationKey>";

    /// A server that answers every request with the delegation key above,
    /// and counts the requests.
    fn delegation_server() -> (String, Arc<AtomicUsize>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/acct", listener.local_addr().unwrap());
        let count = Arc::new(AtomicUsize::new(0));
        let seen = count.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                seen.fetch_add(1, Ordering::SeqCst);
                // The request: headers and a body this server ignores.
                let mut buf = [0u8; 8192];
                let _ = stream.read(&mut buf);
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\ncontent-type: application/xml\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{DELEGATION}",
                    DELEGATION.len()
                );
            }
        });
        (url, count)
    }

    fn bearer(endpoint: &str) -> Arc<MicrosoftAzure> {
        Arc::new(
            MicrosoftAzureBuilder::new()
                .with_account("acct")
                .with_container_name("uploads")
                .with_endpoint(endpoint.to_string())
                .with_allow_http(true)
                .with_bearer_token_authorization("a-test-token")
                .build()
                .unwrap(),
        )
    }

    /// With no key, the identity's delegation key signs. With no override,
    /// the SAS is the one `object_store` signs with the same key. The key
    /// is asked for once and kept for the next URL.
    #[test]
    fn a_user_delegation_sas_with_no_override_is_the_clients() {
        let (endpoint, count) = delegation_server();
        let azure = bearer(&endpoint);
        let rt = reactor();
        let theirs = rt
            .block_on(azure.signed_url(
                http::Method::GET,
                &Path::from("objects/ab"),
                Duration::from_secs(300),
            ))
            .unwrap()
            .to_string();
        let key = delegation_key_from(DELEGATION).unwrap();
        assert_eq!(key.expires_at, 4_102_358_400);
        let (st, se) = (query(&theirs, "st").unwrap(), query(&theirs, "se").unwrap());
        let ours = format!(
            "?{}",
            user_delegation_sas(
                "acct",
                "uploads",
                &key,
                &Grant {
                    permissions: "r",
                    start: Some(&st),
                    expiry: &se,
                    blob: "objects/ab",
                    overrides: &SignedGet::none(),
                },
            )
        );
        for name in [
            "sv", "sp", "sr", "skoid", "sktid", "skt", "ske", "sks", "skv", "sig",
        ] {
            assert_eq!(query(&ours, name), query(&theirs, name), "{name}");
        }

        let before = count.load(Ordering::SeqCst);
        let http = ReqwestConnector::default()
            .connect(&ClientOptions::new().with_allow_http(true))
            .unwrap();
        let sas = AzureSas::new("acct", "uploads", &endpoint, None, azure, http);
        let overrides = SignedGet::for_object(&crate::meta::ContentType::octet_stream(), None);
        for _ in 0..2 {
            let url = rt
                .block_on(sas.sign(
                    SignedMethod::Get,
                    "objects/ab",
                    Duration::from_secs(60),
                    &overrides,
                ))
                .unwrap();
            assert!(
                url.starts_with(&format!("{endpoint}/uploads/objects/ab?")),
                "{url}"
            );
            assert_eq!(query(&url, "skoid").as_deref(), Some(key.oid.as_str()));
            assert_eq!(
                query(&url, "rsct").as_deref(),
                Some("application/octet-stream")
            );
        }
        assert_eq!(count.load(Ordering::SeqCst), before + 1, "the key is kept");
    }

    #[test]
    fn a_debug_print_shows_no_delegation_key() {
        let key = delegation_key_from(DELEGATION).unwrap();
        let printed = format!("{key:?}");
        assert!(
            printed.contains("<redacted>") && !printed.contains("dGVzd"),
            "{printed}"
        );
    }
}
