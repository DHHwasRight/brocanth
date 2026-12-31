//! The URL state, with no database: what a request is read as, the links it
//! writes back, what it refuses, and the statements a load would run.

mod common;

use brocanth_policy::{FieldMask, Pred, Value};
use brocanth_table::{Col, Table, TableError};
use common::{faceted, posts, Post, PostColumn, PostRow};

#[test]
fn a_request_reads_its_filters_sort_page_and_columns() {
    let table = posts();
    let state = table
        .state(
            "/posts",
            "status=published&sort=-score&page=2&per_page=5&cols=title,score",
        )
        .unwrap();
    let sort = state.sort().unwrap();
    assert_eq!(
        (sort.name.as_ref(), sort.direction),
        ("score", brocanth_table::Direction::Descending)
    );
    assert_eq!(state.page(), 2);
    assert_eq!(state.per_page(), 5);
    let visible: Vec<&str> = state.visible().iter().map(|c| c.id()).collect();
    assert_eq!(visible, ["title", "score"]);
}

#[test]
fn links_are_canonical_and_keep_the_rest_of_the_state() {
    let table = posts();
    // Keys out of order, an unknown key, the default page size.
    let state = table
        .state(
            "/posts",
            "utm_source=mail&page=2&sort=-score&per_page=3&status=published",
        )
        .unwrap();
    assert_eq!(
        state.href(),
        "/posts?status=published&sort=-score&page=2&utm_source=mail"
    );
    // A page link keeps the sort; page one has no `page`.
    assert_eq!(
        state.page_href(3),
        "/posts?status=published&sort=-score&page=3&utm_source=mail"
    );
    assert_eq!(
        state.page_href(1),
        "/posts?status=published&sort=-score&utm_source=mail"
    );
    // A sort link flips its direction, keeps the filters, resets the page.
    assert_eq!(
        state.sort_href("score"),
        "/posts?status=published&sort=score&utm_source=mail"
    );
    assert_eq!(
        state.sort_href("title"),
        "/posts?status=published&sort=title&utm_source=mail"
    );
}

#[test]
fn the_default_sort_and_the_default_columns_are_left_out() {
    let table = posts();
    let state = table.state("/posts", "cols=title,status,author").unwrap();
    assert_eq!(state.href(), "/posts", "the default columns, in order");
    let state = table.state("/posts", "cols=status,title").unwrap();
    assert_eq!(state.href(), "/posts?cols=status,title");
    // Repeated keys, as a form of checkboxes sends them.
    let state = table.state("/posts", "cols=score&cols=title").unwrap();
    assert_eq!(state.href(), "/posts?cols=score,title");
    assert_eq!(
        state.cols_href(&["title", "status", "author"]),
        "/posts",
        "back to the default"
    );
}

#[test]
fn unknown_columns_are_dropped_not_refused() {
    let table = posts();
    let state = table.state("/posts", "cols=nope,title,title").unwrap();
    assert_eq!(state.href(), "/posts?cols=title");
    let state = table.state("/posts", "cols=nope").unwrap();
    assert_eq!(state.href(), "/posts", "nothing left: the default");
}

#[test]
fn a_bad_value_is_a_400_with_help() {
    let table = posts();
    for query in [
        "status=archived",
        "score=many",
        "sort=status",
        "page=two",
        "per_page=x",
        "after=i3",
        "before=i3",
        "status__gt=a",
    ] {
        let Err(error) = table.state("/posts", query) else {
            panic!("{query} is refused");
        };
        assert_eq!(error.status(), 400, "{query}");
        assert!(error.to_string().contains("help:"), "{query}: {error}");
    }
}

#[test]
fn a_column_named_like_a_table_key_is_refused_at_build() {
    let made = std::panic::catch_unwind(|| {
        Table::<Post, PostRow>::new("posts", "Posts").column(Col::new("page", "Page"))
    });
    let message = made
        .err()
        .and_then(|e| e.downcast_ref::<String>().cloned())
        .unwrap();
    assert!(message.contains("help:"), "{message}");
}

#[test]
fn a_masked_column_is_gone_and_cols_cannot_name_it_back() {
    let mask = FieldMask::except([PostColumn::Score]);
    let table = posts().mask(&mask);
    let state = table.state("/posts", "cols=title,score").unwrap();
    let visible: Vec<&str> = state.visible().iter().map(|c| c.id()).collect();
    assert_eq!(visible, ["title"]);
    // Its filter is no filter: the key is an unknown one, kept and unread.
    let state = table.state("/posts", "score=5").unwrap();
    assert!(state.applied().is_empty());
    // Its sort is a 400, as any other unknown sort.
    assert!(table.state("/posts", "sort=score").is_err());
}

#[test]
fn the_rule_the_filters_and_the_sort_go_into_one_statement() {
    let table = posts();
    let state = table
        .state("/posts", "status=published&sort=-score&page=2")
        .unwrap();
    let rule = Pred::eq(PostColumn::AuthorId, 7_i64);
    let statements = state.statements(rule).unwrap();
    let filter = r#"("posts"."author_id" = $1) AND ("posts"."status" = $2)"#;
    assert_eq!(
        statements.count,
        format!(r#"SELECT count(*) FROM "posts" WHERE {filter}"#)
    );
    assert_eq!(
        statements.select,
        format!(
            r#"SELECT "posts"."id", "posts"."author_id", "posts"."title", "posts"."status", "posts"."score" FROM "posts" WHERE {filter} ORDER BY "posts"."score" DESC, "posts"."id" DESC LIMIT 3 OFFSET 3"#
        )
    );
    assert_eq!(
        statements.binds,
        vec![Value::Int(7), Value::Text("published".into())]
    );
}

#[test]
fn a_selection_names_declared_actions_and_typed_keys() {
    let table = posts();
    let selection = table.selection("action=publish&key=3&key=4&key=3").unwrap();
    let (sql, binds) = selection
        .condition(Pred::eq(PostColumn::AuthorId, 7_i64))
        .unwrap();
    assert_eq!(
        sql,
        r#"("posts"."id" IN ($1, $2)) AND ("posts"."author_id" = $3)"#
    );
    assert_eq!(binds, vec![Value::Int(3), Value::Int(4), Value::Int(7)]);

    for body in [
        "action=delete&key=1",
        "action=publish",
        "action=publish&key=x",
    ] {
        let Err(error) = table.selection(body) else {
            panic!("{body} is refused");
        };
        assert!(matches!(error, TableError::Selection(_)), "{body}");
        assert_eq!(error.status(), 400);
        assert!(error.to_string().contains("help:"), "{body}: {error}");
    }

    // "All matching": the filters, read again, under the rule.
    let selection = table
        .selection("action=publish&scope=matching&query=status%3Ddraft")
        .unwrap();
    let (sql, _) = selection
        .condition(Pred::eq(PostColumn::AuthorId, 7_i64))
        .unwrap();
    assert_eq!(
        sql,
        r#"("posts"."author_id" = $1) AND ("posts"."status" = $2)"#
    );
}

#[test]
fn a_facet_counts_under_the_rule_and_the_other_filters_but_not_its_own() {
    let table = faceted();
    let state = table.state("/posts", "status=draft&author=2").unwrap();
    let rule = Pred::eq(PostColumn::AuthorId, 7_i64);
    let facets = state.facets(&rule).unwrap();
    assert_eq!(facets.len(), 1);
    assert_eq!(facets[0].column, "status");
    assert_eq!(
        facets[0].select,
        r#"SELECT "posts"."status"::text, count(*) FROM "posts" WHERE ("posts"."author_id" = $1) AND ("posts"."author_id" = $2) GROUP BY 1"#
    );
    assert_eq!(facets[0].binds, vec![Value::Int(7), Value::Int(2)]);
    // A table with no facet counts nothing.
    let plain = posts();
    let state = plain.state("/posts", "status=draft").unwrap();
    assert!(state.facets(&rule).unwrap().is_empty());
}

#[test]
#[should_panic(expected = "help: call `.facet()` after `.filter_choice(..)`")]
fn a_facet_needs_a_choice_to_count() {
    let _ = Col::<Post, PostRow>::new("score", "Score")
        .filter_int(PostColumn::Score)
        .facet();
}

#[test]
fn a_move_button_swaps_a_shown_column_with_its_neighbour() {
    let table = posts();
    // The form sends the ticked boxes and the move: author one place up.
    let state = table
        .state(
            "/posts",
            "cols=title&cols=status&cols=author&move=up:author",
        )
        .unwrap();
    let visible: Vec<&str> = state.visible().iter().map(|c| c.id()).collect();
    assert_eq!(visible, ["title", "author", "status"]);
    // The links hold the new order, and never the move.
    assert_eq!(state.href(), "/posts?cols=title,author,status");
    // On the default columns, with no `cols`.
    let state = table.state("/posts", "move=down:title").unwrap();
    assert_eq!(state.href(), "/posts?cols=status,title,author");
    // Back to the default order: no `cols` at all.
    let state = table
        .state("/posts", "cols=status,title,author&move=up:title")
        .unwrap();
    assert_eq!(state.href(), "/posts");
    // Past an end, a hidden column, an unknown one, a bad way: no change,
    // and no 400 (`cols` is presentation, T23).
    for moved in [
        "up:title",
        "down:author",
        "up:score",
        "up:nope",
        "left:status",
        "status",
    ] {
        let state = table.state("/posts", &format!("move={moved}")).unwrap();
        assert_eq!(state.href(), "/posts", "{moved}");
    }
}

#[test]
fn a_column_named_move_is_refused_at_build() {
    let made = std::panic::catch_unwind(|| {
        Table::<Post, PostRow>::new("posts", "Posts").column(Col::new("move", "Move"))
    });
    assert!(made.is_err(), "`move` is the move buttons' key");
}

#[test]
fn pinned_columns_are_drawn_in_their_group_whatever_cols_says() {
    let table = common::pinned();
    let state = table.state("/posts", "").unwrap();
    let visible: Vec<&str> = state.visible().iter().map(|c| c.id()).collect();
    assert_eq!(visible, ["title", "status", "score", "author"]);
    // Author first and title last in `cols`: each goes back to its group,
    // and the start group keeps the order `cols` gave it.
    let state = table
        .state("/posts", "cols=author,score,status,title")
        .unwrap();
    let visible: Vec<&str> = state.visible().iter().map(|c| c.id()).collect();
    assert_eq!(visible, ["status", "title", "score", "author"]);
    assert_eq!(state.href(), "/posts?cols=status,title,score,author");
    assert_eq!(
        state.cols_href(&["author", "title", "score"]),
        "/posts?cols=title,score,author"
    );
    // A move does not cross a group: score is the first of its own.
    let state = table.state("/posts", "move=up:score").unwrap();
    assert_eq!(state.href(), "/posts");
    let state = table.state("/posts", "move=up:status").unwrap();
    assert_eq!(state.href(), "/posts?cols=status,title,score,author");
}

#[test]
fn a_pin_without_a_width_or_a_column_is_refused_at_build() {
    for (id, needs) in [("title", "no width"), ("nope", "not declared")] {
        let made = std::panic::catch_unwind(|| {
            Table::<Post, PostRow>::new("posts", "Posts")
                .column(Col::new("title", "Title").text(|row: &PostRow| row.title.clone()))
                .pin_start(id)
        });
        let message = made
            .err()
            .and_then(|e| e.downcast_ref::<String>().cloned())
            .unwrap();
        assert!(message.contains(needs), "{message}");
        assert!(message.contains("help:"), "{message}");
    }
}

#[test]
fn the_estimate_explains_the_same_where() {
    let table = posts().estimate_count(100_000);
    let state = table.state("/posts", "status=published").unwrap();
    let statements = state
        .statements(Pred::eq(PostColumn::AuthorId, 7_i64))
        .unwrap();
    assert_eq!(
        statements.estimate,
        r#"EXPLAIN SELECT 1 FROM "posts" WHERE ("posts"."author_id" = $1) AND ("posts"."status" = $2)"#
    );
}

#[test]
fn a_load_more_table_reads_a_cursor_and_refuses_a_page() {
    let table = posts().more();
    assert!(table.is_more());
    let state = table.state("/posts", "status=published&after=i7").unwrap();
    // Its own address keeps the cursor; a sort or a column change starts
    // from the first rows again.
    assert_eq!(state.href(), "/posts?status=published&after=i7");
    assert_eq!(
        state.sort_href("score"),
        "/posts?status=published&sort=score"
    );
    assert_eq!(
        state.cols_href(&["title", "score"]),
        "/posts?status=published&cols=title,score"
    );
    let state = table.state("/posts", "before=i7&utm=x").unwrap();
    assert_eq!(state.href(), "/posts?before=i7&utm=x");
    for query in [
        "page=2",
        "after=t61",
        "sort=title&after=i3",
        "after=nope",
        "after=i1&before=i2",
    ] {
        let Err(error) = table.state("/posts", query) else {
            panic!("{query} is refused");
        };
        assert_eq!(error.status(), 400, "{query}");
        assert!(error.to_string().contains("help:"), "{query}: {error}");
    }
    // A numbered table still refuses a cursor (T32).
    assert!(matches!(
        posts().state("/posts", "after=i3"),
        Err(TableError::Keyset)
    ));
}

#[test]
fn a_keyset_page_reads_its_cursor_columns_in_the_keyset_order() {
    let table = posts().more();
    let rule = Pred::eq(PostColumn::AuthorId, 7_i64);
    let state = table.state("/posts", "sort=-score&after=i2.i9").unwrap();
    let statements = state.statements(rule.clone()).unwrap();
    assert_eq!(
        statements.select,
        r#"SELECT "posts"."id", "posts"."author_id", "posts"."title", "posts"."status", "posts"."score", "posts"."score"::bigint AS "brocanth_key_0", "posts"."id"::bigint AS "brocanth_key_1" FROM "posts" WHERE ("posts"."author_id" = $1) AND (("posts"."score" < $2) OR (("posts"."score" = $3) AND ("posts"."id" < $4))) ORDER BY "posts"."score" DESC, "posts"."id" DESC LIMIT 4"#
    );
    assert_eq!(
        statements.binds,
        vec![Value::Int(7), Value::Int(2), Value::Int(2), Value::Int(9)]
    );
    // `before` reads the other way round, nearest first.
    let state = table.state("/posts", "sort=title&before=t61.i3").unwrap();
    let select = state.statements(rule.clone()).unwrap().select;
    assert!(
        select.contains(r#""posts"."title"::text AS "brocanth_key_0""#),
        "{select}"
    );
    assert!(
        select.ends_with(r#"ORDER BY "posts"."title" DESC, "posts"."id" DESC LIMIT 4"#),
        "{select}"
    );
    // The first page: no cursor, the key alone when the sort is on it.
    let state = table.state("/posts", "").unwrap();
    let select = state.statements(rule).unwrap().select;
    assert!(
        select.contains(r#""posts"."id"::bigint AS "brocanth_key_0" FROM "posts" WHERE "posts"."author_id" = $1 ORDER BY "posts"."id" DESC LIMIT 4"#),
        "{select}"
    );
}

#[test]
fn a_window_pages_by_its_rows_and_refuses_a_page_past_its_depth() {
    use brocanth_table::Window;

    let window = Window::rows(3).row_height(24).max_offset(7);
    let table = posts().window(window);
    assert_eq!(table.windowed(), Some(window));
    // Pages start at 0, 3 and 6: three pages, nine rows reachable.
    assert_eq!(window.reachable(100), 9);
    assert_eq!(window.reachable(5), 5);
    let state = table.state("/posts", "page=3&per_page=50").unwrap();
    assert_eq!(state.per_page(), 3, "the window's rows, whatever is asked");
    let Err(error) = table.state("/posts", "page=4") else {
        panic!("page 4 starts at row 9, past the depth");
    };
    assert_eq!(error.status(), 400);
    assert!(
        error.to_string().contains("help: narrow the list"),
        "{error}"
    );
    assert!(matches!(error, TableError::Deep { max_offset: 7 }));
    assert!(table.state("/posts", "after=i3").is_err());
}
