//! The list's select-all box in a browser: the admin draws it `hidden` in
//! its own grid, and dp-select (the second block of dp-window, which the
//! layout inlines) shows it and keeps it right (docs/tanstack.md T122).
//!
//! The cases load a real admin list page in headless Chrome, with the
//! layout's five scripts and no other, and answer a boosted sort with the
//! page the admin renders for it. The harness is brocanth-middleware's
//! `tests/morph/chrome.rs`; it skips the cases without Chrome.

#[path = "../../brocanth-middleware/tests/morph/chrome.rs"]
mod chrome;

use std::sync::Arc;

use brocanth_admin::actions::BulkAction;
use brocanth_admin::policy::AllowAllUnsafeForDevelopment;
use brocanth_admin::rt::block_on;
use brocanth_admin::{Admin, AdminConfig, Discovery, Fixture, Principal, Submission};

fn admin() -> Admin {
    Admin::new(
        Arc::new(Fixture::blog()),
        AdminConfig::new()
            .at("/admin")
            .action(BulkAction::delete_selected())
            .discovering(Discovery::new().under("blog::models"))
            .unscoped_rows_unsafe_for_development()
            .with_policy(AllowAllUnsafeForDevelopment),
    )
}

fn page(admin: &Admin, query: &str) -> String {
    let response = block_on(admin.dispatch(
        Principal::anonymous(),
        "GET",
        "/admin/post",
        query,
        &Submission::new(),
    ))
    .expect("dispatch");
    response.html().expect("a page").to_string()
}

#[test]
fn the_admins_select_all_box_works_in_a_browser() {
    let Some(chrome) = chrome::find() else { return };
    let admin = admin();
    let shown = page(&admin, "");
    let sorted = page(&admin, "sort=title&dir=asc");
    assert!(
        shown.contains(r#"href="/admin/post?sort=title&amp;dir=asc""#),
        "the header link the case clicks"
    );

    let cases = CASES.replace("@SORTED@", &js_string(&sorted));
    let end = shown.rfind("</body>").expect("a body");
    let html = format!(
        "{}<pre id=\"results\"></pre><script>{cases}</script>{}",
        &shown[..end],
        &shown[end..]
    );
    chrome::run_cases(&chrome, "admin-select", &html, 5);
}

/// The cases, after the layout's scripts. Each one starts from the page as
/// the server drew it: two posts, every box clear.
const CASES: &str = r##"
(async () => {
  const lines = [];
  const fail = (message) => { throw new Error(message); };
  const equal = (actual, expected, message) => {
    if (actual !== expected) fail(`${message}: expected ${JSON.stringify(expected)}, got ${JSON.stringify(actual)}`);
  };
  const wait = (ms = 0) => new Promise((resolve) => setTimeout(resolve, ms));
  const until = async (ok, message) => {
    for (let i = 0; i < 400; i++) {
      if (ok()) return;
      await wait(5);
    }
    fail(`never: ${message}`);
  };
  const all = () => document.getElementById("admin-select-all");
  const rows = () => Array.from(document.querySelectorAll("tbody input[name=pk]"));
  const ticked = () => rows().filter((box) => box.checked).map((box) => box.value).join(" ");
  const state = (box = all()) =>
    box.hidden ? "hidden" : box.indeterminate ? "mixed" : box.checked ? "ticked" : "clear";
  const clear = () => {
    for (const box of rows()) if (box.checked) box.click();
  };

  const fetched = [];
  dpswap.config.fetch = async (input) => {
    const url = new URL(String(input), location.href);
    fetched.push(url.pathname + url.search);
    return new Response(@SORTED@, { status: 200, headers: { "content-type": "text/html" } });
  };
  // A file page cannot push a path.
  history.pushState = () => {};

  const cases = [
    ["the box shows, clear, in the header, with its label", async () => {
      equal(state(), "clear", "the box");
      equal(all().getAttribute("aria-label"), "Select every row on this page", "its label");
      if (!all().closest("thead")) fail("not in the header");
      equal(rows().length, 2, "two rows");
    }],
    ["a tick ticks every row box, and a clear clears them", async () => {
      all().click();
      equal(ticked(), "1 2", "the rows after a tick");
      equal(state(), "ticked", "the box");
      all().click();
      equal(ticked(), "", "the rows after a clear");
      equal(state(), "clear", "the box");
    }],
    ["one row makes it mixed, both make it ticked", async () => {
      rows()[0].click();
      equal(state(), "mixed", "one of two");
      rows()[1].click();
      equal(state(), "ticked", "two of two");
      clear();
      equal(state(), "clear", "none");
    }],
    ["the actions form posts the row keys and nothing of the box", async () => {
      all().click();
      const form = document.getElementById("admin-actions");
      const names = Array.from(new FormData(form).entries()).map(([k, v]) => `${k}=${v}`);
      equal(names.join("&"), "action=delete_selected&pk=1&pk=2", "the post");
      clear();
    }],
    ["after a boosted sort the new page's box shows, clear, for its rows", async () => {
      all().click();
      const link = document.querySelector('thead a[href="/admin/post?sort=title&dir=asc"]');
      if (!link) fail("no sort link");
      link.click();
      await until(() => fetched.length === 1 && rows()[0]?.value === "2", "the sorted rows");
      equal(fetched[0], "/admin/post?sort=title&dir=asc", "the boosted request");
      await until(() => state() === "clear", "the box shown again");
      equal(ticked(), "", "the new rows are clear");
      all().click();
      equal(ticked(), "2 1", "a tick ticks the new rows");
    }],
  ];

  if (document.readyState === "loading") {
    await new Promise((resolve) => document.addEventListener("DOMContentLoaded", resolve, { once: true }));
  }
  let ran = 0;
  for (const [name, run] of cases) {
    try {
      await run();
      lines.push(`ok ${name}`);
      ran += 1;
    } catch (error) {
      lines.push(`FAIL ${name}: ${String(error).replace(/\n/g, " ")}`);
    }
  }
  lines.push(`done ${ran}`);
  document.getElementById("results").textContent = lines.join("\n");
})();
"##;

/// `text` as a JavaScript string literal that is safe inside a `<script>`.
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
