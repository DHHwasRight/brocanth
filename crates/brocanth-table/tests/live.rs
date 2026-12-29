//! The live filter form in a real browser (T59–T61).
//!
//! Typing, focus, the caret and the history do not exist in a stub DOM.
//! These cases run in headless Chrome on one page with the script a
//! generated project serves (the vendored dp-swap, dp-morph, dp-query) and
//! `tests/live/live.test.js`. The table is the shipped `DataTable`, drawn
//! from a `TableView` built here, so the browser sees the markup the
//! component writes. The answers the browser may ask for are drawn here
//! too, one page per URL, and the script's server stub serves them: a URL
//! with no page is a 404 the case sees.
//!
//! The header's select-all box (T113–T117) runs on a second page that also
//! holds dp-window, whose second block runs the box, with
//! `tests/live/select.test.js`. Its markup and the page with no script are
//! checked here without a browser.
//!
//! The harness is brocanth-middleware's `tests/morph/chrome.rs` (M12),
//! which skips the cases without Chrome.

#[path = "../../brocanth-middleware/tests/morph/chrome.rs"]
mod chrome;

use std::path::Path;

use brocanth_middleware::scaffold::{DP_MORPH, DP_QUERY, DP_WINDOW};
use brocanth_table::pagination::{Page, Pager};
use brocanth_table::views::DataTable;
use brocanth_table::{
    ActionsView, CellView, ColumnOption, ColumnsView, FieldKind, FieldView, FiltersView,
    HeaderView, Labels, RowView, TableView,
};
use brocanth_test::{Form, Html};
use rsx::Template as _;

const CASES: &str = include_str!("live/live.test.js");
const SELECT: &str = include_str!("live/select.test.js");

/// The posts the table lists: id, title, status.
const POSTS: [(u32, &str, &str); 4] = [
    (1, "Rust in production", "published"),
    (2, "Rusty nails", "draft"),
    (3, "Go away", "published"),
    (4, "Ruby gems", "draft"),
];

/// The URL the filter form loads for `q` and `status`: its fields in
/// order, then its hidden sort, as a browser builds a GET form's URL.
fn url(q: &str, status: &str) -> String {
    format!("/posts?q={q}&status={status}&sort=title")
}

/// The table for `q` and `status`: the rows whose title holds `q` (any
/// case) and whose status is `status`, when set.
fn view(q: &str, status: &str) -> TableView {
    let rows: Vec<RowView> = POSTS
        .iter()
        .filter(|(_, title, s)| {
            title.to_lowercase().contains(&q.to_lowercase()) && (status.is_empty() || *s == status)
        })
        .map(|(id, title, s)| RowView {
            id: format!("posts-row-{id}"),
            key: id.to_string(),
            cells: [title, s]
                .iter()
                .map(|text| CellView {
                    text: (*text).to_string(),
                    markup: None,
                    href: None,
                    align: "start",
                    pin: None,
                    style: None,
                    title: None,
                })
                .collect(),
            select_label: format!("Select “{title}”"),
            index: None,
        })
        .collect();
    let total = rows.len() as u64;
    let page = Page::new(1, 10, total);
    let filtered = format!("q={q}&status={status}&");
    let labels = Labels::default();
    TableView {
        id: "posts".into(),
        caption: "Posts".into(),
        headers: vec![
            HeaderView {
                id: "title".into(),
                label: "Title".into(),
                aria_sort: Some("ascending"),
                sort_href: Some(format!("/posts?{filtered}sort=-title")),
                align: "start",
                pin: None,
                width: None,
                style: None,
            },
            HeaderView {
                id: "status".into(),
                label: "Status".into(),
                aria_sort: None,
                sort_href: None,
                align: "start",
                pin: None,
                width: None,
                style: None,
            },
        ],
        rows,
        pager: Pager::with(page, Pager::SPAN, |n| format!("/posts?{filtered}page={n}")),
        summary: match page.range() {
            Some((first, last)) => (labels.summary)(first, last, total),
            None => labels.empty.clone(),
        },
        estimated: false,
        empty: page.is_empty(),
        filters: FiltersView {
            id: "posts-filters".into(),
            action: "/posts".into(),
            fields: vec![FieldView {
                name: "status".into(),
                id: "posts-filter-status".into(),
                label: "Status".into(),
                kind: FieldKind::Choice(vec![
                    ("draft".into(), "draft".into()),
                    ("published".into(), "published".into()),
                ]),
                value: status.into(),
                counts: Vec::new(),
            }],
            search: Some(q.into()),
            search_name: "q",
            hidden: vec![("sort".into(), "title".into())],
        },
        columns: ColumnsView {
            id: "posts-columns".into(),
            action: "/posts".into(),
            name: "cols",
            move_name: "move",
            options: ["title", "status"]
                .iter()
                .map(|c| ColumnOption {
                    value: (*c).into(),
                    id: format!("posts-col-{c}"),
                    label: (*c).into(),
                    checked: true,
                    up: None,
                    down: None,
                })
                .collect(),
            hidden: vec![("sort".into(), "title".into())],
        },
        actions: Some(ActionsView {
            id: "posts-actions".into(),
            action: "/posts".into(),
            actions: vec![("publish".into(), "Publish".into())],
            query: format!("q={q}&status={status}"),
            total,
            matching_label: (labels.apply_matching)(total),
            hidden: Vec::new(),
        }),
        labels,
        more: None,
        window: None,
    }
}

/// The page at `q` and `status`: the table in a `<main>`, as a layout
/// would hold it.
fn page(q: &str, status: &str) -> String {
    let table = DataTable {
        table: &view(q, status),
    }
    .render_to_string()
    .expect("the components render");
    format!("<main>{table}</main>")
}

/// A JSON string: what `JSON.parse` reads back as `text`, safe inside a
/// `<script>`.
fn json(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '<' => out.push_str("\\u003c"),
            c if u32::from(c) < 0x20 => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The vendored dp-swap build the generator writes. Read, not linked: the
/// file belongs to the CLI.
fn dpswap() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../brocanth-cli/vendor/dpswap.min.js");
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

#[test]
fn the_filter_form_is_live_in_a_browser() {
    let Some(chrome) = chrome::find() else { return };
    // The pages a case may ask for. Each case says which one it expects;
    // a debounce that let a key through would ask for one not here.
    let answers = [("rust", ""), ("", "draft"), ("rust", "draft")]
        .iter()
        .map(|(q, status)| format!("{}: {}", json(&url(q, status)), json(&page(q, status))))
        .collect::<Vec<_>>()
        .join(",\n");
    let data = format!(
        "const START = {};\nconst PAGES = {{\n{answers}\n}};\nconst URLS = {{ typed: {}, draft: {}, both: {} }};\n",
        json(&page("", "")),
        json(&url("rust", "")),
        json(&url("", "draft")),
        json(&url("rust", "draft")),
    );
    let page = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"></head><body>\
         <div id=\"stage\"></div><pre id=\"results\"></pre>\
         <script>{}</script><script>{DP_MORPH}</script><script>{DP_QUERY}</script>\
         <script>{data}</script><script>{CASES}</script></body></html>",
        dpswap()
    );
    chrome::run_cases(&chrome, "table-live", &page, 4);
}

/// The select-all box as the server draws it (T113): in the header row,
/// joined to the actions form, labelled for a screen reader, `hidden` and
/// with no `name`. With no script the page is what it was: the box is not
/// drawn, and the actions form posts the same fields.
#[test]
fn the_select_all_box_is_hidden_and_posts_nothing_with_no_script() {
    let html = Html::new(page("", ""));
    let boxes: Vec<_> = html
        .tags("input")
        .into_iter()
        .filter(|f| f.has_attr("data-table-select-all"))
        .collect();
    assert_eq!(boxes.len(), 1, "{}", html.source());
    let source = html.source();
    let at = source.find("data-table-select-all").expect("the box");
    assert!(
        source.find("<thead>") < Some(at) && Some(at) < source.find("</thead>"),
        "in the header row: {source}"
    );
    let select_all = &boxes[0];
    assert_eq!(select_all.attr("type"), Some("checkbox"));
    assert_eq!(select_all.attr("id"), Some("posts-select-all"));
    assert_eq!(select_all.attr("form"), Some("posts-actions"));
    assert_eq!(
        select_all.attr("aria-label"),
        Some("Select every row on this page")
    );
    assert!(select_all.has_attr("hidden"), "drawn only with a script");
    assert_eq!(select_all.attr("name"), None, "a submit never sends it");

    // The no-script path: one box a row, and "every matching row".
    let keys = html
        .fields()
        .into_iter()
        .filter(|f| f.attr("name") == Some("key"))
        .count();
    assert_eq!(keys, 4);
    let sent = Form::from_page(&html, "/posts", "posts-actions")
        .submit_with("Apply to all 4 matching rows");
    let body = String::from_utf8_lossy(sent.body_bytes()).into_owned();
    assert_eq!(body, "action=publish&query=q%3D%26status%3D&scope=matching");
}

/// The select-all box in a browser (T113–T117): dp-window's second block
/// shows it, it ticks and clears the page's row boxes, it is mixed when
/// some are ticked, and it stays right through a live filter swap and rows
/// that come or go (`tests/live/select.test.js`).
#[test]
fn the_select_all_box_rules_the_page_s_rows_in_a_browser() {
    let Some(chrome) = chrome::find() else { return };
    let data = format!(
        "const START = {};\nconst PAGES = {{ {}: {} }};\nconst URLS = {{ typed: {} }};\n",
        json(&page("", "")),
        json(&url("rust", "")),
        json(&page("rust", "")),
        json(&url("rust", "")),
    );
    let page = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"></head><body>\
         <div id=\"stage\"></div><pre id=\"results\"></pre>\
         <script>{}</script><script>{DP_MORPH}</script><script>{DP_QUERY}</script>\
         <script>{DP_WINDOW}</script><script>{data}</script><script>{SELECT}</script></body></html>",
        dpswap()
    );
    chrome::run_cases(&chrome, "table-select", &page, 6);
}
