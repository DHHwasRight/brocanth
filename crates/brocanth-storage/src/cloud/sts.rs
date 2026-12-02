//! An S3 role assumed from a key: `sts:AssumeRole`, from settings
//! (`docs/object-storage.md` D63 to D65).
//!
//! `object_store` 0.14.2 assumes a role only with a web identity token
//! (§11.1). It takes any credential provider, so this module is one: it
//! signs an `AssumeRole` call with the source key (SigV4, through
//! `object_store`'s own `AwsAuthorizer`), keeps the temporary credentials,
//! and asks again five minutes before they expire. One call at a time:
//! the requests that need a credential while it renews wait for it.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use futures_util::lock::Mutex;
use object_store::aws::{AwsAuthorizer, AwsCredential};
use object_store::client::{HttpClient, HttpRequestBody};
use object_store::CredentialProvider;

use super::clock;
use super::text::{encode, tag};

/// The shortest and the longest session STS grants, in seconds.
pub(crate) const DURATIONS: std::ops::RangeInclusive<u64> = 900..=43_200;

/// A new credential is asked for this long before the old one expires.
const MARGIN: u64 = 300;

/// The role, and the key that assumes it.
pub(crate) struct AssumeRole {
    /// The STS endpoint: `https://sts.<region>.amazonaws.com`, or an
    /// S3-compatible server's own URL.
    pub(crate) endpoint: String,
    pub(crate) region: String,
    pub(crate) role_arn: String,
    pub(crate) session_name: String,
    pub(crate) external_id: Option<String>,
    pub(crate) duration: Duration,
    /// The source key: it signs the call and nothing else.
    pub(crate) source: AwsCredential,
    pub(crate) http: HttpClient,
    /// The temporary credential and when it expires, in seconds since 1970.
    kept: Mutex<Option<(Arc<AwsCredential>, u64)>>,
}

impl std::fmt::Debug for AssumeRole {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AssumeRole")
            .field("endpoint", &self.endpoint)
            .field("role_arn", &self.role_arn)
            .field("session_name", &self.session_name)
            .field("duration", &self.duration)
            .finish_non_exhaustive()
    }
}

impl AssumeRole {
    /// The provider. It sends nothing until a request needs a credential.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        endpoint: String,
        region: String,
        role_arn: String,
        session_name: String,
        external_id: Option<String>,
        duration: Duration,
        source: AwsCredential,
        http: HttpClient,
    ) -> Self {
        Self {
            endpoint,
            region,
            role_arn,
            session_name,
            external_id,
            duration,
            source,
            http,
            kept: Mutex::new(None),
        }
    }

    /// The form an `AssumeRole` call posts.
    pub(crate) fn body(&self) -> String {
        let mut pairs = vec![
            ("Action", "AssumeRole".to_string()),
            ("Version", "2011-06-15".to_string()),
            ("RoleArn", self.role_arn.clone()),
            ("RoleSessionName", self.session_name.clone()),
            ("DurationSeconds", self.duration.as_secs().to_string()),
        ];
        if let Some(id) = &self.external_id {
            pairs.push(("ExternalId", id.clone()));
        }
        pairs
            .iter()
            .map(|(name, value)| format!("{name}={}", encode(value)))
            .collect::<Vec<_>>()
            .join("&")
    }

    /// One `AssumeRole` call: the temporary credential and its expiry.
    async fn assume(&self) -> Result<(AwsCredential, u64), String> {
        let body = self.body();
        let mut request = http::Request::builder()
            .method("POST")
            .uri(format!("{}/", self.endpoint))
            .header("content-type", "application/x-www-form-urlencoded")
            .body(HttpRequestBody::from(body))
            .map_err(|e| e.to_string())?;
        AwsAuthorizer::new(&self.source, "sts", &self.region)
            .try_authorize(&mut request, None)
            .map_err(|e| format!("cannot sign the AssumeRole call: {e}"))?;
        let asked = clock::now();
        let answer = self
            .http
            .execute(request)
            .await
            .map_err(|e| format!("the AssumeRole call failed: {e}"))?;
        let status = answer.status();
        let bytes = answer
            .into_body()
            .bytes()
            .await
            .map_err(|e| format!("the AssumeRole call failed: {e}"))?;
        let xml = String::from_utf8_lossy(&bytes);
        if !status.is_success() {
            // `AccessDenied`, `InvalidClientTokenId`, `SignatureDoesNotMatch`:
            // the caller maps the code to a refused credential.
            return Err(format!(
                "AssumeRole answered {status}: {} {}",
                tag(&xml, "Code").unwrap_or_default(),
                tag(&xml, "Message").unwrap_or_default()
            ));
        }
        credential_from(&xml, asked + self.duration.as_secs())
            .ok_or_else(|| "AssumeRole answered no credentials".to_string())
    }
}

#[async_trait]
impl CredentialProvider for AssumeRole {
    type Credential = AwsCredential;

    async fn get_credential(&self) -> object_store::Result<Arc<AwsCredential>> {
        // One renewal at a time: the others wait here, then take its answer.
        let mut kept = self.kept.lock().await;
        if let Some((credential, expires)) = kept.as_ref() {
            if fresh(*expires, clock::now()) {
                return Ok(Arc::clone(credential));
            }
        }
        let (credential, expires) =
            self.assume()
                .await
                .map_err(|e| object_store::Error::Generic {
                    store: "S3",
                    source: e.into(),
                })?;
        let credential = Arc::new(credential);
        *kept = Some((Arc::clone(&credential), expires));
        Ok(credential)
    }
}

/// A credential that expires at `expires` is still used at `now`: more
/// than [`MARGIN`] seconds are left.
pub(crate) fn fresh(expires: u64, now: u64) -> bool {
    expires > now + MARGIN
}

/// The credentials of an `AssumeRole` answer. The expiry is the one STS
/// names, or `fallback` when it names none or one this cannot read; the
/// earlier of the two otherwise, so a clock ahead of STS renews early.
pub(crate) fn credential_from(xml: &str, fallback: u64) -> Option<(AwsCredential, u64)> {
    let expires = tag(xml, "Expiration")
        .and_then(|e| clock::parse_rfc3339(&e))
        .map_or(fallback, |e| e.min(fallback));
    Some((
        AwsCredential {
            key_id: tag(xml, "AccessKeyId")?,
            secret_key: tag(xml, "SecretAccessKey")?,
            token: Some(tag(xml, "SessionToken")?),
        },
        expires,
    ))
}

#[cfg(test)]
mod tests {
    use std::io::{Read as _, Write as _};
    use std::sync::Mutex as StdMutex;

    use object_store::client::{HttpConnector as _, ReqwestConnector};
    use object_store::ClientOptions;

    use super::*;

    fn answer(expires: u64, n: usize) -> String {
        format!(
            "<AssumeRoleResponse><AssumeRoleResult><Credentials>\
             <AccessKeyId>ASIATEST{n}</AccessKeyId><SecretAccessKey>secret{n}</SecretAccessKey>\
             <SessionToken>token{n}</SessionToken><Expiration>{}</Expiration>\
             </Credentials></AssumeRoleResult></AssumeRoleResponse>",
            clock::rfc3339(expires)
        )
    }

    /// A local STS that answers credentials expiring `lives` seconds from
    /// now, and keeps each request it got.
    fn sts(lives: u64) -> (String, Arc<StdMutex<Vec<String>>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(StdMutex::new(Vec::new()));
        let kept = Arc::clone(&seen);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let mut buf = [0u8; 8192];
                let n = stream.read(&mut buf).unwrap_or(0);
                let mut request = String::from_utf8_lossy(&buf[..n]).into_owned();
                // The body may come in a second read.
                if !request.contains("Action=") {
                    let n = stream.read(&mut buf).unwrap_or(0);
                    request.push_str(&String::from_utf8_lossy(&buf[..n]));
                }
                let count = {
                    let mut seen = kept.lock().unwrap();
                    seen.push(request);
                    seen.len()
                };
                let body = answer(clock::now() + lives, count);
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\ncontent-type: text/xml\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        (url, seen)
    }

    fn provider(endpoint: String, external_id: Option<&str>) -> AssumeRole {
        let http = ReqwestConnector::default()
            .connect(&ClientOptions::new().with_allow_http(true))
            .unwrap();
        AssumeRole::new(
            endpoint,
            "eu-west-1".to_string(),
            "arn:aws:iam::123456789012:role/uploads".to_string(),
            "brocanth".to_string(),
            external_id.map(str::to_string),
            Duration::from_secs(900),
            AwsCredential {
                key_id: "AKIASOURCE".to_string(),
                secret_key: "source-secret".to_string(),
                token: None,
            },
            http,
        )
    }

    fn reactor() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    }

    /// The call posts the role, the session, the duration and the external
    /// id, signed with the source key for `sts` in the region; the answer's
    /// credentials, with their token, are what a request signs with.
    #[test]
    fn the_call_is_signed_with_the_source_key_and_names_the_role() {
        let (url, seen) = sts(3600);
        let role = provider(url, Some("ext id"));
        let credential = reactor().block_on(role.get_credential()).unwrap();
        assert_eq!(credential.key_id, "ASIATEST1");
        assert_eq!(credential.secret_key, "secret1");
        assert_eq!(credential.token.as_deref(), Some("token1"));
        let request = seen.lock().unwrap()[0].to_ascii_lowercase();
        assert!(request.starts_with("post / "), "{request}");
        for part in [
            "action=assumerole",
            "version=2011-06-15",
            "rolearn=arn%3aaws%3aiam%3a%3a123456789012%3arole%2fuploads",
            "rolesessionname=brocanth",
            "durationseconds=900",
            "externalid=ext%20id",
            "credential=akiasource/",
            "/eu-west-1/sts/aws4_request",
        ] {
            assert!(request.contains(part), "{part} in {request}");
        }
    }

    /// A credential with more than five minutes left is kept; one with
    /// less is renewed before a request signs with it.
    #[test]
    fn a_credential_is_renewed_before_it_expires() {
        let rt = reactor();
        let (url, seen) = sts(3600);
        let role = provider(url, None);
        for _ in 0..3 {
            rt.block_on(role.get_credential()).unwrap();
        }
        assert_eq!(seen.lock().unwrap().len(), 1, "kept while fresh");
        assert!(!seen.lock().unwrap()[0].contains("ExternalId"));

        let (url, seen) = sts(MARGIN - 1);
        let role = provider(url, None);
        let first = rt.block_on(role.get_credential()).unwrap();
        let second = rt.block_on(role.get_credential()).unwrap();
        assert_eq!(seen.lock().unwrap().len(), 2, "renewed inside the margin");
        assert_ne!(first.key_id, second.key_id);
    }

    #[test]
    fn freshness_and_the_expiry_of_an_answer() {
        assert!(fresh(1_000 + MARGIN + 1, 1_000));
        assert!(!fresh(1_000 + MARGIN, 1_000));
        // The earlier of the answer's expiry and the one asked for.
        let (_, expires) = credential_from(&answer(5_000, 1), 4_000).unwrap();
        assert_eq!(expires, 4_000);
        let (_, expires) = credential_from(&answer(3_000, 1), 4_000).unwrap();
        assert_eq!(expires, 3_000);
        assert!(credential_from("<Error><Code>AccessDenied</Code></Error>", 0).is_none());
    }

    #[test]
    fn a_debug_print_shows_no_key() {
        let printed = format!("{:?}", provider("http://x".into(), None));
        assert!(!printed.contains("source-secret"), "{printed}");
    }
}
