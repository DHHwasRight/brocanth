//! A property every form struct can run: it survives its own form.

use std::fmt::Debug;

use brocanth_input::Entrance;
use brocanth_test::{Form as PageForm, Html};
use rsx::Template as _;

use crate::views::AutoForm;
use crate::{read, FieldView, Form, Widget};

/// Draw `T::edit(value)`, read the markup back as a browser would
/// (`brocanth_test::Form`), submit it unchanged, read the body through the
/// entrance's form path (`Entrance::form_input`, which reads the dotted
/// names of nested structs and rows), and assert the value that comes
/// back equals `value`.
///
/// A widget that drops a field, a choice that does not come back selected,
/// a box that cannot be unticked, a nested field or a row that does not
/// come back, or a blank extra row that is not dropped fails it.
///
/// # Limits
///
/// A form never sends back what it never drew, so these fields cannot
/// round-trip and the call panics with a `help:` line naming the field:
///
/// - a secret (`widget = "password"`): never drawn again;
/// - a file (`Upload`, phase 5): a browser cannot refill a file input;
/// - a locked field (phase 4): drawn as `<output>`, with no name.
///
/// Test those through a page test instead.
pub fn round_trip<T: Form + PartialEq + Debug>(value: &T) {
    let view = T::edit(value).at("/round-trip");
    refuse_undrawn(&view.view().fields);
    let markup = AutoForm { form: view.view() }
        .render_to_string()
        .expect("the form renders");
    let page = Html::new(markup.clone());
    let form = PageForm::from_page(&page, "/", "/round-trip");
    let body = form
        .values()
        .into_iter()
        .map(|(name, value)| format!("{}={}", encode(&name), encode(&value)))
        .collect::<Vec<_>>()
        .join("&");
    let input = Entrance::new(
        Some("application/x-www-form-urlencoded"),
        "",
        body.as_bytes(),
    )
    .form_input()
    .unwrap_or_else(|why| panic!("the entrance refused the form's own body: {why}\nbody: {body}"));
    match read::<T>(input) {
        Ok(back) => assert_eq!(
            &back, value,
            "the value that came back differs\nbody: {body}\nform: {markup}"
        ),
        Err(refused) => panic!(
            "the form refused its own markup: {:?}\nbody: {body}\nform: {markup}",
            refused.view().summary()
        ),
    }
}

/// A secret or a file, at any depth, panics with a `help:` line (FB35).
fn refuse_undrawn(fields: &[FieldView]) {
    for field in fields {
        assert!(
            !matches!(field.widget, Widget::Password | Widget::File),
            "`{}` is a {:?} field, and a form never draws it back\n\
             help: round_trip cannot cover a secret or a file; test it with a page test",
            field.name,
            field.widget
        );
        refuse_undrawn(&field.fields);
    }
}

fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            b' ' => out.push('+'),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}
