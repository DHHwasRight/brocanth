//! Typed search params: the query string read into a struct, and the struct
//! written back as a query string (`docs/tanstack.md`, T16, T17, T37 on).
//!
//! ```
//! use brocanth::routing::SearchParams as _;
//! use brocanth_input::{search, SearchParams};
//!
//! #[derive(zod::Entry, SearchParams, Default, Debug, PartialEq)]
//! struct Posts {
//!     #[text(max = 64)]
//!     tag: Option<String>,
//!     #[int(min = 1, max = 10_000)]
//!     page: Option<u64>,
//! }
//!
//! // Reading: zod's rules, and a missing key takes the default.
//! let read: Posts = search::read("page=2&utm_source=x&tag=rust").unwrap();
//! assert_eq!(read, Posts { tag: Some("rust".into()), page: Some(2) });
//!
//! // Writing: keys in declaration order, a default left out.
//! assert_eq!(read.query(), "tag=rust&page=2");
//! assert_eq!(Posts::default().query(), "");
//!
//! // A value that breaks its rule is a fault, never the default (T17).
//! let faults = search::read::<Posts>("page=0").unwrap_err();
//! let refused = search::Refused::new(&faults, "/posts", "page=0&tag=rust");
//! assert_eq!(refused.status(), 400);
//! assert!(refused.message().contains("help: open /posts?tag=rust"));
//! ```
//!
//! The derive is [`SearchParams`](crate::SearchParams). A generated project
//! calls [`read`] through `ctx.search_params::<T>()`, which answers a fault
//! with [`Refused`]: a 400 with a `help:` line.

use std::fmt;

use zod::{Entry, Faults, Give, Input, Value};

/// Read the query string `query` into `T`.
///
/// The query is text throughout, as a form is (`zod::Input::query`). A key
/// `T` does not declare is ignored: campaign parameters and `fbclid` arrive
/// on any URL. A key that is missing, or present with no value (`page=`,
/// which an empty GET form field sends), takes the value of the same field
/// of `T::default()`. So a field `page: u64` whose default is `1` reads `1`
/// from `/posts`, and [`write`] leaves `page=1` out: the two directions
/// agree.
///
/// # Errors
///
/// Every fault zod found, for a value that breaks its rule. The caller
/// answers 400 ([`Refused`]); it does not use the default in its place
/// (T17).
pub fn read<T: Entry + Give + Default>(query: &str) -> Result<T, Faults> {
    let asked = Input::query(query);
    let Value::Map(mut fields) = asked.value else {
        return T::parse(asked);
    };
    if let Value::Map(defaults) = T::default().give() {
        for (key, default) in defaults {
            let Some(text) = as_text(&default) else {
                continue;
            };
            match fields.iter_mut().find(|(k, _)| *k == key) {
                Some((_, held @ Value::Null)) => *held = text,
                Some(_) => {}
                None => fields.push((key, text)),
            }
        }
    }
    T::parse(Input::flat(Value::Map(fields)))
}

/// A default as a query string would carry it: text, or a list of text.
/// `None` for no value, which leaves the key out.
fn as_text(value: &Value) -> Option<Value> {
    match value {
        Value::Null | Value::Map(_) => None,
        Value::List(items) if items.is_empty() => None,
        Value::List(items) => Some(Value::List(
            items.iter().filter_map(as_text).collect::<Vec<_>>(),
        )),
        scalar => scalar_text(scalar).map(Value::Text),
    }
}

fn scalar_text(value: &Value) -> Option<String> {
    match value {
        Value::Bool(b) => Some(b.to_string()),
        Value::Int(n) => Some(n.to_string()),
        Value::Real(n) if n.is_finite() => Some(format!("{n}")),
        Value::Text(s) => Some(s.clone()),
        _ => None,
    }
}

/// Write the canonical query of `given` against `default`, with no `?` in
/// front. The derive calls it with the struct and its `Default`, both
/// through `zod::Give`.
///
/// Each field in the order of the struct; a field equal to its default, or
/// with no value, is left out. A list writes its key once per item, which
/// is what `zod::Input::query` reads back as a list. Keys and values are
/// percent-encoded (a space is `%20`), so `&`, `=`, `#` and text that is
/// not ASCII round-trip. A nested struct writes nothing: a query string is
/// flat.
pub fn write(given: &Value, default: &Value, out: &mut String) {
    let Value::Map(fields) = given else {
        return;
    };
    let defaults: &[(String, Value)] = match default {
        Value::Map(defaults) => defaults,
        _ => &[],
    };
    for (key, value) in fields {
        let same = defaults.iter().any(|(k, d)| k == key && d == value);
        if same {
            continue;
        }
        match value {
            Value::List(items) => {
                for item in items {
                    if let Some(text) = scalar_text(item) {
                        pair(out, key, &text);
                    }
                }
            }
            other => {
                if let Some(text) = scalar_text(other) {
                    pair(out, key, &text);
                }
            }
        }
    }
}

fn pair(out: &mut String, key: &str, value: &str) {
    if !out.is_empty() && !out.ends_with('?') {
        out.push('&');
    }
    encode(out, key);
    out.push('=');
    encode(out, value);
}

/// Percent-encode everything but the unreserved characters of RFC 3986.
fn encode(out: &mut String, raw: &str) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for byte in raw.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push('%');
            out.push(char::from(HEX[usize::from(byte >> 4)]));
            out.push(char::from(HEX[usize::from(byte & 0x0f)]));
        }
    }
}

/// A search param that broke its rule, as the answer: 400, one line per
/// key, and a `help:` line with the same page without those keys (T17).
///
/// Not 422: a query string is not a form the person filled in, and a link
/// that carries a bad value is a broken link. A crawler that follows it
/// reads a status that says so.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused {
    keys: Vec<String>,
    message: String,
}

impl Refused {
    /// The answer for `faults`, read from `query` on the page at `path`.
    ///
    /// `path` is the page's own path as the browser sees it (with the
    /// locale segment, in a localized project). The link in the `help:`
    /// line keeps every other key of `query` as it arrived.
    #[must_use]
    pub fn new(faults: &Faults, path: &str, query: &str) -> Self {
        let mut keys: Vec<String> = Vec::new();
        let mut lines = Vec::new();
        for (key, says) in faults.by_path() {
            // A rule over the whole struct has no key; its line names none.
            let top = key.split(['.', '[']).next().unwrap_or("").to_owned();
            if top.is_empty() {
                lines.push(format!(
                    "the search params are refused: {}",
                    says.join("; ")
                ));
            } else {
                lines.push(format!(
                    "the search param `{key}` is refused: {}",
                    says.join("; ")
                ));
                if !keys.contains(&top) {
                    keys.push(top);
                }
            }
        }
        let kept: Vec<&str> = query
            .trim_start_matches('?')
            .split('&')
            .filter(|pair| !pair.is_empty())
            .filter(|pair| {
                let name = pair.split('=').next().unwrap_or("");
                let name = zod_name(name);
                !keys.iter().any(|k| *k == name)
            })
            .collect();
        let mut link = path.to_owned();
        if !kept.is_empty() {
            link.push('?');
            link.push_str(&kept.join("&"));
        }
        let named = if keys.is_empty() {
            "the search params".to_owned()
        } else {
            keys.iter()
                .map(|k| format!("`{k}`"))
                .collect::<Vec<_>>()
                .join(", ")
        };
        lines.push(format!(
            "help: open {link}, the same page without {named}, or fix the value in the link"
        ));
        Self {
            keys,
            message: lines.join("\n"),
        }
    }

    /// Always 400 (T17).
    #[must_use]
    pub const fn status(&self) -> u16 {
        400
    }

    /// The keys whose values broke a rule, in the order zod found them.
    #[must_use]
    pub fn keys(&self) -> &[String] {
        &self.keys
    }

    /// The text of the answer: one line per key, then the `help:` line.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Refused {}

/// A raw query name, decoded as zod decodes it, so `pa%67e` is `page`.
fn zod_name(raw: &str) -> String {
    match Input::query(raw).value {
        Value::Map(fields) => fields
            .into_iter()
            .next()
            .map(|(k, _)| k)
            .unwrap_or_default(),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(fields: &[(&str, Value)]) -> Value {
        Value::Map(
            fields
                .iter()
                .map(|(k, v)| ((*k).to_owned(), v.clone()))
                .collect(),
        )
    }

    fn text(s: &str) -> Value {
        Value::Text(s.to_owned())
    }

    #[test]
    fn a_default_is_left_out_and_the_order_is_the_struct_s() {
        let given = map(&[
            ("tag", text("rust")),
            ("page", Value::Int(1)),
            ("sort", text("new")),
        ]);
        let default = map(&[
            ("tag", Value::Null),
            ("page", Value::Int(1)),
            ("sort", text("old")),
        ]);
        let mut out = String::new();
        write(&given, &default, &mut out);
        assert_eq!(out, "tag=rust&sort=new");
    }

    #[test]
    fn a_value_with_reserved_characters_is_encoded() {
        let mut out = String::new();
        write(&map(&[("q", text("a&b=c #été"))]), &Value::Null, &mut out);
        assert_eq!(out, "q=a%26b%3Dc%20%23%C3%A9t%C3%A9");
    }

    #[test]
    fn a_list_writes_its_key_once_per_item() {
        let mut out = String::new();
        write(
            &map(&[("tag", Value::List(vec![text("a"), text("b")]))]),
            &map(&[("tag", Value::List(vec![]))]),
            &mut out,
        );
        assert_eq!(out, "tag=a&tag=b");
    }

    #[derive(zod::Entry, Default, Debug, PartialEq)]
    struct Paged {
        #[int(min = 1, max = 100)]
        page: u64,
        #[text(max = 8)]
        tag: Option<String>,
    }

    #[test]
    fn a_missing_or_empty_key_takes_the_default() {
        // `u64`'s default is 0, which the rule refuses, so a struct with a
        // required number gives it a default the rule allows.
        #[derive(zod::Entry, Debug, PartialEq)]
        struct One {
            #[int(min = 1, max = 100)]
            page: u64,
        }
        impl Default for One {
            fn default() -> Self {
                Self { page: 1 }
            }
        }
        assert_eq!(read::<One>(""), Ok(One { page: 1 }));
        assert_eq!(read::<One>("page="), Ok(One { page: 1 }));
        assert_eq!(read::<One>("page=7&fbclid=x"), Ok(One { page: 7 }));
        assert!(read::<One>("page=0").is_err());
        assert!(read::<One>("page=two").is_err());
    }

    #[test]
    fn the_help_link_keeps_the_other_keys_as_they_arrived() {
        let query = "utm=a%20b&pa%67e=0&tag=x";
        let faults = read::<Paged>(query).expect_err("page 0 is refused");
        let refused = Refused::new(&faults, "/fr/posts", query);
        assert_eq!(refused.keys(), ["page"]);
        assert!(
            refused
                .message()
                .contains("help: open /fr/posts?utm=a%20b&tag=x, the same page without `page`"),
            "{}",
            refused.message()
        );
        assert!(refused
            .message()
            .starts_with("the search param `page` is refused: "));
    }
}
