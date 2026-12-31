//! The admin's forms on the shared form view (docs/form-builder.md §5,
//! phase 6): each refused field links its messages through
//! `aria-describedby`, the error summary is the one alert and links each
//! message to a real control, the form says `novalidate`, no inline row
//! control is `required`, and a locked column is an `<output>` that posts
//! nothing. The names a form posts do not change (FB24).

use std::sync::Arc;

use brocanth_admin::policy::AllowAllUnsafeForDevelopment;
use brocanth_admin::rt::block_on;
use brocanth_admin::{
    Admin, AdminConfig, Discovery, Fixture, Inline, Principal, Response, Submission,
};
use brocanth_test::{Element, Html};

fn admin(config: impl FnOnce(AdminConfig) -> AdminConfig) -> Admin {
    Admin::new(
        Arc::new(Fixture::blog()),
        config(
            AdminConfig::new()
                .at("/admin")
                .discovering(Discovery::new().under("blog::models"))
                .unscoped_rows_unsafe_for_development()
                .with_policy(AllowAllUnsafeForDevelopment),
        ),
    )
}

fn with_posts() -> Admin {
    admin(|c| {
        c.model("user", |m| {
            m.inline(Inline::new("post").fields(["title", "views"]))
        })
    })
}

fn get(admin: &Admin, path: &str) -> Response {
    block_on(admin.dispatch(Principal::anonymous(), "GET", path, "", &Submission::new())).unwrap()
}

fn post(admin: &Admin, path: &str, form: Submission) -> Response {
    block_on(admin.dispatch(Principal::anonymous(), "POST", path, "", &form)).unwrap()
}

fn html(response: &Response) -> Html {
    Html::new(response.html().expect("a page"))
}

/// Ada's own fields, as her edit form posts them.
fn ada() -> Submission {
    Submission::new()
        .with("name", "Ada Lovelace")
        .with("email", "ada@example.com")
        .with("bio", "Wrote the first program.")
        .with("role", "editor")
        .with("active", "on")
        .with("joined_at", "1843-10-01T00:00")
}

/// The element with this id, among the ones a form draws.
fn by_id(page: &Html, id: &str) -> Option<Element> {
    [
        "input", "select", "textarea", "output", "div", "p", "fieldset",
    ]
    .iter()
    .flat_map(|tag| page.tags(tag))
    .find(|e| e.attr("id") == Some(id))
}

/// The messages a control's `aria-describedby` reaches: the text of each
/// element it names.
fn described(page: &Html, name: &str) -> String {
    let control = page
        .field(name)
        .unwrap_or_else(|| panic!("a control `{name}`"));
    let ids = control.attr("aria-describedby").unwrap_or_default();
    ids.split_whitespace()
        .map(|id| by_id(page, id).unwrap_or_else(|| panic!("`{id}` names an element")))
        .map(|e| e.text())
        .collect::<Vec<_>>()
        .join(" | ")
}

#[test]
fn a_refused_form_links_each_message_to_its_control() {
    let admin = with_posts();
    let form = ada()
        .with("name", "")
        .with("post-0-pk", "1")
        .with("post-0-title", "x".repeat(121))
        .with("post-0-views", "1843");
    let response = post(&admin, "/admin/user/1", form);
    assert_eq!(response.status(), 422);
    let page = html(&response);

    let name = page.field("name").unwrap();
    assert_eq!(name.attr("aria-invalid"), Some("true"));
    assert!(described(&page, "name").contains("must be filled in"));
    let title = page.field("post-0-title").unwrap();
    assert_eq!(title.attr("aria-invalid"), Some("true"));
    assert!(described(&page, "post-0-title").contains("must be 120 characters or fewer"));
    let views = page.field("post-0-views").unwrap();
    assert_eq!(
        views.attr("aria-invalid"),
        None,
        "a good field is not invalid"
    );
    assert_eq!(views.attr("aria-describedby"), None);

    // The summary: the one alert, focused on load, and each link reaches a
    // control that exists.
    let alerts = ["div", "p", "section", "span"]
        .iter()
        .flat_map(|tag| page.tags(tag))
        .filter(|e| e.attr("role") == Some("alert"))
        .count();
    assert_eq!(alerts, 1, "the summary is the one alert");
    let summary = page
        .tags("div")
        .into_iter()
        .find(|d| d.has_attr("data-error-summary"))
        .expect("the error summary");
    assert_eq!(summary.attr("role"), Some("alert"));
    assert_eq!(summary.attr("tabindex"), Some("-1"));
    assert!(summary.has_attr("autofocus"));
    let links: Vec<String> = summary
        .html()
        .links()
        .iter()
        .filter_map(|a| a.href().map(str::to_string))
        .collect();
    assert_eq!(links, ["#f-name", "#f-post-0-title"]);
    for href in &links {
        assert!(
            by_id(&page, &href[1..]).is_some(),
            "{href} reaches a control"
        );
    }
    summary.html().assert_text("Name: must be filled in");

    // The page title says so first.
    let title = page.tags("title")[0].text();
    assert!(title.starts_with("Error: Edit user"), "{title}");
}

#[test]
fn the_form_says_novalidate_and_posts_the_names_it_did() {
    let admin = with_posts();
    let page = html(&get(&admin, "/admin/user/1/edit"));
    let form = &page.forms()[0];
    assert!(form.has_attr("novalidate"));
    assert_eq!(form.attr("method"), Some("post"));
    assert_eq!(form.attr("action"), Some("/admin/user/1"));
    // A first visit draws no summary and no invalid field.
    assert!(!page
        .tags("div")
        .iter()
        .any(|d| d.has_attr("data-error-summary")));
    assert!(!page.fields().iter().any(|f| f.has_attr("aria-invalid")));
    // The names stay the admin's: the column, and Django's prefixes.
    for name in [
        "name",
        "email",
        "post-0-pk",
        "post-0-title",
        "post-0-views",
        "post-1-title",
    ] {
        page.assert_field(name);
    }
    // Each control has an id its label or the summary can name.
    assert_eq!(page.field("name").unwrap().attr("id"), Some("f-name"));
    assert_eq!(
        page.field("post-0-title").unwrap().attr("id"),
        Some("f-post-0-title")
    );
}

#[test]
fn no_inline_control_is_required_and_a_blank_row_does_not_block_the_save() {
    let admin = with_posts();
    let page = html(&get(&admin, "/admin/user/1/edit"));
    assert!(
        page.field("name").unwrap().has_attr("required"),
        "the parent's own required field keeps its hint"
    );
    let inline: Vec<Element> = page
        .fields()
        .into_iter()
        .filter(|f| f.attr("name").is_some_and(|n| n.starts_with("post-")))
        .collect();
    assert!(!inline.is_empty());
    for field in &inline {
        assert!(
            !field.has_attr("required"),
            "{:?} is required",
            field.attr("name")
        );
    }
    // The blank extra row comes back blank: the save goes through.
    let form = ada()
        .with("post-0-pk", "1")
        .with("post-0-title", "On the Analytical Engine")
        .with("post-0-views", "1843")
        .with("post-1-title", "")
        .with("post-1-views", "");
    assert_eq!(post(&admin, "/admin/user/1", form).status(), 303);
}

#[test]
fn a_locked_column_is_an_output_that_posts_nothing() {
    let admin = admin(|c| c.model("post", |m| m.readonly(["views"])));
    let page = html(&get(&admin, "/admin/post/1/edit"));
    assert!(page.field("views").is_none(), "no control posts it");
    let output = by_id(&page, "f-views").expect("an output for the locked column");
    assert_eq!(output.name(), "output");
    assert!(!output.has_attr("name"));
    let label = page
        .tags("label")
        .into_iter()
        .find(|l| l.attr("for") == Some("f-views"))
        .expect("its label");
    assert!(label.text().contains("Views"));
}
