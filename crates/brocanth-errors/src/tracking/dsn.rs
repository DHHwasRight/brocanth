//! A Sentry DSN, and the two things it gives: the envelope URL and the
//! auth header.

use std::fmt;

/// A parsed DSN: `https://<key>@<host>[:port]/[<path>/]<project>`.
///
/// Sentry and GlitchTip both read this form. The key is public (a browser
/// SDK ships it), so a DSN is a setting and not a secret. A secret part
/// (`<key>:<secret>@`) is an old form; it is still sent when present.
#[derive(Clone, PartialEq, Eq)]
pub struct Dsn {
    envelope: String,
    key: String,
    secret: Option<String>,
}

impl Dsn {
    /// Reads `text`. An error says what is wrong and carries a `help:` line.
    pub fn parse(text: &str) -> Result<Self, String> {
        let wrong = |what: &str| {
            format!(
                "[error_tracking] dsn: {what}\n\
                 help: copy the DSN from the project's settings in Sentry or GlitchTip: \
                 https://<key>@<host>/<project>"
            )
        };
        let url = reqwest::Url::parse(text.trim()).map_err(|e| wrong(&e.to_string()))?;
        if url.scheme() != "https" && url.scheme() != "http" {
            return Err(wrong("the scheme is not http or https"));
        }
        let key = url.username();
        if key.is_empty() {
            return Err(wrong("there is no key before the `@`"));
        }
        let host = url.host_str().ok_or_else(|| wrong("there is no host"))?;
        let path = url.path().trim_end_matches('/');
        let (prefix, project) = match path.rsplit_once('/') {
            Some((prefix, project)) => (prefix, project),
            None => ("", path),
        };
        if project.is_empty() || !project.chars().all(|c| c.is_ascii_alphanumeric()) {
            return Err(wrong("the path does not end with a project id"));
        }
        let port = url.port().map(|p| format!(":{p}")).unwrap_or_default();
        Ok(Self {
            envelope: format!(
                "{}://{host}{port}{prefix}/api/{project}/envelope/",
                url.scheme()
            ),
            key: key.to_string(),
            secret: url.password().map(str::to_string),
        })
    }

    /// Where an envelope is posted.
    pub fn envelope_url(&self) -> &str {
        &self.envelope
    }

    /// The `x-sentry-auth` header.
    pub fn auth(&self) -> String {
        let mut auth = format!(
            "Sentry sentry_version=7, sentry_client=brocanth-errors/{}, sentry_key={}",
            env!("CARGO_PKG_VERSION"),
            self.key
        );
        if let Some(secret) = &self.secret {
            auth.push_str(", sentry_secret=");
            auth.push_str(secret);
        }
        auth
    }
}

impl fmt::Debug for Dsn {
    /// The URL and not the key: a log line has no use for it.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Dsn")
            .field("envelope", &self.envelope)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dsn_gives_the_envelope_url_and_the_key() {
        let dsn = Dsn::parse("https://abc123@o1.ingest.sentry.io/4507").expect("a DSN");
        assert_eq!(
            dsn.envelope_url(),
            "https://o1.ingest.sentry.io/api/4507/envelope/"
        );
        assert!(dsn.auth().starts_with("Sentry sentry_version=7, "));
        assert!(dsn.auth().ends_with("sentry_key=abc123"), "{}", dsn.auth());
    }

    #[test]
    fn a_port_a_path_and_a_secret_are_kept() {
        let dsn = Dsn::parse("http://k:s@127.0.0.1:8000/glitchtip/12/").expect("a DSN");
        assert_eq!(
            dsn.envelope_url(),
            "http://127.0.0.1:8000/glitchtip/api/12/envelope/"
        );
        assert!(dsn.auth().ends_with("sentry_key=k, sentry_secret=s"));
    }

    #[test]
    fn a_wrong_dsn_says_what_and_how() {
        for wrong in [
            "not a url",
            "ftp://k@host/1",
            "https://host/1",
            "https://k@host/",
            "https://k@host/a/b-c",
        ] {
            let error = Dsn::parse(wrong).expect_err(wrong);
            assert!(error.contains("\nhelp: "), "{wrong}: {error}");
        }
    }

    #[test]
    fn debug_leaves_the_key_out() {
        let dsn = Dsn::parse("https://abc123@host/1").expect("a DSN");
        assert!(!format!("{dsn:?}").contains("abc123"));
    }
}
