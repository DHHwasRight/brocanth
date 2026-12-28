//! A sort, as a data source gets it, and the decoder of a query string.
//!
//! The list screen reads its URL in `listing` (docs/tanstack.md T51); a
//! panel reads its own keys with `param`.

/// Which way a column is sorted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Direction {
    /// Smallest first.
    #[default]
    Ascending,
    /// Largest first.
    Descending,
}

impl Direction {
    /// The URL spelling: `asc` or `desc`.
    pub fn as_str(self) -> &'static str {
        match self {
            Direction::Ascending => "asc",
            Direction::Descending => "desc",
        }
    }

    /// The other one, which is what a column header links to.
    pub fn flipped(self) -> Direction {
        match self {
            Direction::Ascending => Direction::Descending,
            Direction::Descending => Direction::Ascending,
        }
    }

    /// Reads `asc` or `desc`. Anything else is ascending.
    pub fn parse(s: &str) -> Direction {
        if s.eq_ignore_ascii_case("desc") {
            Direction::Descending
        } else {
            Direction::Ascending
        }
    }
}

/// A sort: a column and a direction.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Sort {
    /// The column sorted on.
    pub column: String,
    /// Which way.
    pub direction: Direction,
}

/// Every name/value pair of a urlencoded body or query string, decoded.
///
/// `+` is a space here and not in a path, which is why this is not the
/// same function as the one a router would use.
///
/// `Admin::dispatch` takes a `Submission` somebody else built. Two hosts
/// build one from a body: the plugin, and a generated project's own route
/// table through [`Submission::from_urlencoded`](crate::Submission::from_urlencoded).
pub(crate) fn pairs(body: &str) -> Vec<(String, String)> {
    body.split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (key, raw) = pair.split_once('=').unwrap_or((pair, ""));
            (
                percent_decode(&key.replace('+', " ")),
                percent_decode(&raw.replace('+', " ")),
            )
        })
        .collect()
}

/// One parameter out of a query string, decoded.
///
/// A panel has keys of its own, and the decoder it needs is here.
pub(crate) fn param(query: &str, name: &str) -> Option<String> {
    for pair in query.trim_start_matches('?').split('&') {
        let (key, raw) = pair.split_once('=').unwrap_or((pair, ""));
        if key == name {
            return Some(percent_decode(raw));
        }
    }
    None
}

/// Decodes `%XX` escapes and `+`, leaving anything malformed as written.
///
/// Byte-level throughout. Slicing the `&str` instead would panic on `%` in
/// front of a multi-byte character, because the two bytes after the `%` can
/// fall inside one.
fn percent_decode(s: &str) -> String {
    decode(s, true)
}

/// Decodes the `%XX` escapes of one path segment. A `+` stays a `+`: only a
/// query string spells a space that way.
pub(crate) fn decode_segment(s: &str) -> String {
    decode(s, false)
}

fn decode(s: &str, plus_is_space: bool) -> String {
    let bytes = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' if plus_is_space => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => match (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                (Some(high), Some(low)) => {
                    out.push(high * 16 + low);
                    i += 3;
                }
                _ => {
                    out.push(b'%');
                    i += 1;
                }
            },
            byte => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// One hexadecimal digit, or `None`.
fn hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Percent-encodes everything outside the unreserved set.
pub(crate) fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for byte in s.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char);
            }
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}
