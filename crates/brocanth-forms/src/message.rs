//! The words of a refused field: the one place a fault becomes a message.
//!
//! Phase 2 writes English, built from the fault's code and its limit, never
//! by parsing zod's own phrase. Phase 7 (i18n) replaces the body of
//! [`message`] with a catalog lookup, `forms.error.<code>.<kind>`, and
//! nothing else changes: the view calls only this function.
//!
//! A message never holds the value, and never the number zod found (the
//! length of a password is a fact about the password, FB33). It holds the
//! limit, which the form already shows as `minlength` and `maxlength`.

use zod::{Code, Fault, Field, Node, TextShape};

/// The message for `fault` on `field`, or on the form when `field` is
/// `None` (a whole-struct rule, an unknown field of a strict struct).
///
/// A field with `#[says("..")]` speaks with those words for every fault:
/// the author wrote the one sentence that replaces every message.
pub fn message(field: Option<&Field>, fault: &Fault) -> String {
    if let Some(says) = field.and_then(|f| f.says) {
        return says.to_string();
    }
    let flaw = &fault.flaw;
    let node = field.map(|f| f.node.bare());
    let limit = flaw.limit;
    match flaw.code {
        Code::Missing => match node {
            Some(Node::OneOf(_)) => "Choose an option".to_string(),
            _ => "Enter a value".to_string(),
        },
        Code::TooSmall => match node {
            Some(Node::Text(_)) => format!("Enter at least {}", characters(limit)),
            Some(Node::List { .. }) => format!("Choose at least {limit}"),
            _ => format!("Enter {limit} or more"),
        },
        Code::TooBig => match node {
            Some(Node::Text(_)) => format!("Enter at most {}", characters(limit)),
            Some(Node::List { .. }) => format!("Choose at most {limit}"),
            _ => format!("Enter {limit} or less"),
        },
        Code::NotMultiple => format!("Enter a multiple of {limit}"),
        Code::NotFinite => "Enter a finite number".to_string(),
        Code::WrongType => match node {
            Some(Node::Int(_)) => "Enter a whole number".to_string(),
            Some(Node::Real(_)) => "Enter a number".to_string(),
            Some(Node::List { .. }) => "Choose from the options".to_string(),
            _ => "Enter a valid value".to_string(),
        },
        Code::OutsideSet => "Choose one of the options".to_string(),
        Code::BadShape => match node {
            // The shape's own phrase is a noun ("an email address"), so it
            // reads after "Enter". A prefix, suffix or part rule says what
            // went wrong instead.
            Some(Node::Text(facts)) if facts.shape != TextShape::Free && !wrong(flaw.says) => {
                format!("Enter {}", flaw.says)
            }
            _ => capital(flaw.says),
        },
        Code::Unexpected => "Not a field of this form".to_string(),
        // The author's own rule: its words, as written.
        Code::Custom => capital(flaw.says),
    }
}

/// The message on a locked field the body named (FB32): the mask changed
/// after the page was drawn, or the body was forged. Not a fault of zod's,
/// but a message all the same, so phase 7 translates it here too.
pub fn locked() -> String {
    "Can no longer be changed".to_string()
}

/// `3 characters`, `1 character`.
fn characters(n: i128) -> String {
    if n == 1 {
        "1 character".to_string()
    } else {
        format!("{n} characters")
    }
}

/// A prefix, suffix or part rule: zod's phrase names the mistake.
fn wrong(says: &str) -> bool {
    says.starts_with("wrong ") || says.starts_with("missing ")
}

fn capital(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zod::{Flaw, Path};

    fn fault(flaw: Flaw) -> Fault {
        Fault {
            flaw,
            path: Path::root(),
            label: None,
        }
    }

    #[test]
    fn a_message_holds_the_limit_and_never_what_was_found() {
        let text = Field::of(
            "password",
            Node::Text(zod::TextFacts {
                min: 8,
                max: usize::MAX,
                shape: TextShape::Free,
                starts: None,
                ends: None,
                holds: None,
            }),
        );
        let said = message(
            Some(&text),
            &fault(Flaw::bound(Code::TooSmall, "too short", 8, 5)),
        );
        assert_eq!(said, "Enter at least 8 characters");
        assert!(!said.contains('5'), "the length found is never said");
    }

    #[test]
    fn a_fault_with_no_field_speaks_for_the_form() {
        assert_eq!(
            message(None, &fault(Flaw::rule(Code::Unexpected, "unknown field"))),
            "Not a field of this form"
        );
        assert_eq!(
            message(
                None,
                &fault(Flaw::rule(Code::Custom, "the dates are crossed"))
            ),
            "The dates are crossed"
        );
    }
}
