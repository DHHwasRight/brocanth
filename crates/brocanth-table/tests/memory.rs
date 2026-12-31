//! A table over rows in memory (`TableState::load_from`, T142): the cases
//! of `tests/postgres.rs` with no database. The rule keeps its rows out of
//! the page, the count, the facets and the selection; the sort breaks ties
//! on the key; the screen, drawn by the shipped components, is walked
//! through its own links and forms with `brocanth-test`.
//!
//! Also the forms that keep the page's own keys (T145), and the column ids
//! and choices made from data (T144). `postgres.rs` checks that both
//! sources agree on one data set.

mod common;

use brocanth_policy::{FieldMask, Opaque, Pred};
use brocanth_table::{Col, Direction, Limits, Table, TableError};
use brocanth_test::{Form, Html};
use common::{faceted, posts, rows, Post, PostColumn, PostRow};
use rsx::Template as _;

/// The list rule of a reader: the published posts, and author 1's own.
fn reader() -> Pred<PostColumn> {
    Pred::any([
        Pred::eq(PostColumn::Status, "published"),
        Pred::eq(PostColumn::AuthorId, 1_i64),
    ])
}

/// A rule that admits only the published posts.
fn published() -> Pred<PostColumn> {
    Pred::eq(PostColumn::Status, "published")
}

fn ids(table: &Table<Post, PostRow>, query: &str, rule: Pred<PostColumn>) -> (Vec<i64>, u64) {
    let state = table.state("/posts", query).expect("a valid query");
    let loaded = state.load_from(rows(), rule).expect("the load");
    (
        loaded.rows().iter().map(|r| r.id).collect(),
        loaded.page().total(),
    )
}

/// The page at `target`, drawn by `DataTable`, under the reader's rule.
fn screen(table: &Table<Post, PostRow>, target: &str) -> Html {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let state = table.state(path, query).expect("a valid query");
    let loaded = state.load_from(rows(), reader()).expect("the load");
    draw(&loaded.view())
}

fn draw(view: &brocanth_table::TableView) -> Html {
    Html::new(
        brocanth_table::views::DataTable { table: view }
            .render_to_string()
            .expect("the components render"),
    )
}

fn row_ids(page: &Html) -> Vec<String> {
    page.tags("tr")
        .iter()
        .filter_map(|tr| tr.attr("id").map(str::to_string))
        .collect()
}

#[test]
fn a_row_the_rule_refuses_is_never_read_nor_counted() {
    let table = posts();
    let (rows, total) = ids(&table, "per_page=10", published());
    assert_eq!(rows, [9, 8, 6, 5, 3, 2]);
    assert_eq!(total, 6);
    // A filter for drafts finds none: it narrows the rule, never widens it.
    let (rows, total) = ids(&table, "status=draft", published());
    assert!(rows.is_empty());
    assert_eq!(total, 0);
    // Under the reader's rule, author 1's drafts (4, 10) are in.
    let (rows, _) = ids(&table, "status=draft&per_page=10", reader());
    assert_eq!(rows, [10, 4]);
}

#[test]
fn filter_sort_and_page_apply_before_the_count() {
    let table = posts();
    // Author 1 wrote the even ids; the published ones are 2, 6, 8. Scores:
    // 2 → 2, 6 → 0, 8 → 2. Sorted: 8, 2 (score 2, key desc), 6.
    let (rows, total) = ids(&table, "author=1&sort=-score", published());
    assert_eq!(rows, [8, 2, 6]);
    assert_eq!(total, 3);
    // Page 2 is past the end: the last page.
    let (rows, _) = ids(&table, "author=1&sort=-score&page=2", published());
    assert_eq!(rows, [8, 2, 6]);
    // `ne`, `in` and `ge`, the lookups of brocanth-filters.
    let (rows, _) = ids(&table, "status__ne=draft&score__ge=2&per_page=10", reader());
    assert_eq!(rows, [8, 5, 2]);
    let (rows, _) = ids(&table, "author__in=2&per_page=10&sort=score", Pred::Always);
    assert_eq!(
        rows,
        [3, 9, 1, 7, 5],
        "score 0, then 1, then 2; ties by key"
    );
}

#[test]
fn equal_sort_keys_break_on_the_key_so_pages_never_share_a_row() {
    let table = posts();
    for sort in ["score", "-score"] {
        let mut seen = Vec::new();
        for page in 1..=3 {
            let query = format!("sort={sort}&page={page}");
            let (rows, total) = ids(&table, &query, reader());
            assert_eq!(total, 8);
            seen.extend(rows);
        }
        let mut sorted = seen.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(seen.len(), 8, "{sort}: {seen:?}");
        assert_eq!(sorted.len(), 8, "{sort}: a row on two pages: {seen:?}");
    }
}

#[test]
fn a_selection_picks_under_the_rule_or_not_at_all() {
    let table = posts();
    let rows = rows();
    let mask = FieldMask::only([PostColumn::Status]);
    // Row 1 is a draft: the published rule refuses it, so the whole pick
    // is refused, row 2 included.
    let selection = table.selection("action=publish&key=1&key=2").unwrap();
    let refused = selection.pick_for_update(&rows, published(), &mask, &[PostColumn::Status]);
    let Err(TableError::Denied { asked, changed }) = refused else {
        panic!("a key the rule refuses is a denial: {refused:?}");
    };
    assert_eq!((asked, changed), (2, 1));
    // A key that names no row is a denial too: the row is gone.
    let selection = table.selection("action=publish&key=2&key=99").unwrap();
    assert!(matches!(
        selection.pick(&rows, published()),
        Err(TableError::Denied {
            asked: 2,
            changed: 1
        })
    ));

    // A column the mask does not permit.
    let selection = table.selection("action=publish&key=2").unwrap();
    let refused = selection.pick_for_update(&rows, published(), &mask, &[PostColumn::Score]);
    assert!(matches!(refused, Err(TableError::Mask(_))), "{refused:?}");

    // Keys the rule admits.
    let selection = table.selection("action=publish&key=2&key=3").unwrap();
    let picked = selection
        .pick_for_update(&rows, published(), &mask, &[PostColumn::Status])
        .unwrap();
    let mut picked: Vec<i64> = picked.iter().map(|r| r.id).collect();
    picked.sort_unstable();
    assert_eq!(picked, [2, 3]);
}

#[test]
fn all_matching_reads_the_filters_again_and_keeps_the_rule() {
    let table = posts();
    let rows = rows();
    // "All matching author 2" under the published rule: 3, 5 and 9. Author
    // 2's drafts (1, 7) are not picked.
    let selection = table
        .selection("action=publish&scope=matching&query=author%3D2")
        .unwrap();
    let picked: Vec<i64> = selection
        .pick(&rows, published())
        .unwrap()
        .iter()
        .map(|r| r.id)
        .collect();
    assert_eq!(picked, [3, 5, 9]);
}

#[test]
fn the_screen_keeps_its_state_in_every_link_and_form() {
    let table = posts();
    let page = screen(
        &table,
        "/posts?status=published&sort=-score&cols=title,score",
    );
    let header = page.within("th", "aria-sort", "descending");
    assert!(header.text().contains("Score"), "{}", page.source());
    assert_eq!(
        row_ids(&page),
        ["posts-row-8", "posts-row-5", "posts-row-2"]
    );
    page.assert_link_to("/posts?status=published&sort=score&cols=title,score");
    page.assert_link_to("/posts?status=published&sort=-score&cols=title,score&page=2");

    let page = screen(
        &table,
        "/posts?status=published&sort=score&cols=title,score&page=2",
    );
    assert_eq!(
        row_ids(&page),
        ["posts-row-2", "posts-row-5", "posts-row-8"]
    );
    assert!(
        page.text().contains("Showing 4–6 of 6 rows"),
        "{}",
        page.text()
    );

    // The filter form keeps the sort and the columns, and starts at page
    // one.
    let sent = Form::from_page(&page, "/posts", "posts-filters")
        .select("status", "draft")
        .submit();
    assert!(
        sent.target().starts_with("/posts?status=draft&"),
        "{}",
        sent.target()
    );
    assert!(!sent.target().contains("page="), "{}", sent.target());
    let drafts = screen(&table, sent.target());
    assert_eq!(row_ids(&drafts), ["posts-row-4", "posts-row-10"]);

    // The column toggle.
    let page = screen(&table, "/posts");
    let sent = Form::from_page(&page, "/posts", "posts-columns")
        .select("cols", "score")
        .unselect("cols", "status")
        .submit();
    let toggled = screen(&table, sent.target());
    let headers: Vec<String> = toggled.tags("th").iter().map(|th| th.text()).collect();
    assert_eq!(headers.len(), 3, "{headers:?}");
    assert!(headers[2].contains("Score"), "{headers:?}");
}

#[test]
fn an_empty_list_says_so_and_draws_no_table() {
    let page = screen(&posts(), "/posts?author=99");
    assert!(page.tags("table").is_empty());
    assert!(page.text().contains("Nothing to show."));
}

#[test]
fn a_facet_counts_only_the_rows_the_rule_lets_the_viewer_see() {
    let table = faceted();
    let loaded = table
        .state("/posts", "status=draft")
        .unwrap()
        .load_from(rows(), published())
        .unwrap();
    assert!(loaded.rows().is_empty());
    assert_eq!(
        loaded.facet("status"),
        Some(&[("published".to_string(), 6)][..])
    );
    let loaded = table
        .state("/posts", "status=draft&author=1")
        .unwrap()
        .load_from(rows(), reader())
        .unwrap();
    let mut counts = loaded.facet("status").expect("a facet").to_vec();
    counts.sort();
    assert_eq!(
        counts,
        [("draft".to_string(), 2), ("published".to_string(), 3)]
    );
    let page = screen(&table, "/posts?author=3");
    assert!(
        page.tags("option")
            .iter()
            .any(|o| o.text().trim() == "draft (0)"),
        "{}",
        page.source()
    );
}

#[test]
fn load_more_walks_every_row_once_under_the_rule() {
    let table = posts().more();
    let more = |query: &str, rule: Pred<PostColumn>| {
        let loaded = table
            .state("/posts", query)
            .unwrap()
            .load_from(rows(), rule)
            .unwrap();
        let more = loaded
            .view()
            .more
            .expect("a `more` table draws its last row");
        (
            loaded.rows().iter().map(|r| r.id).collect::<Vec<_>>(),
            more.next,
            more.previous,
            more.range,
        )
    };
    let (rows, next, previous, range) = more("", published());
    assert_eq!(rows, [9, 8, 6]);
    assert_eq!(next.as_deref(), Some("/posts?after=i6"));
    assert_eq!(previous, None);
    assert_eq!(range, "Showing 1–3 of 6 rows");
    let (rows, next, previous, range) = more("after=i6", published());
    assert_eq!(rows, [5, 3, 2]);
    assert_eq!(next, None, "the last page");
    assert_eq!(previous.as_deref(), Some("/posts?before=i5"));
    assert_eq!(range, "Showing 4–6 of 6 rows");
    let (rows, next, previous, range) = more("before=i5", published());
    assert_eq!(rows, [9, 8, 6]);
    assert_eq!(next.as_deref(), Some("/posts?after=i6"));
    assert_eq!(previous, None);
    assert_eq!(range, "Showing 1–3 of 6 rows");

    // On a sort with ties the cursor carries the key too, and the pages
    // hold the numbered table's rows, in its order.
    let mut seen = Vec::new();
    let mut query = "sort=-score".to_string();
    loop {
        let (rows, next, _, _) = more(&query, reader());
        seen.extend(rows);
        let Some(next) = next else { break };
        query = next.trim_start_matches("/posts?").to_string();
    }
    let mut numbered = Vec::new();
    for page in 1..=3 {
        numbered.extend(ids(&posts(), &format!("sort=-score&page={page}"), reader()).0);
    }
    assert_eq!(seen, numbered);
}

#[test]
fn a_window_draws_its_rows_in_their_place_in_the_whole_count() {
    use brocanth_table::Window;
    let table = posts().window(Window::rows(2).row_height(30).max_offset(4));
    let page = screen(&table, "/posts?page=2");
    let rows = page.tags("tr");
    let indexes: Vec<Option<&str>> = rows[1..]
        .iter()
        .map(|tr| tr.attr("aria-rowindex"))
        .collect();
    assert_eq!(indexes, [Some("4"), Some("5")], "rows 3 and 4 of the list");
    assert!(
        page.text().contains("Showing 3–4 of 8 rows"),
        "{}",
        page.text()
    );
}

#[test]
fn q_matches_through_the_table_s_own_test_of_a_row() {
    let table = posts().search_rows(|row: &PostRow, q| row.title.ends_with(q));
    let (rows, total) = ids(&table, "q=+5&per_page=10", reader());
    assert_eq!((rows, total), (vec![5], 1));
    // The filters and the rule still apply: 10 ends with 0 too, it is a
    // draft by author 1, and the published rule refuses it.
    let (rows, _) = ids(&table, "q=0&per_page=10", published());
    assert_eq!(rows, Vec::<i64>::new(), "Post 10 is a draft");
    let (rows, _) = ids(&table, "q=0&per_page=10", reader());
    assert_eq!(rows, [10]);
    // The search field is drawn, and its value kept in every link.
    let page = screen(&table, "/posts?q=5");
    assert!(page
        .fields()
        .iter()
        .any(|f| f.attr("name") == Some("q") && f.attr("value") == Some("5")));
    page.assert_link_to("/posts?q=5&sort=title");
}

#[test]
fn what_the_rows_in_memory_cannot_run_is_a_500_with_help() {
    // A rule that needs the database.
    let rule = Pred::Opaque(Opaque::new("a SQL function", "lower(title) = 'x'", vec![]));
    let Err(e) = posts().state("/posts", "").unwrap().load_from(rows(), rule) else {
        panic!("a rule the rows cannot run");
    };
    assert_eq!(e.status(), 500);
    assert!(e.to_string().contains("help: load the rows with"), "{e}");
}

#[test]
fn a_search_index_is_refused_for_rows_in_memory() {
    use brocanth_search::{Index, Weight};
    let table = posts().search(Index::new("search").source(PostColumn::Title, Weight::A));
    let state = table.state("/posts", "q=Post").unwrap();
    let Err(e) = state.load_from(rows(), Pred::Always) else {
        panic!("a full-text index on a Vec");
    };
    assert_eq!(e.status(), 500);
    assert!(
        e.to_string().contains("help: declare `Table::search_rows`"),
        "{e}"
    );
    // With no term, nothing searches, and the rows load.
    let state = table.state("/posts", "").unwrap();
    assert!(state.load_from(rows(), Pred::Always).is_ok());
}

/// T145: a page with its own query keys (typed search params, a campaign
/// tag) keeps them through the filter form and the columns form, as the
/// table's links do. A GET form sends only its fields, so they ride as
/// hidden fields.
#[test]
fn the_forms_keep_the_page_s_own_keys() {
    let table = posts();
    let page = screen(&table, "/posts?cluster=south-2&cluster=east-3&sort=-score");
    page.assert_link_to("/posts?sort=-score&page=2&cluster=south-2&cluster=east-3");

    let sent = Form::from_page(&page, "/posts", "posts-filters")
        .select("status", "draft")
        .submit();
    assert!(
        sent.target().starts_with("/posts?status=draft&"),
        "{}",
        sent.target()
    );
    assert!(
        sent.target()
            .ends_with("&sort=-score&cluster=south-2&cluster=east-3"),
        "{}",
        sent.target()
    );
    let next = screen(&table, sent.target());
    next.assert_link_to("/posts?status=draft&sort=title&cluster=south-2&cluster=east-3");

    let sent = Form::from_page(&page, "/posts", "posts-columns")
        .select("cols", "score")
        .submit();
    assert!(
        sent.target()
            .ends_with("&sort=-score&cluster=south-2&cluster=east-3"),
        "{}",
        sent.target()
    );
    assert!(sent.target().contains("cols=title"), "{}", sent.target());
    let next = screen(&table, sent.target());
    assert!(next.tags("th").iter().any(|th| th.text().contains("Score")));

    // A key the form writes is never also a hidden field: no second
    // `status` after a filter, no `q` beside the search field, no `page`.
    let page = screen(
        &posts().search_rows(|_, _| true),
        "/posts?status=draft&q=Post&page=2&cluster=a",
    );
    let form = Form::from_page(&page, "/posts", "posts-filters");
    let sent = form.submit();
    assert_eq!(
        sent.target().matches("status=").count(),
        1,
        "{}",
        sent.target()
    );
    assert_eq!(sent.target().matches("q=").count(), 1, "{}", sent.target());
    assert!(!sent.target().contains("page="), "{}", sent.target());
    assert!(sent.target().ends_with("cluster=a"), "{}", sent.target());
}

/// A column per value of the data (T144): owned ids with a hyphen, and
/// choices built at run time, through the URL, the forms and the load.
#[test]
fn columns_and_choices_made_from_data_work_through_the_whole_table() {
    let clusters = vec!["north-1".to_string(), "south-2".to_string()];
    let statuses: Vec<String> = vec!["draft".into(), "published".into()];
    let mut table: Table<Post, PostRow> = Table::new("posts", "Posts")
        .key(|row: &PostRow| row.id)
        .default_sort("id", PostColumn::Id, Direction::Ascending)
        .per_page(Limits::new(20, 20));
    for cluster in &clusters {
        let suffix = cluster.clone();
        table = table
            .try_column(
                Col::try_new(cluster.clone(), cluster.to_uppercase())
                    .unwrap()
                    .text(move |row: &PostRow| format!("{}@{suffix}", row.status))
                    .filter_choice(PostColumn::Status, statuses.clone())
                    .facet(),
            )
            .unwrap();
    }
    let page = screen(&table, "/posts?north-1=draft");
    assert_eq!(
        row_ids(&page),
        ["posts-row-4", "posts-row-10"],
        "the reader's drafts"
    );
    let field = page
        .fields()
        .into_iter()
        .find(|f| f.attr("id") == Some("posts-filter-north-1"))
        .expect("the field of a column made from data");
    assert_eq!(field.attr("name"), Some("north-1"));
    assert!(page
        .tags("option")
        .iter()
        .any(|o| o.text().trim() == "published (6)"));
    let sent = Form::from_page(&page, "/posts", "posts-columns")
        .unselect("cols", "south-2")
        .submit();
    assert!(sent.target().contains("cols=north-1"), "{}", sent.target());
    let page = screen(&table, sent.target());
    assert_eq!(page.tags("th").len(), 1);
    // A value that is not one of the choices is a 400, as for a literal.
    let refused = table.state("/posts", "north-1=archived");
    assert!(matches!(refused, Err(ref e) if e.status() == 400));
}

#[test]
fn a_bad_column_id_is_refused_when_it_is_declared_with_help() {
    for (id, why) in [
        ("North 1/A", "`N` is not a lower-case letter"),
        ("1st", "does not start with a lower-case letter"),
        ("a__b", "two separators in a row"),
        ("a-_b", "two separators in a row"),
        ("trailing-", "ends with a separator"),
        ("", "it is empty"),
    ] {
        let Err(e) = Col::<Post, PostRow>::try_new(id.to_string(), "Label") else {
            panic!("`{id}` is not a column id");
        };
        assert_eq!(e.status(), 500);
        let message = e.to_string();
        assert!(message.contains(why), "{id}: {message}");
        assert!(message.contains("\nhelp: "), "{id}: {message}");
    }
    let e = Col::<Post, PostRow>::try_new("North 1/A", "Label")
        .err()
        .unwrap();
    assert!(e.to_string().ends_with("`north-1-a`"), "{e}");

    // Reserved, twice, and a date range's ends.
    let table = || Table::<Post, PostRow>::new("posts", "Posts");
    let Err(e) = table().try_column(Col::new("page", "Page")) else {
        panic!("a reserved key");
    };
    assert!(e.to_string().contains("reads for itself"), "{e}");
    let Err(e) = table()
        .column(Col::new("a-b", "A"))
        .try_column(Col::new("a-b", "B"))
    else {
        panic!("an id twice");
    };
    assert!(e.to_string().contains("declared twice"), "{e}");
    let Err(e) = table()
        .column(Col::new("made", "Made").filter_sql_date(PostColumn::Score))
        .try_column(Col::new("made-from", "From"))
    else {
        panic!("an element id twice");
    };
    assert!(e.to_string().contains("give one element id"), "{e}");
    let Err(e) = table()
        .column(Col::new("made-to", "To"))
        .try_column(Col::new("made", "Made").filter_sql_date(PostColumn::Score))
    else {
        panic!("an element id twice, the other way round");
    };
    assert!(e.to_string().contains("help: name one of them"), "{e}");
}

#[test]
#[should_panic(expected = "help: use lower-case letters and digits")]
fn col_new_panics_on_a_bad_id_at_declaration() {
    let _ = Col::<Post, PostRow>::new("south_EU", "Staging");
}

#[test]
fn a_literal_id_and_choices_still_read_as_before() {
    // The values a literal declaration gives are unchanged.
    let table = posts();
    assert_eq!(table.id(), "posts");
    assert_eq!(table.columns()[0].id(), "title");
    let state = table.state("/posts", "status=draft").unwrap();
    assert_eq!(
        state
            .applied()
            .value("status", brocanth_table::filters::Lookup::Eq),
        Some("draft")
    );
}
