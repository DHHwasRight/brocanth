//! The words of a form: the one place a fault becomes a message, and the
//! place each word a form draws is looked up in the request's locale.
//!
//! A message is built from the fault's code and its limit, never by
//! parsing zod's own phrase (FB14, FB40). [`message`] gives the English
//! text, which is also the text when a catalog lacks a key; [`message_in`]
//! asks the request first, through [`Chrome::form_text`] and
//! [`Chrome::form_number`]. A generated project with `i18n` answers them
//! from its catalogs (`docs/form-builder.md` §16).
//!
//! A message never holds the value, and never the number zod found (the
//! length of a password is a fact about the password, FB33). It holds the
//! limit, which the form already shows as `minlength` and `maxlength`.
//! This holds in every locale: no key takes the value or the count found.
//!
//! # The keys
//!
//! A key with no number is read by name ([`Chrome::form_text`]). A key
//! with a number is read with it ([`Chrome::form_number`]): the ones in
//! [`NUMBER_KEYS`]. Every key starts with `forms.`.
//!
//! | Key | English | Number |
//! |---|---|---|
//! | `forms.summary_title` | There is a problem | |
//! | `forms.error_prefix` | `Error: ` | |
//! | `forms.separator` | `: ` (between a label and its message in the summary) | |
//! | `forms.yes`, `forms.no` | Yes, No (a locked checkbox) | |
//! | `forms.add`, `forms.remove` | Add, Remove (before a row's name: `Add line`, `Remove line 2`) | |
//! | `forms.error.missing.value`, `.choice` | Enter a value, Choose an option | |
//! | `forms.error.too_small.text`, `.list` | Enter at least 3 characters, Choose at least 2 | a plural count |
//! | `forms.error.too_small.number` | Enter 13 or more | a number |
//! | `forms.error.too_big.text`, `.list`, `.number` | the same, at most | as above |
//! | `forms.error.not_multiple` | Enter a multiple of 5 | a number |
//! | `forms.error.not_finite` | Enter a finite number | |
//! | `forms.error.wrong_type.whole`, `.number`, `.list`, `.value` | Enter a whole number, .. | |
//! | `forms.error.outside_set` | Choose one of the options | |
//! | `forms.error.bad_shape.<shape>` | Enter an email address, .. (`email`, `slug`, `digits`, ..) | |
//! | `forms.error.bad_shape.prefix`, `.suffix`, `.part` | Wrong prefix, .. | |
//! | `forms.error.unexpected` | Not a field of this form | |
//! | `forms.error.locked` | Can no longer be changed | |
//! | `forms.error.blank`, `.invalid`, `.taken` | a model's default message | |
//! | `forms.error.too_short`, `.too_long`, `.wrong_length` | a model's default message | a plural count |
//! | `forms.<form>.submit` | `#[form(submit)]` | |
//! | `forms.<form>.<path>.label`, `.help`, `.placeholder`, `.says` | the struct's literal | |
//! | `forms.<form>.<path>.choices.<value>` | the choice's label | |
//! | `forms.<form>.<path>.row` | a rows field's `row` (`Line`): the legends `Line 2` | |
//!
//! `<form>` is the struct's name in `snake_case` ([`form_key`]); `<path>`
//! is the field's path with no row index (`address.city`, `lines.qty`). A custom
//! rule's own words (`Code::Custom`) have no key: the author wrote them.

use zod::{Code, Fault, Field, Node, TextShape};

use crate::typed::Chrome;

/// The keys [`Chrome::form_number`] answers: each takes one number. A
/// plural takes it as its count; the others format it as a number.
pub const NUMBER_KEYS: &[&str] = &[
    "forms.error.too_small.text",
    "forms.error.too_small.list",
    "forms.error.too_small.number",
    "forms.error.too_big.text",
    "forms.error.too_big.list",
    "forms.error.too_big.number",
    "forms.error.not_multiple",
    "forms.error.too_short",
    "forms.error.too_long",
    "forms.error.wrong_length",
];

/// The message for `fault` on `field`, or on the form when `field` is
/// `None` (a whole-struct rule, an unknown field of a strict struct), in
/// English: the text with no catalog.
///
/// A field with `#[says("..")]` speaks with those words for every fault:
/// the author wrote the one sentence that replaces every message.
pub fn message(field: Option<&Field>, fault: &Fault) -> String {
    message_in(&(), "", field, fault)
}

/// [`message`] in the request's locale: the key of the fault, read from
/// the request's catalog, or the English text when it has none. `at` is
/// the field's key under `forms.`: the struct's key ([`form_key`]) and
/// the field's path with no row index (`order.lines.qty`), for a
/// `#[says]` key; empty for none.
pub fn message_in(request: &dyn Chrome, at: &str, field: Option<&Field>, fault: &Fault) -> String {
    if let Some(says) = field.and_then(|f| f.says) {
        if at.is_empty() {
            return says.to_string();
        }
        return text(request, &format!("forms.{at}.says"), says);
    }
    let (key, number, english) = spoken(field, fault);
    match key {
        Some(key) => say(request, &key, number, english),
        None => english,
    }
}

/// The message on a locked field the body named (FB32): the mask changed
/// after the page was drawn, or the body was forged. Not a fault of zod's,
/// but a message all the same.
pub fn locked() -> String {
    locked_in(&())
}

/// [`locked`] in the request's locale: `forms.error.locked`.
pub fn locked_in(request: &dyn Chrome) -> String {
    text(request, "forms.error.locked", "Can no longer be changed")
}

/// A message a write gave, for `refused_after`: words to draw as they are,
/// or a model rule's code and number, which a catalog can translate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Said<'a> {
    /// Words the page or the model's author wrote: drawn as they are.
    Words(&'a str),
    /// A model rule's default message (`blank`, `too_short`, `taken`, ..):
    /// translated from `forms.error.<code>` with `count`, or drawn as
    /// `english` when the catalog has no key.
    Rule {
        /// The rule's code, `brocanth_model::Entry::code`.
        code: &'a str,
        /// The rule's number: a length.
        count: Option<u64>,
        /// The model's own text.
        english: &'a str,
    },
}

impl<'a> From<&'a str> for Said<'a> {
    fn from(words: &'a str) -> Self {
        Said::Words(words)
    }
}

impl<'a> From<&'a String> for Said<'a> {
    fn from(words: &'a String) -> Self {
        Said::Words(words)
    }
}

/// The text of `said` in the request's locale.
pub fn said_in(request: &dyn Chrome, said: Said<'_>) -> String {
    match said {
        Said::Words(words) => words.to_string(),
        Said::Rule {
            code,
            count,
            english,
        } => {
            let key = format!("forms.error.{code}");
            match (code, count) {
                ("blank" | "invalid" | "taken", _) => text(request, &key, english),
                ("too_short" | "too_long" | "wrong_length", Some(n)) => {
                    say(request, &key, Some(i128::from(n)), english.to_string())
                }
                _ => english.to_string(),
            }
        }
    }
}

/// The text of a key with no number, or `english` when the request's
/// catalog has none.
pub fn text(request: &dyn Chrome, key: &str, english: &str) -> String {
    request
        .form_text(key)
        .unwrap_or_else(|| english.to_string())
}

/// The key of a form struct: its name in `snake_case`, with no path and
/// no generic arguments. `PostForm` is `post_form`; its label keys are
/// `forms.post_form.<field>.label`.
pub fn form_key<T: ?Sized>() -> String {
    let name = std::any::type_name::<T>();
    let name = name.split('<').next().unwrap_or(name);
    let name = name.rsplit("::").next().unwrap_or(name);
    let mut out = String::with_capacity(name.len() + 4);
    let mut before: Option<char> = None;
    for c in name.chars() {
        if c.is_uppercase() {
            if before.is_some_and(|b| b.is_lowercase() || b.is_ascii_digit()) {
                out.push('_');
            }
            out.extend(c.to_lowercase());
        } else {
            out.push(c);
        }
        before = Some(c);
    }
    out
}

/// A key and its number, read from the request, or the English text.
fn say(request: &dyn Chrome, key: &str, number: Option<i128>, english: String) -> String {
    let found = match number {
        None => request.form_text(key),
        // A limit past `i64` has no catalog text: it stays English.
        Some(n) => i64::try_from(n)
            .ok()
            .and_then(|n| request.form_number(key, n)),
    };
    found.unwrap_or(english)
}

/// The key of a fault, its number, and its English text. No key for a
/// custom rule's own words.
fn spoken(field: Option<&Field>, fault: &Fault) -> (Option<String>, Option<i128>, String) {
    let flaw = &fault.flaw;
    let node = field.map(|f| f.node.bare());
    let limit = flaw.limit;
    let key = |k: &str| Some(format!("forms.error.{k}"));
    match flaw.code {
        Code::Missing => match node {
            Some(Node::OneOf(_)) => (key("missing.choice"), None, "Choose an option".into()),
            _ => (key("missing.value"), None, "Enter a value".into()),
        },
        Code::TooSmall => match node {
            Some(Node::Text(_)) => (
                key("too_small.text"),
                Some(limit),
                format!("Enter at least {}", characters(limit)),
            ),
            Some(Node::List { .. }) => (
                key("too_small.list"),
                Some(limit),
                format!("Choose at least {limit}"),
            ),
            _ => (
                key("too_small.number"),
                Some(limit),
                format!("Enter {limit} or more"),
            ),
        },
        Code::TooBig => match node {
            Some(Node::Text(_)) => (
                key("too_big.text"),
                Some(limit),
                format!("Enter at most {}", characters(limit)),
            ),
            Some(Node::List { .. }) => (
                key("too_big.list"),
                Some(limit),
                format!("Choose at most {limit}"),
            ),
            _ => (
                key("too_big.number"),
                Some(limit),
                format!("Enter {limit} or less"),
            ),
        },
        Code::NotMultiple => (
            key("not_multiple"),
            Some(limit),
            format!("Enter a multiple of {limit}"),
        ),
        Code::NotFinite => (key("not_finite"), None, "Enter a finite number".into()),
        Code::WrongType => match node {
            Some(Node::Int(_)) => (key("wrong_type.whole"), None, "Enter a whole number".into()),
            Some(Node::Real(_)) => (key("wrong_type.number"), None, "Enter a number".into()),
            Some(Node::List { .. }) => (
                key("wrong_type.list"),
                None,
                "Choose from the options".into(),
            ),
            _ => (key("wrong_type.value"), None, "Enter a valid value".into()),
        },
        Code::OutsideSet => (key("outside_set"), None, "Choose one of the options".into()),
        Code::BadShape => match node {
            // zod's own constant phrases for a prefix, suffix or part rule
            // name the mistake. The shape's phrase is a noun ("an email
            // address"), so it reads after "Enter".
            Some(Node::Text(_)) if wrong(flaw.says).is_some() => (
                wrong(flaw.says).and_then(|k| key(&format!("bad_shape.{k}"))),
                None,
                capital(flaw.says),
            ),
            Some(Node::Text(facts)) if facts.shape != TextShape::Free => (
                shape(facts.shape).and_then(|k| key(&format!("bad_shape.{k}"))),
                None,
                format!("Enter {}", flaw.says),
            ),
            _ => (None, None, capital(flaw.says)),
        },
        Code::Unexpected => (key("unexpected"), None, "Not a field of this form".into()),
        // The author's own rule: its words, as written.
        Code::Custom => (None, None, capital(flaw.says)),
    }
}

/// `3 characters`, `1 character`.
fn characters(n: i128) -> String {
    if n == 1 {
        "1 character".to_string()
    } else {
        format!("{n} characters")
    }
}

/// A prefix, suffix or part rule, by zod's constant phrase: the key's
/// last segment.
fn wrong(says: &str) -> Option<&'static str> {
    match says {
        "wrong prefix" => Some("prefix"),
        "wrong suffix" => Some("suffix"),
        "missing part" => Some("part"),
        _ => None,
    }
}

/// A text shape's key segment.
fn shape(shape: TextShape) -> Option<&'static str> {
    Some(match shape {
        TextShape::Ascii => "ascii",
        TextShape::Alnum => "alnum",
        TextShape::Digits => "digits",
        TextShape::Hex => "hex",
        TextShape::Lower => "lower",
        TextShape::Upper => "upper",
        TextShape::Slug => "slug",
        TextShape::Email => "email",
        TextShape::Uuid => "uuid",
        TextShape::DateIso => "date",
        TextShape::Free => return None,
    })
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

    fn password() -> Field {
        Field::of(
            "password",
            Node::Text(zod::TextFacts {
                min: 8,
                max: usize::MAX,
                shape: TextShape::Free,
                starts: None,
                ends: None,
                holds: None,
            }),
        )
    }

    #[test]
    fn a_message_holds_the_limit_and_never_what_was_found() {
        let said = message(
            Some(&password()),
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

    /// A catalog that knows one key with a number and says which number it
    /// was given.
    struct Counting;

    impl Chrome for Counting {
        fn form_csrf(&self) -> Option<(String, String)> {
            None
        }
        fn form_number(&self, key: &str, number: i64) -> Option<String> {
            (key == "forms.error.too_small.text").then(|| format!("au moins {number}"))
        }
    }

    #[test]
    fn a_catalog_gets_the_limit_and_never_what_was_found() {
        let said = message_in(
            &Counting,
            "signup",
            Some(&password()),
            &fault(Flaw::bound(Code::TooSmall, "too short", 8, 5)),
        );
        assert_eq!(said, "au moins 8");
        let english = message_in(
            &Counting,
            "signup",
            Some(&password()),
            &fault(Flaw::bound(Code::TooBig, "too long", 64, 70)),
        );
        assert_eq!(english, "Enter at most 64 characters", "no key: English");
    }

    /// A catalog that knows one `#[says]` key.
    struct Says;

    impl Chrome for Says {
        fn form_csrf(&self) -> Option<(String, String)> {
            None
        }
        fn form_text(&self, key: &str) -> Option<String> {
            (key == "forms.signup.handle.says").then(|| "Trois à seize lettres".to_string())
        }
    }

    #[test]
    fn a_says_sentence_has_its_own_key_and_falls_back_to_the_literal() {
        let node = Node::Said {
            inner: Box::new(Node::Text(zod::TextFacts {
                min: 3,
                max: 16,
                shape: TextShape::Free,
                starts: None,
                ends: None,
                holds: None,
            })),
            says: "Pick 3 to 16 letters",
        };
        let handle = Field::of("handle", node);
        let too_short = fault(Flaw::bound(Code::TooSmall, "too short", 3, 1));
        assert_eq!(
            message_in(&Says, "signup.handle", Some(&handle), &too_short),
            "Trois à seize lettres"
        );
        assert_eq!(
            message_in(&Says, "login.handle", Some(&handle), &too_short),
            "Pick 3 to 16 letters",
            "no key: the literal"
        );
        assert_eq!(message(Some(&handle), &too_short), "Pick 3 to 16 letters");
    }

    #[test]
    fn a_form_key_is_the_struct_in_snake_case() {
        struct PostForm;
        struct Signup2Step;
        assert_eq!(form_key::<PostForm>(), "post_form");
        assert_eq!(form_key::<Signup2Step>(), "signup2_step");
        assert_eq!(form_key::<Vec<PostForm>>(), "vec");
    }
}
