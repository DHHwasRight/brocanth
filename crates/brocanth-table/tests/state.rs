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
        (sort.name, sort.direction),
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
