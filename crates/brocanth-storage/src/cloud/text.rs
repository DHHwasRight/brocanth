//! The two text helpers the calls of our own need: a query or form value,
//! and one element of an XML answer. An Azure SAS and its delegation key,
//! and an STS `AssumeRole` call, use both.

/// Percent-encodes every byte but the unreserved ones (RFC 3986): a query
/// value, or a form value.
pub(crate) fn encode(value: &str) -> String {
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

/// The text of the first `<name>` element. The answers this reads hold no
/// markup and no entity inside the elements it asks for.
pub(crate) fn tag(xml: &str, name: &str) -> Option<String> {
    let open = format!("<{name}>");
    let start = xml.find(&open)? + open.len();
    let end = start + xml[start..].find('<')?;
    Some(xml[start..end].to_string())
}

#[cfg(test)]
mod tests {
    use super::{encode, tag};

    #[test]
    fn a_value_is_encoded_and_an_element_is_read() {
        assert_eq!(
            encode("arn:aws:iam::1:role/a b"),
            "arn%3Aaws%3Aiam%3A%3A1%3Arole%2Fa%20b"
        );
        assert_eq!(encode("a-b.c_d~e"), "a-b.c_d~e");
        assert_eq!(tag("<A><B>x</B></A>", "B").as_deref(), Some("x"));
        assert_eq!(tag("<A></A>", "B"), None);
    }
}
