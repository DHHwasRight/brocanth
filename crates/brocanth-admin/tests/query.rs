//! A list screen's request, read out of its query string: the page, the
//! search, the sort in both of its URL forms, the filters and their facets
//! (docs/tanstack.md §21).

use std::sync::Arc;

use brocanth_admin::policy::AllowAllUnsafeForDevelopment;
use brocanth_admin::rt::block_on;
use brocanth_admin::{Admin, AdminConfig, Discovery, Fixture, Principal, Route, Submission};
use brocanth_test::{Form, Html};

fn blog(config: AdminConfig) -> Admin {
    Admin::new(
        Arc::new(Fixture::blog()),
        config
            .at("/admin")
            .discovering(Discovery::new().under("blog::models"))
            .unscoped_rows_unsafe_for_development()
            .with_policy(AllowAllUnsafeForDevelopment),
    )
}

/// `GET {path}?{query}`, as the router hands it over.
fn get(admin: &Admin, path: &str, query: &str) -> Html {
    let response = block_on(admin.dispatch(
        Principal::anonymous(),
        "GET",
        path,
        query,
        &Submission::new(),
    ))
    .unwrap();
    assert_eq!(response.status(), 200, "GET {path}?{query}");
    Html::new(response.html().expect("a page"))
}

/// The names of the rows, in order: the cells under the "Title" or the
/// "Name" header.
fn titles(page: &Html) -> Vec<String> {
    let headers: Vec<String> = page.tags("th").iter().map(|th| th.text()).collect();
    let Some(column) = headers
        .iter()
        .position(|h| h.contains("Title") || h.contains("Name"))
    else {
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

/// The text of each option of the select called `name`.
fn options(page: &Html, name: &str) -> Vec<String> {
    page.field(name)
        .unwrap_or_else(|| panic!("no field `{name}`"))
        .html()
        .tags("option")
        .iter()
        .map(|o| o.text())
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

fn posts() -> Admin {
    blog(AdminConfig::new().model("post", |m| {
        m.list_columns(["id", "title", "views", "published"])
    }))
}

// ------------------------------------------------------------------- the keys

#[test]
fn the_page_the_size_and_the_sort_are_read() {
    let admin = posts();
    let first = get(&admin, "/admin/post", "per_page=1&sort=views&dir=desc");
    assert_eq!(titles(&first), ["On the Analytical Engine"]);
    let second = get(
        &admin,
        "/admin/post",
        "page=2&per_page=1&sort=views&dir=desc",
    );
    assert_eq!(titles(&second), ["Compilers"]);
    // The pager keeps the size and the sort.
    first.assert_link_to("/admin/post?sort=views&dir=desc&per_page=1&page=2");
}

#[test]
fn a_search_term_survives_a_round_trip() {
    let admin = blog(AdminConfig::new());
    let page = get(
        &admin,
        "/admin/user",
        "q=caf%C3%A9+%26+bar&sort=name&dir=asc",
    );
    let search = page.field("q").expect("the search field");
    assert_eq!(search.attr("value"), Some("café & bar"));
    // The pager's link keeps the term, encoded, and the sort.
    page.assert_link_to("/admin/user?q=caf%C3%A9%20%26%20bar&sort=name&dir=asc");
}

#[test]
fn a_percent_in_front_of_a_multibyte_character_does_not_panic() {
    // `%` then the two first bytes of a three-byte character: slicing the
    // `&str` here would split a char and panic.
    let admin = blog(AdminConfig::new());
    for (query, term) in [
        ("q=%€", "%€"),
        ("q=100%", "100%"),
        ("q=%zz", "%zz"),
        ("q=%2", "%2"),
    ] {
        let page = get(&admin, "/admin/user", query);
        assert_eq!(
            page.field("q")
                .and_then(|f| f.attr("value").map(str::to_string))
                .as_deref(),
            Some(term)
        );
    }
}

#[test]
fn a_nonsense_query_string_still_yields_a_list() {
    // §16 question 4 is open: the admin keeps showing a list.
    let admin = posts();
    let page = get(
        &admin,
        "/admin/post",
        "page=banana&per_page=&dir=sideways&unknown=1&&=&views__ge=many&published=perhaps&title__lt=b",
    );
    assert_eq!(titles(&page), ["On the Analytical Engine", "Compilers"]);
    assert!(
        page.tags("th").iter().all(|th| !th.has_attr("aria-sort")),
        "a direction without a column is no sort"
    );
}

// ---------------------------------------------------------------- the sort URL

#[test]
fn an_old_sort_url_still_sorts() {
    // `sort=x&dir=desc` is every admin link written before the table, and
    // what the admin still writes while §16 question 3 is open.
    let admin = posts();
    let page = get(&admin, "/admin/post", "sort=views&dir=desc");
    assert_eq!(titles(&page), ["On the Analytical Engine", "Compilers"]);
    let page = get(&admin, "/admin/post", "sort=views&dir=asc");
    assert_eq!(titles(&page), ["Compilers", "On the Analytical Engine"]);

    let sorted = page.tags("th");
    let header = sorted
        .iter()
        .find(|th| th.has_attr("aria-sort"))
        .expect("the sorted header");
    assert_eq!(header.attr("aria-sort"), Some("ascending"));
    assert!(header.text().contains("Views"));
    // Its link turns the sort around, in the same form.
    page.assert_link_to("/admin/post?sort=views&dir=desc");
}

#[test]
fn the_tables_sort_url_sorts_too() {
    // `sort=-x`, as every other table writes it (T5), reads the same.
    let admin = posts();
    let page = get(&admin, "/admin/post", "sort=-views");
    assert_eq!(titles(&page), ["On the Analytical Engine", "Compilers"]);
    let page = get(&admin, "/admin/post", "sort=views");
    assert_eq!(titles(&page), ["Compilers", "On the Analytical Engine"]);
}

// ------------------------------------------------------------- filters, facets

#[test]
fn a_filter_from_the_form_narrows_the_list_and_stays_in_its_links() {
    let admin = blog(AdminConfig::new().model("user", |m| m.list_columns(["id", "name", "role"])));
    let page = get(&admin, "/admin/user", "sort=name&dir=desc");
    assert_eq!(titles(&page), ["Grace Hopper", "Ada Lovelace"]);

    // The role column has variants, so the list filters on it, with the
    // sort carried in the form.
    let form = Form::from_page(&page, "/admin/user", "admin-filters").select("role", "author");
    assert_eq!(form.action(), "/admin/user");
    let filtered = get(&admin, "/admin/user", &query_of(&form));
    assert_eq!(titles(&filtered), ["Grace Hopper"]);
    let role = filtered.field("role").expect("the role filter");
    assert_eq!(
        role.html()
            .tags("option")
            .iter()
            .find(|o| o.has_attr("selected"))
            .map(|o| o.attr("value").map(str::to_string)),
        Some(Some("author".to_string())),
        "the select shows the filter in force"
    );
    // A header's link keeps the filter.
    filtered.assert_link_to("/admin/user?role=author&sort=name&dir=asc");
}

#[test]
fn a_named_filter_takes_an_order_on_a_number() {
    let admin = blog(AdminConfig::new().model("post", |m| {
        m.list_columns(["id", "title", "views"])
            .filterable(["views"])
    }));
    let page = get(&admin, "/admin/post", "views__ge=100");
    assert_eq!(titles(&page), ["On the Analytical Engine"]);
    let page = get(&admin, "/admin/post", "views__lt=100");
    assert_eq!(titles(&page), ["Compilers"]);
    let page = get(&admin, "/admin/post", "views=12");
    assert_eq!(titles(&page), ["Compilers"]);
    // The form's field shows the value in force.
    let form = Form::from_page(&page, "/admin/post", "admin-filters");
    assert_eq!(form.value("views"), Some("12".to_string()));
}

#[test]
fn a_filter_on_a_column_it_does_not_name_is_ignored() {
    // An excluded column must not be filterable: a filter is a probe of
    // its values.
    let admin = blog(AdminConfig::new().model("user", |m| m.exclude(["email"])));
    let page = get(&admin, "/admin/user", "email=ada%40example.com&role=editor");
    assert_eq!(titles(&page).len(), 1, "role filters, email does not");
    assert!(page.field("email").is_none());
}

#[test]
fn a_facet_counts_each_choice_under_the_other_filters_and_not_its_own() {
    let admin = posts();
    let page = get(&admin, "/admin/post", "");
    assert_eq!(
        options(&page, "published"),
        ["Published: any", "Yes (1)", "No (1)"],
        "a yes-or-no column filters, with a count beside each choice"
    );

    // Its own filter does not change its counts: they say what each choice
    // would show.
    let page = get(&admin, "/admin/post", "published=true");
    assert_eq!(titles(&page), ["On the Analytical Engine"]);
    assert_eq!(
        options(&page, "published"),
        ["Published: any", "Yes (1)", "No (1)"]
    );

    // The search does.
    let page = get(&admin, "/admin/post", "q=compil");
    assert_eq!(
        options(&page, "published"),
        ["Published: any", "Yes (0)", "No (1)"]
    );
}

#[test]
fn an_empty_set_of_filters_draws_no_filter() {
    let admin = blog(AdminConfig::new().model("post", |m| m.filterable(Vec::<String>::new())));
    let page = get(&admin, "/admin/post", "published=true");
    assert!(page.field("published").is_none());
    assert_eq!(titles(&page).len(), 2, "and the key filters nothing");
}

// ------------------------------------------------------- columns, caption

/// The header texts, in order, without the checkbox and the links column.
fn headers(page: &Html) -> Vec<String> {
    page.tags("th")
        .iter()
        .map(|th| th.text().trim().to_string())
        .filter(|text| !text.is_empty())
        .collect()
}

/// `GET` of a form's request: its target, split at the `?`.
fn follow(admin: &Admin, target: &str) -> Html {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    get(admin, path, query)
}

#[test]
fn cols_hides_and_orders_the_columns() {
    let admin = posts();
    let page = get(&admin, "/admin/post", "");
    assert_eq!(headers(&page), ["Id", "Title", "Views", "Published"]);

    let page = get(&admin, "/admin/post", "cols=views,title");
    assert_eq!(headers(&page), ["Views", "Title"]);
    // The cells follow their headers.
    let first = page
        .tags("tr")
        .iter()
        .find(|row| {
            row.attr("id")
                .is_some_and(|id| id.starts_with("admin-row-"))
        })
        .expect("a row")
        .html()
        .tags("td")
        .iter()
        .map(|td| td.text().trim().to_string())
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>();
    assert!(first[0].parse::<u64>().is_ok(), "views first: {first:?}");
    assert_eq!(titles(&page), ["On the Analytical Engine", "Compilers"]);

    // The form's boxes: the shown ones ticked, first and in their order.
    let form = Form::from_page(&page, "/admin/post", "admin-columns");
    assert_eq!(
        form.values()
            .iter()
            .filter(|(k, _)| k == "cols")
            .map(|(_, v)| v.as_str())
            .collect::<Vec<_>>(),
        ["views", "title"]
    );
    let boxes: Vec<String> = page
        .tags("input")
        .iter()
        .filter(|i| i.attr("name") == Some("cols") && i.attr("type") == Some("checkbox"))
        .map(|i| i.attr("value").unwrap_or_default().to_string())
        .collect();
    assert_eq!(boxes, ["views", "title", "id", "published"]);
}

#[test]
fn the_columns_form_shows_hides_and_moves() {
    let admin = posts();
    let page = get(&admin, "/admin/post", "sort=views&dir=desc");

    // Each shown column has a move button for each way it can go, named
    // for a screen reader.
    let moves: Vec<(String, String)> = page
        .tags("button")
        .iter()
        .filter(|b| b.attr("name") == Some("move"))
        .map(|b| {
            (
                b.attr("value").unwrap_or_default().to_string(),
                b.attr("aria-label").unwrap_or_default().to_string(),
            )
        })
        .collect();
    assert_eq!(
        moves,
        [
            ("down:id".into(), "Move “Id” down".into()),
            ("up:title".into(), "Move “Title” up".into()),
            ("down:title".into(), "Move “Title” down".into()),
            ("up:views".into(), "Move “Views” up".into()),
            ("down:views".into(), "Move “Views” down".into()),
            ("up:published".into(), "Move “Published” up".into()),
        ]
    );

    // Unticked and shown: the sort goes with it.
    let sent = Form::from_page(&page, "/admin/post", "admin-columns")
        .unselect("cols", "id")
        .submit();
    assert!(!sent.target().contains("move="), "{}", sent.target());
    let hidden = follow(&admin, sent.target());
    assert_eq!(headers(&hidden), ["Title", "Views ↓", "Published"]);
    assert_eq!(titles(&hidden), ["On the Analytical Engine", "Compilers"]);

    // A move button sends the ticked boxes and the move.
    let sent = Form::from_page(&hidden, "/admin/post", "admin-columns").submit_with("up:views");
    let moved = follow(&admin, sent.target());
    assert_eq!(headers(&moved), ["Views ↓", "Title", "Published"]);
    // Its links write the order, never the move.
    moved.assert_link_to("/admin/post?sort=views&dir=asc&cols=views,title,published");
    assert!(!moved.source().contains("move=up"));

    // Every box ticked in the declared order is the default: no `cols`.
    let sent = Form::from_page(&moved, "/admin/post", "admin-columns")
        .select("cols", "id")
        .submit_with("down:views");
    let back = follow(&admin, sent.target());
    assert_eq!(headers(&back), ["Title", "Views ↓", "Published", "Id"]);
    let all = get(
        &admin,
        "/admin/post",
        "cols=id,title,views,published&sort=views&dir=desc",
    );
    all.assert_link_to("/admin/post?sort=views&dir=asc");
}

#[test]
fn an_unknown_column_in_cols_is_dropped() {
    // T34: a name the list does not show is dropped, not refused; an
    // excluded column cannot be named back, nor one `list_columns` leaves
    // out.
    let admin = blog(AdminConfig::new().model("user", |m| {
        m.list_columns(["id", "name", "role"]).exclude(["email"])
    }));
    let page = get(&admin, "/admin/user", "cols=nope,email,bio,role,name,role");
    assert_eq!(headers(&page), ["Role", "Name"]);
    page.assert_link_to("/admin/user?sort=role&dir=asc&cols=role,name");
    assert!(!page.source().contains("nope"));

    // No known name at all is the default.
    let page = get(&admin, "/admin/user", "cols=nope,email,bio");
    assert_eq!(headers(&page), ["Id", "Name", "Role"]);
}

#[test]
fn every_link_and_form_keeps_cols() {
    let admin = posts();
    let page = get(&admin, "/admin/post", "per_page=1&cols=title,views&q=e");
    // The pager and a header.
    page.assert_link_to("/admin/post?q=e&cols=title,views&per_page=1&page=2");
    page.assert_link_to("/admin/post?q=e&sort=views&dir=asc&cols=title,views&per_page=1");
    // The filter form carries it in a hidden field.
    let form = Form::from_page(&page, "/admin/post", "admin-filters").select("published", "true");
    let filtered = follow(&admin, &format!("/admin/post?{}", query_of(&form)));
    assert_eq!(headers(&filtered), ["Title", "Views"]);
    // The columns form carries the rest of the state, not the page.
    let form = Form::from_page(&page, "/admin/post", "admin-columns");
    assert_eq!(form.value("q"), Some("e".to_string()));
    assert_eq!(form.value("per_page"), Some("1".to_string()));
    assert_eq!(form.value("page"), None);
}

#[test]
fn the_table_is_named_by_a_visually_hidden_caption() {
    let admin = posts();
    let page = get(&admin, "/admin/post", "");
    let caption = page.tags("caption");
    assert_eq!(caption.len(), 1, "{}", page.source());
    assert_eq!(caption[0].text().trim(), "Posts");
    assert_eq!(caption[0].attr("class"), Some("sr-only"));
    // Hidden with the clip pattern, not `display: none`, which would hide
    // it from a screen reader too.
    let sheet = brocanth_admin::STYLESHEET;
    let rule = sheet
        .split(".sr-only{")
        .nth(1)
        .and_then(|rest| rest.split('}').next())
        .expect("the stylesheet has .sr-only");
    assert!(rule.contains("position:absolute"), "{rule}");
    assert!(rule.contains("width:1px"), "{rule}");
    assert!(!rule.contains("display:none"), "{rule}");
}

// ------------------------------------------------------------------- routes

#[test]
fn a_path_outside_the_mount_is_not_this_admins() {
    assert_eq!(Route::parse("/admin", "GET", "/other/post", &[]), None);
    assert_eq!(Route::parse("/admin", "GET", "/administrator", &[]), None);
    assert_eq!(
        Route::parse("/admin", "GET", "/admin", &[]),
        Some(Route::Index)
    );
    assert_eq!(
        Route::parse("/admin", "GET", "/admin/post", &[]),
        Some(Route::List("post"))
    );
    // Mounted at the root, everything is in scope.
    assert_eq!(
        Route::parse("", "GET", "/post", &[]),
        Some(Route::List("post"))
    );
}

#[test]
fn a_text_key_with_a_comma_a_slash_and_a_space_round_trips_as_one_segment() {
    use brocanth_admin::model::{ColumnDescriptor, ColumnKind, ModelDescriptor, PrimaryKey};
    let model = ModelDescriptor {
        key: "tag".into(),
        module_path: "blog::tag".into(),
        table: "tag".into(),
        columns: vec![ColumnDescriptor::new("slug", ColumnKind::Text).primary_key()],
    };
    let key = PrimaryKey::single("slug", "a,b/c d+e");
    let segment = key.to_segment();
    assert!(
        !segment.contains(',') && !segment.contains('/') && !segment.contains(' '),
        "{segment}"
    );
    assert_eq!(key.to_text(), "a,b/c d+e");
    let path = format!("/admin/tag/{segment}");
    assert_eq!(
        Route::parse("/admin", "GET", &path, &[]),
        Some(Route::Detail("tag", segment.as_str()))
    );
    let back = PrimaryKey::parse(&model, &segment).expect("one key");
    assert_eq!(back.get("slug"), Some("a,b/c d+e"));
}
