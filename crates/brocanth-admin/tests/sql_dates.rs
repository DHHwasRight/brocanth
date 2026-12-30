//! A SQL `date` column on the admin's list: a range of days, compared day
//! with day (docs/tanstack.md §21, T139–T141).
//!
//! The fixture's `post.published_at` is a `ColumnKind::Date`. Its rows sit
//! on the edges of December 2026: the day before, the first day, the last
//! day, the day after, and a row with no date. The Postgres side, under a
//! session time zone far from UTC, is `brocanth-admin-model`'s
//! `tests/sql_dates.rs`.

use std::sync::Arc;

use brocanth_admin::policy::AllowAllUnsafeForDevelopment;
use brocanth_admin::rt::block_on;
use brocanth_admin::{Admin, AdminConfig, Discovery, Fixture, Principal, Row, Submission, Value};
use brocanth_test::{Form, Html};

/// The posts, with December's edges in `published_at`.
fn fixture() -> Fixture {
    let post = |id: i64, title: &str, day: Value| {
        Row::new()
            .with("id", id)
            .with("title", title)
            .with("body", "…")
            .with("author_id", 1)
            .with("published", true)
            .with("views", id)
            .with("published_at", day)
    };
    let mut fixture = Fixture::blog().filled("post", 0);
    for (id, title, day) in [
        (1, "before", Value::from("2026-11-30")),
        (2, "first", Value::from("2026-12-01")),
        (3, "last", Value::from("2026-12-31")),
        (4, "after", Value::from("2027-01-01")),
        (5, "undated", Value::Null),
    ] {
        fixture = fixture.row("post", post(id, title, day));
    }
    fixture
}

/// The admin over [`fixture`]; `filterable` names the filtered columns, or
/// leaves the default ones.
fn admin(filterable: Option<&'static str>) -> Admin {
    Admin::new(
        Arc::new(fixture()),
        AdminConfig::new()
            .at("/admin")
            .discovering(Discovery::new().under("blog::models"))
            .unscoped_rows_unsafe_for_development()
            .with_policy(AllowAllUnsafeForDevelopment)
            .model("post", move |m| {
                let m = m.list_columns(["id", "title", "published_at"]);
                match filterable {
                    Some(column) => m.filterable([column]),
                    None => m,
                }
            }),
    )
}

/// The admin that names `published_at` in `filterable`.
fn dated() -> Admin {
    admin(Some("published_at"))
}

/// `GET /admin/post?{query}`.
fn get(admin: &Admin, query: &str) -> Html {
    let response = block_on(admin.dispatch(
        Principal::anonymous(),
        "GET",
        "/admin/post",
        query,
        &Submission::new(),
    ))
    .unwrap();
    assert_eq!(response.status(), 200, "GET /admin/post?{query}");
    Html::new(response.html().expect("a page"))
}

/// The titles of the rows, in order.
fn titles(page: &Html) -> Vec<String> {
    let headers: Vec<String> = page.tags("th").iter().map(|th| th.text()).collect();
    let Some(column) = headers.iter().position(|h| h.contains("Title")) else {
        return Vec::new();
    };
    page.tags("tr")
        .iter()
        .filter(|row| {
            row.attr("id")
                .is_some_and(|id| id.starts_with("admin-row-"))
        })
        .filter_map(|row| {
            row.html()
                .tags("td")
                .get(column)
                .map(|cell| cell.text().trim().to_string())
        })
        .collect()
}

/// What a GET form sends, as the browser writes its query string.
fn query_of(form: &Form) -> String {
    form.values()
        .iter()
        .map(|(k, v)| {
            format!(
                "{}={}",
                brocanth_admin::parts::encode(k),
                brocanth_admin::parts::encode(v)
            )
        })
        .collect::<Vec<_>>()
        .join("&")
}

#[test]
fn a_sql_date_column_draws_two_labelled_day_fields() {
    let page = get(&dated(), "");
    for (name, id, label) in [
        (
            "published_at__ge",
            "admin-filter-published_at-from",
            "Published at From",
        ),
        (
            "published_at__le",
            "admin-filter-published_at-to",
            "Published at To",
        ),
    ] {
        let field = page.field(name).unwrap_or_else(|| panic!("no `{name}`"));
        assert_eq!(field.attr("type"), Some("date"), "{name}");
        assert_eq!(field.attr("id"), Some(id));
        assert_eq!(field.attr("aria-label"), Some(label));
        assert_eq!(field.attr("value"), Some(""));
    }
    assert!(page.field("published_at").is_none(), "no field for `=`");
}

#[test]
fn a_range_from_the_form_keeps_both_days_and_stays_in_the_links() {
    let admin = dated();
    let page = get(&admin, "sort=id");
    assert_eq!(
        titles(&page),
        ["before", "first", "last", "after", "undated"]
    );

    // December, through the page's own form: the first and the last day
    // kept, the day before and the day after left out.
    let form = Form::from_page(&page, "/admin/post", "admin-filters")
        .fill("published_at__ge", "2026-12-01")
        .fill("published_at__le", "2026-12-31");
    let december = get(&admin, &query_of(&form));
    assert_eq!(titles(&december), ["first", "last"], "a null is no match");
    december.assert_text("1–2 of 2");

    // The fields show the days in force; a header and the columns form
    // keep them as written.
    let form = Form::from_page(&december, "/admin/post", "admin-filters");
    assert_eq!(form.value("published_at__ge"), Some("2026-12-01".into()));
    assert_eq!(form.value("published_at__le"), Some("2026-12-31".into()));
    december.assert_link_to(
        "/admin/post?published_at__ge=2026-12-01&published_at__le=2026-12-31&sort=-id",
    );
    let columns = Form::from_page(&december, "/admin/post", "admin-columns");
    assert_eq!(columns.value("published_at__le"), Some("2026-12-31".into()));

    // An emptied field drops its end.
    let widened = query_of(&form.fill("published_at__le", ""));
    let widened = get(&admin, &widened);
    assert_eq!(titles(&widened), ["first", "last", "after"]);
}

#[test]
fn each_lookup_compares_day_with_day() {
    let admin = dated();
    for (query, want) in [
        (
            "published_at__ge=2026-12-01",
            &["first", "last", "after"][..],
        ),
        ("published_at__le=2026-12-31", &["before", "first", "last"]),
        ("published_at__le=2026-11-30", &["before"]),
        (
            "published_at__ge=2026-12-31&published_at__le=2026-12-31",
            &["last"],
        ),
        // From a link: `__lt` and `__gt` leave their day out.
        ("published_at__lt=2026-12-01", &["before"]),
        ("published_at__gt=2026-12-31", &["after"]),
        (
            "published_at__gt=2026-11-30&published_at__lt=2027-01-01",
            &["first", "last"],
        ),
    ] {
        let page = get(&admin, &format!("{query}&sort=id"));
        assert_eq!(titles(&page), want, "{query}");
    }

    // A `__lt` has no field: the filter form carries it in a hidden one.
    let page = get(&admin, "published_at__lt=2026-12-01");
    let form = Form::from_page(&page, "/admin/post", "admin-filters");
    assert_eq!(form.value("published_at__lt"), Some("2026-12-01".into()));
    assert_eq!(form.value("published_at__ge"), Some(String::new()));
}

#[test]
fn a_bad_day_is_dropped_as_any_bad_value_is() {
    let admin = dated();
    for query in [
        "published_at__ge=2026-02-30",
        "published_at__le=2026-12-31T23:59",
        "published_at__ge=yesterday",
        // `=` and `ne` are not a date's lookups (T106).
        "published_at=2026-12-01",
        "published_at__ne=2026-12-01",
    ] {
        // The admin drops a bad value (T136): the list shows without it.
        let page = get(&admin, query);
        assert_eq!(titles(&page).len(), 5, "{query}");
        let form = Form::from_page(&page, "/admin/post", "admin-filters");
        assert_eq!(
            form.value("published_at__ge"),
            Some(String::new()),
            "{query}"
        );
        for link in page.tags("a") {
            let href = link.attr("href").unwrap_or_default();
            // A header still sorts by it: `sort=published_at`.
            assert!(
                !href.contains("published_at=") && !href.contains("published_at__"),
                "{href} keeps {query}"
            );
        }
    }
}

#[test]
fn a_sql_date_column_filters_only_when_named() {
    // The default filters are the yes-or-no and the fixed-choice columns.
    let admin = admin(None);
    let page = get(&admin, "published_at__ge=2026-12-01");
    assert!(page.field("published_at__ge").is_none());
    assert_eq!(titles(&page).len(), 5, "and the key filters nothing");
}
