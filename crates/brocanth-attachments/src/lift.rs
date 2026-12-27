//! [`CsrfLift`]: lets a plain upload form to a page reach the CSRF check
//! (`docs/attachments.md` A12).
//!
//! The CSRF check reads its field from an urlencoded body only, and never
//! parses a multipart one, on any request. A page that takes a file from a
//! plain form, with no script to set the header, needs the field read
//! before the check. This hook does that on the paths it is given and on
//! no other: it reads the fields before the first file part, in the first
//! 64 KiB of a body the server already collected, and copies the token
//! field into the header the check reads. It never decides anything: the
//! check still compares the token with the cookie.
//!
//! The upload route of `storage-routes` has its own lift, which reads a
//! streamed body (`docs/object-storage.md` D83).

use brocanth::plugin_api::PluginError;
use brocanth::plugin_hooks::{Flow, Request, RequestHook, RequestState};

/// How far into a body the field is looked for.
pub const SCAN_LIMIT: usize = 64 * 1024;

/// Copies the CSRF field of a multipart form into the CSRF header, on
/// the paths it is given. Order it before the CSRF check (`Phase::Guard`,
/// where the check is last).
#[derive(Clone, Debug)]
pub struct CsrfLift {
    field: String,
    header: http::HeaderName,
    paths: Vec<String>,
}

impl CsrfLift {
    /// A lift of the field `field` into the header `header`, on each path
    /// in `paths` and below it.
    ///
    /// # Errors
    /// When `header` is not a header name.
    pub fn new(
        field: impl Into<String>,
        header: &str,
        paths: impl IntoIterator<Item = impl Into<String>>,
    ) -> Result<CsrfLift, PluginError> {
        let header = http::HeaderName::from_bytes(header.as_bytes()).map_err(|e| {
            PluginError::new(format!(
                "attachments: the CSRF header `{header}` is not a header name: {e}\n\
                 help: set `header` under [csrf] to letters, digits and `-`"
            ))
        })?;
        Ok(CsrfLift {
            field: field.into(),
            header,
            paths: paths
                .into_iter()
                .map(|p| p.into().trim_end_matches('/').to_string())
                .collect(),
        })
    }

    fn covers(&self, path: &str) -> bool {
        let path = path.trim_end_matches('/');
        self.paths.iter().any(|p| {
            path == p
                || path
                    .strip_prefix(p.as_str())
                    .is_some_and(|rest| rest.starts_with('/'))
        })
    }

    /// Does the copy on one request. Changes nothing for another path, a
    /// method other than POST, a body that is not multipart, a request
    /// that sends the header already, or a field after the first file.
    pub fn lift(&self, request: &mut Request) {
        if request.method() != http::Method::POST
            || request.headers().contains_key(&self.header)
            || !self.covers(request.uri().path())
        {
            return;
        }
        let Some(boundary) = request
            .headers()
            .get(http::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .and_then(boundary)
        else {
            return;
        };
        let Some(token) = leading_field(request.body(), &boundary, &self.field) else {
            return;
        };
        if let Ok(value) = http::HeaderValue::from_str(&token) {
            request.headers_mut().insert(self.header.clone(), value);
        }
    }
}

impl RequestHook for CsrfLift {
    fn before_dispatch(
        &self,
        request: &mut Request,
        _state: &mut RequestState,
    ) -> Result<Flow, PluginError> {
        self.lift(request);
        Ok(Flow::Continue)
    }
}

/// The boundary of a `multipart/form-data` content type.
fn boundary(content_type: &str) -> Option<String> {
    let mut parts = content_type.split(';');
    if !parts
        .next()?
        .trim()
        .eq_ignore_ascii_case("multipart/form-data")
    {
        return None;
    }
    parts.find_map(|p| {
        let (key, value) = p.trim().split_once('=')?;
        key.trim()
            .eq_ignore_ascii_case("boundary")
            .then(|| value.trim().trim_matches('"').to_string())
            .filter(|b| !b.is_empty() && b.len() <= 70)
    })
}

/// The value of the text field `field`, when it comes before the first
/// file part, within [`SCAN_LIMIT`] bytes.
pub fn leading_field(body: &[u8], boundary: &str, field: &str) -> Option<String> {
    let body = &body[..body.len().min(SCAN_LIMIT)];
    let delimiter = format!("--{boundary}");
    let next = format!("\r\n--{boundary}");
    let mut at = find(body, delimiter.as_bytes())? + delimiter.len();
    loop {
        // After a delimiter: `--` ends the body, `\r\n` starts a part.
        let rest = body.get(at..)?;
        if rest.starts_with(b"--") {
            return None;
        }
        let rest = rest.strip_prefix(b"\r\n")?;
        let head_end = find(rest, b"\r\n\r\n")?;
        let head = std::str::from_utf8(&rest[..head_end]).ok()?;
        let value_start = head_end + 4;
        let value_len = find(&rest[value_start..], next.as_bytes())?;
        let disposition = head.lines().find(|line| {
            line.split(':')
                .next()
                .is_some_and(|n| n.trim().eq_ignore_ascii_case("content-disposition"))
        })?;
        let params: Vec<(String, String)> = disposition
            .split(';')
            .skip(1)
            .filter_map(|p| {
                let (k, v) = p.trim().split_once('=')?;
                Some((
                    k.trim().to_ascii_lowercase(),
                    v.trim().trim_matches('"').to_string(),
                ))
            })
            .collect();
        if params.iter().any(|(k, _)| k == "filename") {
            // A file: the token must come before it (D83).
            return None;
        }
        if params.iter().any(|(k, v)| k == "name" && v == field) {
            let value = &rest[value_start..value_start + value_len];
            return std::str::from_utf8(value).ok().map(str::to_string);
        }
        // `rest` begins 2 bytes after `at`.
        at += 2 + value_start + value_len + next.len();
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(parts: &[(&str, Option<&str>, &str)]) -> Vec<u8> {
        let mut out = Vec::new();
        for (name, filename, value) in parts {
            out.extend_from_slice(b"--xyz\r\n");
            match filename {
                Some(f) => out.extend_from_slice(
                    format!(
                        "Content-Disposition: form-data; name=\"{name}\"; filename=\"{f}\"\r\n\
                         Content-Type: image/png\r\n\r\n"
                    )
                    .as_bytes(),
                ),
                None => out.extend_from_slice(
                    format!("Content-Disposition: form-data; name=\"{name}\"\r\n\r\n").as_bytes(),
                ),
            }
            out.extend_from_slice(value.as_bytes());
            out.extend_from_slice(b"\r\n");
        }
        out.extend_from_slice(b"--xyz--\r\n");
        out
    }

    #[test]
    fn the_field_before_the_file_is_read() {
        let sent = body(&[
            ("other", None, "1"),
            ("_csrf_token", None, "abc"),
            ("file", Some("a.png"), "PNG"),
        ]);
        assert_eq!(
            leading_field(&sent, "xyz", "_csrf_token").as_deref(),
            Some("abc")
        );
    }

    #[test]
    fn a_field_after_the_file_is_not_read() {
        let sent = body(&[("file", Some("a.png"), "PNG"), ("_csrf_token", None, "abc")]);
        assert_eq!(leading_field(&sent, "xyz", "_csrf_token"), None);
        assert_eq!(leading_field(b"garbage", "xyz", "_csrf_token"), None);
        assert_eq!(leading_field(b"--xyz--\r\n", "xyz", "_csrf_token"), None);
    }

    #[test]
    fn only_the_listed_paths_and_below() {
        let lift = CsrfLift::new(
            "_csrf_token",
            "x-csrf-token",
            ["/account/avatar", "/admin/"],
        )
        .unwrap();
        assert!(lift.covers("/account/avatar"));
        assert!(lift.covers("/admin/post/1/photos"));
        assert!(!lift.covers("/account/avatars"));
        assert!(!lift.covers("/posts"));
    }

    #[test]
    fn a_boundary_is_read_from_the_content_type() {
        assert_eq!(
            boundary("multipart/form-data; boundary=\"ab c\"").as_deref(),
            Some("ab c")
        );
        assert_eq!(boundary("application/x-www-form-urlencoded"), None);
    }
}
