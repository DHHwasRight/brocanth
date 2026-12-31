//! A table on a real Postgres, with `BROCANTH_TEST_DATABASE_URL`: the rule
//! keeps its rows out of the page, the count and the selection; the sort
//! breaks ties on the key; and the screen, drawn by the shipped components,
//! is walked through its own links and forms with `brocanth-test`.
//!
//! Each test runs in a schema of its own and drops it after.

mod common;

use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};

use brocanth_db::sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use brocanth_db::sqlx::{self, AssertSqlSafe, PgPool};
use brocanth_db::Db;
use brocanth_policy::{FieldMask, Pred, Value};
use brocanth_table::{Table, TableError};
use brocanth_test::{Form, Html};
use common::{faceted, posts, Post, PostColumn, PostRow};
use rsx::Template as _;

struct Scoped {
    db: Db,
    admin: PgPool,
    schema: String,
}

impl Scoped {
    async fn drop_schema(self) {
        self.db.close().await;
        sqlx::query(AssertSqlSafe(format!(
            "DROP SCHEMA IF EXISTS {} CASCADE",
            self.schema
        )))
        .execute(&self.admin)
        .await
        .expect("dropping the test schema");
        self.admin.close().await;
    }
}

/// A schema of its own with `posts` in it: ten rows. Authors 1 and 2 take
/// turns; rows 1, 4, 7 and 10 are drafts; scores repeat, so a sort on the
/// score needs the key to break ties.
async fn scoped() -> Option<Scoped> {
    let Ok(url) = std::env::var("BROCANTH_TEST_DATABASE_URL") else {
        eprintln!("skipped: set BROCANTH_TEST_DATABASE_URL to run the Postgres tests");
        return None;
    };
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let schema = format!(
        "brocanth_table_t{}_{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    let admin = PgPoolOptions::new()
        .max_connections(1)
        .connect(&url)
        .await
        .expect("connecting to the test database");
    for statement in [
        format!("DROP SCHEMA IF EXISTS {schema} CASCADE"),
        format!("CREATE SCHEMA {schema}"),
    ] {
        sqlx::query(AssertSqlSafe(statement))
            .execute(&admin)
            .await
            .expect("making the test schema");
    }
    let options = PgConnectOptions::from_str(&url)
        .expect("a Postgres URL")
        .options([("search_path", schema.as_str())]);
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect_with(options)
        .await
        .expect("connecting to the test schema");
    sqlx::raw_sql(AssertSqlSafe(
        "CREATE TABLE posts (
            id bigint PRIMARY KEY,
            author_id bigint NOT NULL,
            title text NOT NULL,
            status text NOT NULL,
            score bigint NOT NULL
        )",
    ))
    .execute(&pool)
    .await
    .expect("the posts table");
    for row in common::rows() {
        sqlx::query("INSERT INTO posts VALUES ($1, $2, $3, $4, $5)")
            .bind(row.id)
            .bind(row.author_id)
            .bind(row.title)
            .bind(row.status)
            .bind(row.score)
            .execute(&pool)
            .await
            .expect("a post");
    }
    Some(Scoped {
        db: Db::from_pool(pool),
        admin,
        schema,
    })
}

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

async fn ids(
    db: &Db,
    table: &Table<Post, PostRow>,
    query: &str,
    rule: Pred<PostColumn>,
) -> (Vec<i64>, u64) {
    let state = table.state("/posts", query).expect("a valid query");
    let loaded = state.load(db, rule).await.expect("the load");
    (
        loaded.rows().iter().map(|r| r.id).collect(),
        loaded.page().total(),
    )
}

#[tokio::test]
async fn a_row_the_rule_refuses_is_never_read_nor_counted() {
    let Some(scoped) = scoped().await else { return };
    let table = posts();
    // Every published post, and no draft: drafts are 1, 4, 7, 10.
    let (rows, total) = ids(&scoped.db, &table, "per_page=10", published()).await;
    assert_eq!(rows, [9, 8, 6, 5, 3, 2]);
    assert_eq!(total, 6);
    // A filter for drafts finds none: it narrows the rule, never widens it.
    let (rows, total) = ids(&scoped.db, &table, "status=draft", published()).await;
    assert!(rows.is_empty());
    assert_eq!(total, 0);
    // Under the reader's rule, author 1's drafts (4, 10) are in.
    let (rows, _) = ids(&scoped.db, &table, "status=draft&per_page=10", reader()).await;
    assert_eq!(rows, [10, 4]);
    scoped.drop_schema().await;
}

#[tokio::test]
async fn filter_sort_and_page_run_in_one_query() {
    let Some(scoped) = scoped().await else { return };
    let table = posts();
    // Published, by author 1 (odd ids... author is 1 + id % 2: even ids),
    // score largest first, page 2 of 2 at 3 a page.
    let query = "author=1&sort=-score&page=2";
    let state = table.state("/posts", query).unwrap();
    let statements = state.statements(published()).unwrap();
    assert!(statements
        .select
        .contains("WHERE (\"posts\".\"status\" = $1) AND (\"posts\".\"author_id\" = $2)"));
    assert!(statements
        .select
        .contains("ORDER BY \"posts\".\"score\" DESC, \"posts\".\"id\" DESC LIMIT 3 OFFSET 3"));
    // Author 1 wrote the even ids; the published ones are 2, 6, 8. Scores:
    // 2 → 2, 6 → 0, 8 → 2. Sorted: 8, 2 (score 2, key desc), 6.
    let (rows, total) = ids(&scoped.db, &table, "author=1&sort=-score", published()).await;
    assert_eq!(rows, [8, 2, 6]);
    assert_eq!(total, 3);
    // Page 2 is past the end: the last page.
    let (rows, _) = ids(&scoped.db, &table, query, published()).await;
    assert_eq!(rows, [8, 2, 6]);
    scoped.drop_schema().await;
}

#[tokio::test]
async fn equal_sort_keys_break_on_the_key_so_pages_never_share_a_row() {
    let Some(scoped) = scoped().await else { return };
    let table = posts();
    for sort in ["score", "-score"] {
        let mut seen = Vec::new();
        // Eight rows, three a page: three pages. A fourth would be the
        // last one again (the load clamps).
        for page in 1..=3 {
            let query = format!("sort={sort}&page={page}");
            let (rows, total) = ids(&scoped.db, &table, &query, reader()).await;
            assert_eq!(total, 8);
            seen.extend(rows);
        }
        let mut sorted = seen.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(seen.len(), 8, "{sort}: {seen:?}");
        assert_eq!(sorted.len(), 8, "{sort}: a row on two pages: {seen:?}");
    }
    scoped.drop_schema().await;
}

#[tokio::test]
async fn a_selection_writes_under_the_rule_or_not_at_all() {
    let Some(scoped) = scoped().await else { return };
    let table = posts();
    let mask = FieldMask::only([PostColumn::Status]);
    let set = || vec![(PostColumn::Status, Value::from("archived"))];
    // Row 1 is a draft: the published rule refuses it, so the whole write
    // is refused and rolled back, row 2 included.
    let selection = table.selection("action=publish&key=1&key=2").unwrap();
    let refused = selection
        .update(&scoped.db, published(), &mask, set())
        .await;
    let Err(TableError::Denied { asked, changed }) = refused else {
        panic!("a key the rule refuses is a denial: {refused:?}");
    };
    assert_eq!((asked, changed), (2, 1));
    assert_eq!(status(&scoped.db, 2).await, "published", "rolled back");

    // A column the mask does not permit.
    let selection = table.selection("action=publish&key=2").unwrap();
    let refused = selection
        .update(
            &scoped.db,
            published(),
            &mask,
            vec![(PostColumn::Score, Value::Int(9))],
        )
        .await;
    assert!(matches!(refused, Err(TableError::Mask(_))), "{refused:?}");

    // Keys the rule admits.
    let selection = table.selection("action=publish&key=2&key=3").unwrap();
    let changed = selection
        .update(&scoped.db, published(), &mask, set())
        .await
        .unwrap();
    assert_eq!(changed, 2);
    assert_eq!(status(&scoped.db, 3).await, "archived");
    scoped.drop_schema().await;
}

#[tokio::test]
async fn all_matching_reads_the_filters_again_and_keeps_the_rule() {
    let Some(scoped) = scoped().await else { return };
    let table = posts();
    let mask = FieldMask::only([PostColumn::Status]);
    // "All matching author 2" under the published rule: 5, 9 (3 is author
    // 2 too: 1 + 3 % 2 = 2). Author 2's drafts (1, 7) stay as they are.
    let selection = table
        .selection("action=publish&scope=matching&query=author%3D2")
        .unwrap();
    let changed = selection
        .update(
            &scoped.db,
            published(),
            &mask,
            vec![(PostColumn::Status, Value::from("archived"))],
        )
        .await
        .unwrap();
    assert_eq!(changed, 3);
    for (id, now) in [
        (3, "archived"),
        (5, "archived"),
        (9, "archived"),
        (1, "draft"),
        (7, "draft"),
        (2, "published"),
    ] {
        assert_eq!(status(&scoped.db, id).await, now, "post {id}");
    }
    scoped.drop_schema().await;
}

async fn status(db: &Db, id: i64) -> String {
    sqlx::query_scalar("SELECT status FROM posts WHERE id = $1")
        .bind(id)
        .fetch_one(db.pool())
        .await
        .expect("the row")
}

/// The page at `target`, drawn by `DataTable`, under the reader's rule.
async fn screen(db: &Db, table: &Table<Post, PostRow>, target: &str) -> Html {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let state = table.state(path, query).expect("a valid query");
    let loaded = state.load(db, reader()).await.expect("the load");
    let view = loaded.view();
    let html = brocanth_table::views::DataTable { table: &view }
        .render_to_string()
        .expect("the components render");
    Html::new(html)
}

#[tokio::test]
async fn the_screen_keeps_its_state_in_every_link_and_form() {
    let Some(scoped) = scoped().await else { return };
    let table = posts();
    let db = &scoped.db;

    // Sorted and filtered: the sorted header says so, the others do not.
    // Score is hidden by default, so `cols` names it.
    let page = screen(
        db,
        &table,
        "/posts?status=published&sort=-score&cols=title,score",
    )
    .await;
    let header = page.within("th", "aria-sort", "descending");
    assert!(header.text().contains("Score"), "{}", page.source());
    assert_eq!(
        page.tags("th")
            .iter()
            .filter(|th| th.has_attr("aria-sort"))
            .count(),
        1
    );
    assert!(page.tags("caption").iter().any(|c| c.text() == "Posts"));
    assert_eq!(
        row_ids(&page),
        ["posts-row-8", "posts-row-5", "posts-row-2"]
    );
    page.assert_link_to("/posts?status=published&sort=score&cols=title,score");
    page.assert_link_to("/posts?status=published&sort=-score&cols=title,score&page=2");

    // The sort link, followed, flips the order and keeps the filter.
    let page = screen(
        db,
        &table,
        "/posts?status=published&sort=score&cols=title,score",
    )
    .await;
    assert!(page
        .within("th", "aria-sort", "ascending")
        .text()
        .contains("Score"));
    assert_eq!(
        row_ids(&page),
        ["posts-row-3", "posts-row-6", "posts-row-9"],
        "score 0 first, ties by key"
    );

    // A page link, followed: the next rows, the sort kept.
    let page = screen(
        db,
        &table,
        "/posts?status=published&sort=score&cols=title,score&page=2",
    )
    .await;
    assert_eq!(
        row_ids(&page),
        ["posts-row-2", "posts-row-5", "posts-row-8"]
    );
    assert!(
        page.text().contains("Showing 4–6 of 6 rows"),
        "{}",
        page.text()
    );

    // The filter form, submitted through the page's own form: it keeps the
    // sort and the columns, and starts at page one.
    let form = Form::from_page(&page, "/posts", "posts-filters").select("status", "draft");
    let sent = form.submit();
    assert!(
        sent.target().starts_with("/posts?status=draft&"),
        "{}",
        sent.target()
    );
    assert!(!sent.target().contains("page="), "{}", sent.target());
    let drafts = screen(db, &table, sent.target()).await;
    assert!(drafts
        .within("th", "aria-sort", "ascending")
        .text()
        .contains("Score"));
    assert_eq!(
        row_ids(&drafts),
        ["posts-row-4", "posts-row-10"],
        "author 1's drafts, ties by key"
    );

    // The column toggle: tick the hidden score, untick the status.
    let page = screen(db, &table, "/posts").await;
    assert!(
        !page.tags("th").iter().any(|th| th.text().contains("Score")),
        "score is hidden by default"
    );
    let form = Form::from_page(&page, "/posts", "posts-columns")
        .select("cols", "score")
        .unselect("cols", "status");
    let sent = form.submit();
    let toggled = screen(db, &table, sent.target()).await;
    let headers: Vec<String> = toggled.tags("th").iter().map(|th| th.text()).collect();
    assert_eq!(headers.len(), 3, "{headers:?}");
    assert!(
        headers[0].contains("Title")
            && headers[1].contains("Author")
            && headers[2].contains("Score"),
        "{headers:?}"
    );

    // Each row's checkbox joins the actions form and names its row.
    let first = toggled
        .fields()
        .into_iter()
        .find(|f| f.attr("name") == Some("key"))
        .expect("a row checkbox");
    assert_eq!(first.attr("form"), Some("posts-actions"));
    assert!(first
        .attr("aria-label")
        .unwrap_or_default()
        .starts_with("Select “Post"));
    scoped.drop_schema().await;
}

/// The live filter form (T59–T61): with dp-swap it asks for the URL the
/// plain form loads, morphs the whole table from that page and pushes the
/// URL. The browser half is `tests/live.rs`; this is the server's half: the
/// attributes, and the page the request gets.
#[tokio::test]
async fn the_filter_form_is_live_and_the_page_it_asks_for_holds_the_whole_table() {
    let Some(scoped) = scoped().await else { return };
    let table = posts();
    let db = &scoped.db;

    let page = screen(db, &table, "/posts?sort=score&cols=title,score").await;
    let form = page
        .forms()
        .into_iter()
        .find(|f| f.attr("id") == Some("posts-filters"))
        .expect("the filter form");
    // Without script, a plain GET form to the list, with its button.
    assert_eq!(form.attr("method"), Some("get"));
    assert_eq!(form.attr("action"), Some("/posts"));
    form.html().assert_button("Apply");
    // With dp-swap: its own URL, debounced, into the whole table, morphed,
    // pushed.
    assert_eq!(form.attr("dp-get"), Some("/posts"));
    assert_eq!(form.attr("dp-trigger"), Some("input changed delay:250ms"));
    assert_eq!(form.attr("dp-target"), Some("#posts"));
    assert_eq!(form.attr("dp-select"), Some("#posts > *"));
    assert_eq!(form.attr("dp-swap"), Some("morph"));
    assert_eq!(form.attr("dp-push-url"), Some("true"));
    // The target is the table's wrapper, and it holds the form: the morph
    // keeps the field the user types in.
    let wrapper = page.within("div", "id", "posts");
    assert!(wrapper
        .forms()
        .iter()
        .any(|f| f.attr("id") == Some("posts-filters")));

    // dp-swap builds the URL as the plain form does (T41): the request is
    // the plain form's submission.
    let sent = Form::from_page(&page, "/posts", "posts-filters")
        .select("status", "draft")
        .submit();
    let asked = sent.target().to_string();
    assert!(asked.starts_with("/posts?status=draft&"), "{asked}");

    // The page it gets holds the whole table under the new filter: the
    // rows, and every link and form that carries the filters.
    let answer = screen(db, &table, &asked).await;
    let region = answer.within("div", "id", "posts");
    assert_eq!(row_ids(&region), ["posts-row-4", "posts-row-10"]);
    region.assert_link_to("/posts?status=draft&sort=-score&cols=title,score");
    let query = region
        .fields()
        .into_iter()
        .find(|f| f.attr("name") == Some("query"))
        .expect("the actions form's filter query");
    assert_eq!(query.attr("value"), Some("status=draft"));
    let typed = region
        .fields()
        .into_iter()
        .find(|f| f.attr("id") == Some("posts-filter-status"))
        .expect("the status field keeps its id, so a morph matches it");
    assert_eq!(typed.attr("name"), Some("status"));
    scoped.drop_schema().await;
}

fn row_ids(page: &Html) -> Vec<String> {
    page.tags("tr")
        .iter()
        .filter_map(|tr| tr.attr("id").map(str::to_string))
        .collect()
}

/// The view's links are the state's own, so the HTML reader also proves the
/// load and the view agree on what a page is.
#[tokio::test]
async fn an_empty_list_says_so_and_draws_no_table() {
    let Some(scoped) = scoped().await else { return };
    let table = posts();
    let page = screen(&scoped.db, &table, "/posts?author=99").await;
    assert!(page.tags("table").is_empty());
    assert!(page.text().contains("Nothing to show."));
    scoped.drop_schema().await;
}

#[tokio::test]
async fn a_facet_counts_only_the_rows_the_rule_lets_the_viewer_see() {
    let Some(scoped) = scoped().await else { return };
    let table = faceted();
    let db = &scoped.db;
    // Drafts are 1, 4, 7, 10; author 1 wrote the even ids. Under the
    // published rule no draft is counted, whatever the filter on status.
    let state = table
        .state("/posts", "status=draft")
        .expect("a valid query");
    let loaded = state.load(db, published()).await.expect("the load");
    assert!(loaded.rows().is_empty());
    assert_eq!(
        loaded.facet("status"),
        Some(&[("published".to_string(), 6)][..])
    );

    // Under the reader's rule (published, and author 1's own) with author 1:
    // drafts 4 and 10, published 2, 6, 8.
    let state = table
        .state("/posts", "status=draft&author=1")
        .expect("a valid query");
    let loaded = state.load(db, reader()).await.expect("the load");
    let mut counts = loaded.facet("status").expect("a facet").to_vec();
    counts.sort();
    assert_eq!(
        counts,
        [("draft".to_string(), 2), ("published".to_string(), 3)]
    );

    // The filter form shows the counts, and a value with no row shows 0.
    let page = screen(db, &table, "/posts?author=1").await;
    let options: Vec<String> = page
        .tags("option")
        .iter()
        .map(|o| o.text().trim().to_string())
        .collect();
    assert!(options.contains(&"draft (2)".to_string()), "{options:?}");
    assert!(
        options.contains(&"published (3)".to_string()),
        "{options:?}"
    );
    let page = screen(db, &table, "/posts?author=3").await;
    assert!(
        page.tags("option")
            .iter()
            .any(|o| o.text().trim() == "draft (0)"),
        "{}",
        page.source()
    );
    scoped.drop_schema().await;
}

/// `estimate_count`: at or over its size, the total is the planner's guess
/// for the same `WHERE`, and the screen says "about"; under it, the load
/// counts.
#[tokio::test]
async fn a_big_count_is_the_planner_s_estimate_and_says_about() {
    let Some(scoped) = scoped().await else { return };
    let db = &scoped.db;
    // Statistics, so the guess for six published rows of ten is near six.
    sqlx::query("ANALYZE posts")
        .execute(db.pool())
        .await
        .expect("analyze");

    let table = posts().estimate_count(2);
    let state = table.state("/posts", "per_page=10").unwrap();
    let loaded = state.load(db, published()).await.unwrap();
    assert!(loaded.estimated());
    let guess = loaded.page().total();
    assert!((2..=10).contains(&guess), "the guess: {guess}");
    // The rows are read as they always are, under the rule.
    assert_eq!(
        loaded.rows().iter().map(|r| r.id).collect::<Vec<_>>(),
        [9, 8, 6, 5, 3, 2]
    );
    let view = loaded.view();
    assert!(view.estimated);
    let html = Html::new(
        brocanth_table::views::DataTable { table: &view }
            .render_to_string()
            .unwrap(),
    );
    assert!(
        html.text().contains(&format!("of about {guess} rows")),
        "{}",
        html.text()
    );
    // The "every matching row" button names no guessed number.
    assert!(
        html.tags("button").iter().any(
            |b| b.attr("value") == Some("matching") && b.text() == "Apply to all matching rows"
        ),
        "{}",
        html.source()
    );

    // Under the declared size, the count is exact.
    let table = posts().estimate_count(1_000);
    let state = table.state("/posts", "per_page=10").unwrap();
    let loaded = state.load(db, published()).await.unwrap();
    assert!(!loaded.estimated());
    assert_eq!(loaded.page().total(), 6);
    assert_eq!(loaded.view().summary, "Showing 1–6 of 6 rows");
    scoped.drop_schema().await;
}

/// The columns form's move buttons: one per shown column and way it can
/// move, each named for a screen reader, and pressed as a person does.
#[tokio::test]
async fn a_move_button_reorders_the_columns_with_no_script() {
    let Some(scoped) = scoped().await else { return };
    let table = posts();
    let db = &scoped.db;
    let page = screen(db, &table, "/posts").await;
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
            ("down:title".into(), "Move “Title” down".into()),
            ("up:status".into(), "Move “Status” up".into()),
            ("down:status".into(), "Move “Status” down".into()),
            ("up:author".into(), "Move “Author” up".into()),
        ],
        "none for the hidden score, none past an end"
    );

    // Pressed: author moves above status; the ticked boxes go with it.
    let sent = Form::from_page(&page, "/posts", "posts-columns")
        .select("cols", "score")
        .submit_with("up:author");
    let moved = screen(db, &table, sent.target()).await;
    let headers: Vec<String> = moved
        .tags("th")
        .iter()
        .map(|th| th.text().trim().to_string())
        .collect();
    assert_eq!(headers, ["Title", "Author", "Status", "Score"]);
    // Its links write the order, never the move.
    moved.assert_link_to("/posts?sort=title&cols=title,author,status,score");
    assert!(!moved.source().contains("move=up"), "{}", moved.source());

    // Enter, or `submit()`, presses the show button, not a move.
    let sent = Form::from_page(&page, "/posts", "posts-columns").submit();
    assert!(!sent.target().contains("move="), "{}", sent.target());
    scoped.drop_schema().await;
}

/// Pinned columns: drawn in their group, each header and cell `sticky` at
/// the sum of the widths before it on its side.
#[tokio::test]
async fn a_pinned_column_sticks_at_the_widths_before_it() {
    let Some(scoped) = scoped().await else { return };
    let table = common::pinned();
    let page = screen(&scoped.db, &table, "/posts?cols=author,score,status,title").await;
    let headers = page.tags("th");
    let read: Vec<(String, Option<&str>, Option<&str>)> = headers
        .iter()
        .map(|th| {
            (
                th.text().trim().to_string(),
                th.attr("data-pin"),
                th.attr("style"),
            )
        })
        .collect();
    let sticky = |side: &str, at: u16, width: u16| {
        format!(
            "position:sticky;inset-inline-{side}:{at}rem;box-sizing:border-box;width:{width}rem;min-width:{width}rem"
        )
    };
    assert_eq!(
        read,
        [
            (
                "Status".to_string(),
                Some("start"),
                Some(sticky("start", 0, 8).as_str())
            ),
            (
                "Title".to_string(),
                Some("start"),
                Some(sticky("start", 8, 12).as_str())
            ),
            ("Score".to_string(), None, Some("width:5rem")),
            (
                "Author".to_string(),
                Some("end"),
                Some(sticky("end", 0, 6).as_str())
            ),
        ]
    );
    let row = page
        .tags("tr")
        .into_iter()
        .find(|tr| tr.attr("id").is_some())
        .expect("a row");
    let tds = row.html().tags("td");
    let cells: Vec<(Option<&str>, Option<&str>)> = tds
        .iter()
        .map(|td| (td.attr("data-pin"), td.attr("style")))
        .collect();
    assert_eq!(
        cells,
        [
            (
                Some("start"),
                Some("position:sticky;inset-inline-start:0rem")
            ),
            (
                Some("start"),
                Some("position:sticky;inset-inline-start:8rem")
            ),
            (None, None),
            (Some("end"), Some("position:sticky;inset-inline-end:0rem")),
        ]
    );
    scoped.drop_schema().await;
}

/// The first `<tag>` whose `attr` is `value`.
fn element(page: &Html, tag: &str, attr: &str, value: &str) -> brocanth_test::Element {
    page.tags(tag)
        .into_iter()
        .find(|e| e.attr(attr) == Some(value))
        .unwrap_or_else(|| panic!("no <{tag} {attr}=\"{value}\">:\n{}", page.source()))
}

/// One page of a "load more" table: its rows, its next and previous links,
/// and the range its last row says.
async fn more_page(
    db: &Db,
    table: &Table<Post, PostRow>,
    query: &str,
    rule: Pred<PostColumn>,
) -> (Vec<i64>, Option<String>, Option<String>, String) {
    let state = table.state("/posts", query).expect("a valid query");
    let loaded = state.load(db, rule).await.expect("the load");
    let view = loaded.view();
    let more = view.more.expect("a `more` table draws its last row");
    (
        loaded.rows().iter().map(|r| r.id).collect(),
        more.next,
        more.previous,
        more.range,
    )
}

#[tokio::test]
async fn load_more_walks_every_row_once_under_the_rule() {
    let Some(scoped) = scoped().await else { return };
    let table = posts().more();
    // Published: 9, 8, 6, 5, 3, 2, three a page.
    let (rows, next, previous, range) = more_page(&scoped.db, &table, "", published()).await;
    assert_eq!(rows, [9, 8, 6]);
    assert_eq!(next.as_deref(), Some("/posts?after=i6"));
    assert_eq!(previous, None);
    assert_eq!(range, "Showing 1–3 of 6 rows");
    let (rows, next, previous, range) =
        more_page(&scoped.db, &table, "after=i6", published()).await;
    assert_eq!(rows, [5, 3, 2]);
    assert_eq!(next, None, "the last page");
    assert_eq!(previous.as_deref(), Some("/posts?before=i5"));
    assert_eq!(range, "Showing 4–6 of 6 rows");
    // Back: the same rows as the first page, in the same order.
    let (rows, next, previous, range) =
        more_page(&scoped.db, &table, "before=i5", published()).await;
    assert_eq!(rows, [9, 8, 6]);
    assert_eq!(next.as_deref(), Some("/posts?after=i6"));
    assert_eq!(previous, None);
    assert_eq!(range, "Showing 1–3 of 6 rows");

    // On a sort with ties the cursor carries the key too, and the pages
    // hold the numbered table's rows, in its order.
    let mut seen = Vec::new();
    let mut query = "sort=-score".to_string();
    loop {
        let (rows, next, _, _) = more_page(&scoped.db, &table, &query, reader()).await;
        seen.extend(rows);
        let Some(next) = next else { break };
        query = next.trim_start_matches("/posts?").to_string();
        assert!(query.starts_with("sort=-score&after=i"), "{query}");
    }
    let mut numbered = Vec::new();
    for page in 1..=3 {
        let query = format!("sort=-score&page={page}");
        numbered.extend(ids(&scoped.db, &posts(), &query, reader()).await.0);
    }
    assert_eq!(seen, numbered);
    scoped.drop_schema().await;
}

#[tokio::test]
async fn the_last_row_fetches_the_next_page_and_is_a_link_with_no_script() {
    let Some(scoped) = scoped().await else { return };
    let table = posts().more();
    // The reader's rows by author 1: 10, 8, 6, 4, 2.
    let page = screen(&scoped.db, &table, "/posts?author=1").await;
    assert_eq!(page.tags("tbody")[0].attr("id"), Some("posts-rows"));
    let more = element(&page, "tr", "id", "posts-more");
    assert_eq!(more.attr("dp-get"), Some("/posts?author=1&after=i6"));
    assert_eq!(more.attr("dp-trigger"), Some("revealed"));
    assert_eq!(more.attr("dp-target"), Some("this"));
    assert_eq!(more.attr("dp-swap"), Some("outerHTML"));
    assert_eq!(more.attr("dp-select"), Some("#posts-rows > tr"));
    assert!(
        more.text().contains("Showing 1–3 of 5 rows"),
        "{}",
        page.source()
    );
    page.assert_link_to("/posts?author=1&after=i6");
    // The last row is the body's last, so the next rows go where it was.
    assert_eq!(
        row_ids(&page).last().map(String::as_str),
        Some("posts-more")
    );
    // No numbered pager and no summary line: the last row says the range.
    assert!(page.tags("nav").is_empty(), "{}", page.source());
    assert!(!page.source().contains("data-table-summary"));

    let page = screen(&scoped.db, &table, "/posts?author=1&after=i6").await;
    let more = element(&page, "tr", "id", "posts-more");
    assert_eq!(more.attr("dp-get"), None, "the last page");
    assert!(
        more.text().contains("Showing 4–5 of 5 rows"),
        "{}",
        page.source()
    );
    page.assert_link_to("/posts?author=1&before=i4");
    scoped.drop_schema().await;
}

#[tokio::test]
async fn a_window_draws_its_rows_in_their_place_in_the_whole_count() {
    use brocanth_table::Window;

    let Some(scoped) = scoped().await else { return };
    let table = posts().window(Window::rows(2).row_height(30).max_offset(4));
    // The reader's eight rows, two a window, two windows deep.
    let page = screen(&scoped.db, &table, "/posts?page=2").await;
    let grid = element(&page, "table", "data-table-grid", "");
    assert_eq!(
        grid.attr("aria-rowcount"),
        Some("9"),
        "every row and the header"
    );
    assert_eq!(grid.attr("data-table-window"), Some(""));
    assert_eq!(grid.attr("data-window-rows"), Some("2"));
    assert_eq!(grid.attr("data-window-height"), Some("30"));
    assert_eq!(grid.attr("data-window-reachable"), Some("4"));
    assert_eq!(grid.attr("data-window-href"), Some("/posts"));
    let rows = page.tags("tr");
    assert_eq!(rows[0].attr("aria-rowindex"), Some("1"), "the header row");
    let indexes: Vec<Option<&str>> = rows[1..]
        .iter()
        .map(|tr| tr.attr("aria-rowindex"))
        .collect();
    assert_eq!(indexes, [Some("4"), Some("5")], "rows 3 and 4 of the list");
    // A cut cell shows its full text on hover.
    assert!(
        page.source().contains("title=\"Post 08\""),
        "{}",
        page.source()
    );
    // The pager stops before the deepest offset; the summary counts all.
    assert!(
        page.text().contains("Showing 3–4 of 8 rows"),
        "{}",
        page.text()
    );
    page.assert_link_to("/posts");
    assert!(!page.source().contains("page=3"), "{}", page.source());
    scoped.drop_schema().await;
}

/// The two sources agree (T142): for one data set, each table, query and
/// rule gives the same rows, page, cursors, facets and drawn table from
/// Postgres (`load`) and from memory (`load_from`). A query a table
/// refuses is refused by its state, before either source runs.
#[tokio::test]
async fn postgres_and_memory_agree_on_one_data_set() {
    use brocanth_table::Window;

    let Some(scoped) = scoped().await else { return };
    let tables = [
        ("numbered", posts()),
        ("faceted", faceted()),
        ("more", posts().more()),
        ("window", posts().window(Window::rows(2).max_offset(6))),
        ("pinned", common::pinned()),
    ];
    let queries = [
        "",
        "per_page=10",
        "status=draft",
        "status=published&author=1",
        "status__ne=draft&per_page=10",
        "status=draft&status=published&per_page=4",
        "score__ge=1&sort=-score",
        "score__in=0,2&sort=score&per_page=10",
        "author=1&sort=-score&page=2",
        "author__in=1,2&page=2",
        "sort=title",
        "sort=-title&page=3",
        "page=99",
        "author=99",
        "cols=score,title&sort=score",
        "after=i6",
        "before=i5",
        "sort=-score&after=i1.i7",
        // "Post 06", in the cursor's hexadecimal.
        "sort=-title&after=t506f7374203036",
    ];
    let rules = [
        ("published", published()),
        ("reader", reader()),
        ("always", Pred::Always),
        ("never", Pred::Never),
    ];
    let ids = |rows: &[PostRow]| rows.iter().map(|r| r.id).collect::<Vec<_>>();
    let counts = |loaded: &brocanth_table::Loaded<'_, Post, PostRow>| {
        let mut counts = loaded.facet("status").unwrap_or_default().to_vec();
        counts.sort();
        counts
    };
    let draw = |view: brocanth_table::TableView| {
        brocanth_table::views::DataTable { table: &view }
            .render_to_string()
            .expect("the components render")
    };
    let mut compared = 0;
    for (name, table) in &tables {
        for query in queries {
            for (rule_name, rule) in &rules {
                let Ok(state) = table.state("/posts", query) else {
                    continue;
                };
                let what = format!("{name} `{query}` under {rule_name}");
                let sql = state
                    .load(&scoped.db, rule.clone())
                    .await
                    .unwrap_or_else(|e| panic!("{what}: {e}"));
                let memory = table
                    .state("/posts", query)
                    .unwrap()
                    .load_from(common::rows(), rule.clone())
                    .unwrap_or_else(|e| panic!("{what}: {e}"));
                assert_eq!(ids(sql.rows()), ids(memory.rows()), "{what}");
                assert_eq!(sql.page(), memory.page(), "{what}");
                assert_eq!(sql.next(), memory.next(), "{what}");
                assert_eq!(sql.previous(), memory.previous(), "{what}");
                assert_eq!(counts(&sql), counts(&memory), "{what}");
                assert_eq!(draw(sql.view()), draw(memory.view()), "{what}");
                compared += 1;
            }
        }
    }
    assert!(compared > 200, "only {compared} cases ran");
    scoped.drop_schema().await;
}

/// `q` of a table that searches rows in memory cannot run in SQL: a 500
/// with a `help:` line, never a list that ignores the term.
#[tokio::test]
async fn a_search_of_rows_in_memory_is_refused_in_postgres() {
    let Some(scoped) = scoped().await else { return };
    let table = posts().search_rows(|row: &PostRow, q| row.title.contains(q));
    let state = table.state("/posts", "q=Post").unwrap();
    let Err(e) = state.load(&scoped.db, published()).await else {
        panic!("a search the database cannot run");
    };
    assert_eq!(e.status(), 500);
    assert!(e.to_string().contains("help: give the table a"), "{e}");
    scoped.drop_schema().await;
}
