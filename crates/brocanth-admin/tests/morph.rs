//! dp-morph in the admin: the layout inlines it, so a panel's form that
//! posts with `dp-swap="morph"` keeps what the user typed.
//!
//! The browser case loads a real admin page in headless Chrome, with the
//! layout's four scripts, and answers the post with the page the admin
//! renders for it. The harness is brocanth-middleware's
//! `tests/morph/chrome.rs`; it skips the case without Chrome.

#[path = "../../brocanth-middleware/tests/morph/chrome.rs"]
mod chrome;

use std::sync::Arc;

use async_trait::async_trait;
use brocanth_admin::admin::AdminError;
use brocanth_admin::panel::{Panel, PanelPage, PanelRequest};
use brocanth_admin::policy::{policy_fn, Principal};
use brocanth_admin::rt::block_on;
use brocanth_admin::{Admin, AdminConfig, Discovery, Fixture, Submission};

struct Staff;

/// A note with one field. A POST answers with the form again and an error,
/// as a failed validation does.
struct Notes;

#[async_trait]
impl Panel for Notes {
    fn key(&self) -> &str {
        "notes"
    }

    fn label(&self) -> String {
        "Notes".to_string()
    }

    async fn render(&self, r: PanelRequest<'_>) -> Result<Option<PanelPage>, AdminError> {
        let url = r.url("");
        let (error, value) = match r.post {
            true => (
                r#"<p role="alert">Too short</p>"#,
                r.submission.get("note").unwrap_or_default().to_string(),
            ),
            false => ("", String::new()),
        };
        Ok(Some(PanelPage::body(
            "Notes",
            format!(
                r##"<div id="note-box"><form method="post" action="{url}" dp-post="{url}"
                     dp-target="#note-box" dp-select="#note-box form" dp-swap="morph">
                     {error}<input id="note" name="note" value="{value}">
                     <button type="submit">Save</button></form></div>"##
            ),
        )))
    }
}

fn admin() -> Admin {
    Admin::new(
        Arc::new(Fixture::blog()),
        AdminConfig::new()
            .discovering(Discovery::new().under("blog::models"))
            .panel(Notes)
            .unscoped_rows_unsafe_for_development()
            .with_policy(policy_fn(|_: &Principal<'_>, _| true)),
    )
}

fn page(admin: &Admin, method: &str, form: Submission) -> String {
    let response =
        block_on(admin.dispatch(Principal::new(&Staff), method, "/admin/notes", "", &form))
            .expect("dispatch");
    response.html().expect("a page").to_string()
}

#[test]
fn the_layout_inlines_dp_morph() {
    let html = page(&admin(), "GET", Submission::new());
    assert!(
        html.contains(&format!(
            "<script>{}</script>",
            brocanth_admin::MORPH_SCRIPT
        )),
        "the morph script, inline as it is"
    );
    assert_eq!(
        brocanth_admin::MORPH_SCRIPT,
        brocanth_middleware::dp::MORPH,
        "the hash the default policy holds"
    );
    assert!(
        html.contains(&format!(
            "<script>{}</script>",
            brocanth_admin::QUERY_SCRIPT
        )),
        "the query script, inline as it is"
    );
    assert_eq!(brocanth_admin::QUERY_SCRIPT, brocanth_middleware::dp::QUERY);
}

#[test]
fn a_panel_form_keeps_a_typed_value_across_a_morph() {
    let Some(chrome) = chrome::find() else { return };
    let admin = admin();
    let shown = page(&admin, "GET", Submission::new());
    let posted = page(&admin, "POST", Submission::new().with("note", "Ada"));
    assert!(posted.contains(r#"value="Ada""#), "the server's echo");

    let cases = CASES.replace("@POSTED@", &js_string(&posted));
    let end = shown.rfind("</body>").expect("a body");
    let html = format!(
        "{}<pre id=\"results\"></pre><script>{cases}</script>{}",
        &shown[..end],
        &shown[end..]
    );
    chrome::run_cases(&chrome, "admin-morph", &html, 1);
}

/// The case, after the layout's scripts. The user types on while the post
/// is in flight; the 422 brings the error and the value that was posted.
const CASES: &str = r##"
(async () => {
  const lines = [];
  try {
    const note = document.getElementById("note");
    const reply = async () =>
      new Response(@POSTED@, { status: 422, headers: { "content-type": "text/html" } });
    dpmutate.config.fetch = reply;
    note.value = "Ada Lovelace";
    note.focus();
    note.setSelectionRange(3, 3);
    let done = false;
    document.addEventListener("dp:afterRequest", () => (done = true), { once: true });
    note.form.requestSubmit();
    for (let i = 0; i < 100 && !done; i++) await new Promise((r) => setTimeout(r, 0));
    const fail = (message) => { throw new Error(message); };
    if (!done) fail("no request");
    if (!document.querySelector('#note-box [role="alert"]')) fail("no error shown");
    if (document.getElementById("note") !== note) fail("a new field");
    if (note.value !== "Ada Lovelace") fail(`the typed value: ${note.value}`);
    if (document.activeElement !== note) fail("focus");
    if (note.selectionStart !== 3) fail(`the caret: ${note.selectionStart}`);
    if (document.querySelectorAll("#note-box form").length !== 1) fail("one form");
    lines.push("ok a panel form keeps a typed value across a morph");
  } catch (error) {
    lines.push(`FAIL a panel form keeps a typed value across a morph: ${error}`);
  }
  lines.push(`done ${lines.filter((l) => l.startsWith("ok ")).length}`);
  document.getElementById("results").textContent = lines.join("\n");
})();
"##;

/// `text` as a JavaScript string literal that is safe inside `<script>`.
fn js_string(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '<' => out.push_str("\\u003c"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
