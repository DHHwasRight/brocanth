//! The admin's filter on a SQL `date` column, on a real database, through
//! the list screen (docs/tanstack.md §21, T139–T141).
//!
//! A `date` column named in `ModelAdmin::filterable` takes a range of days,
//! compared day with day. The rows sit on the edges of December 2026: the
//! day before it, its first day, its last day, and the day after it. The
//! session's `TimeZone` is 14 hours ahead of UTC, set after the connection
//! and checked (T125): a bound cast to a `timestamptz` would cast the
//! column in that zone too, and drop the first day of each range.
//!
//! A schema of the test's own through `Harness::isolated`; with no server
//! (`BROCANTH_TEST_DATABASE_URL` or `BROCANTH_MODEL_TEST_POSTGRES`) the test
//! prints a skip line and returns.

use std::sync::Arc;

use brocanth_admin::policy::AllowAllUnsafeForDevelopment;
use brocanth_admin::{Admin, AdminConfig, Discovery, Principal, Submission};
use brocanth_admin_model::admin_source;
use brocanth_model::sea_orm::{ConnectOptions, ConnectionTrait, Database, DatabaseConnection};
use brocanth_model::testing::{skipped, Harness};
use brocanth_test::{Form, Html};

mod work {
    pub mod task {
        use brocanth_model::prelude::*;
        use serde::{Deserialize, Serialize};

        #[sea_orm::model]
        #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel, Serialize, Deserialize)]
        #[sea_orm(table_name = "task")]
        pub struct Model {
            #[sea_orm(primary_key)]
            pub id: i32,
            pub name: String,
            /// A SQL `date`.
            pub due: Option<Date>,
        }

        impl ActiveModelBehavior for ActiveModel {}
    }
}

admin_source! {
    /// The one entity.
    pub struct Models;
    "work::task" => work::task::Entity,
}

const SCHEMA: &str = "CREATE TABLE task (id SERIAL PRIMARY KEY, name TEXT NOT NULL, due DATE)";

/// The rows, by key: December's edges, and a row with no date.
const ROWS: &str = "INSERT INTO task (id, name, due) VALUES \
     (1, 'before', '2026-11-30'), \
     (2, 'first', '2026-12-01'), \
     (3, 'last', '2026-12-31'), \
     (4, 'after', '2027-01-01'), \
     (5, 'undated', NULL)";

/// The zone of the session: UTC+14.
const ZONE: &str = "Pacific/Kiritimati";

/// One query's one text column.
async fn text(conn: &DatabaseConnection, sql: &str) -> String {
    conn.query_one_raw(brocanth_model::sea_orm::Statement::from_string(
        brocanth_model::sea_orm::DbBackend::Postgres,
        sql,
    ))
    .await
    .expect(sql)
    .expect("a row")
    .try_get::<String>("", "it")
    .expect("its text")
}

/// The isolated schema with the rows in it, and a connection to it whose
/// session `TimeZone` is [`ZONE`]. The harness drops the schema; keep it
/// alive as long as the connection.
async fn database() -> Option<(Harness, DatabaseConnection)> {
    let Some(harness) = Harness::isolated().await.expect("connect") else {
        skipped("no server: set BROCANTH_TEST_DATABASE_URL");
        return None;
    };
    harness
        .conn()
        .execute_unprepared(SCHEMA)
        .await
        .expect("schema");
    harness.conn().execute_unprepared(ROWS).await.expect("rows");
    let schema = text(harness.conn(), "SELECT current_schema() AS it").await;

    let url = Harness::postgres_url().expect("the server's URL");
    let mut options = ConnectOptions::new(url);
    options
        // One session, kept: the `SET` below holds for every query.
        .max_connections(1)
        .min_connections(1)
        .sqlx_logging(false)
        .map_sqlx_postgres_opts(move |opts| opts.options([("search_path", schema.as_str())]));
    let conn = Database::connect(options).await.expect("connect");
    // After the connection: sqlx sends its own `TimeZone` at startup, and
    // that wins over a startup option (T125).
    conn.execute_unprepared(&format!("SET TIME ZONE '{ZONE}'"))
        .await
        .expect("the zone");
    Some((harness, conn))
}

fn admin(conn: DatabaseConnection) -> Admin {
    Admin::new(
        Arc::new(Models::new(conn)),
        AdminConfig::new()
            .at("/admin")
            .discovering(Discovery::new().under("work"))
            .model("task", |m| {
                m.list_columns(["id", "name", "due"]).filterable(["due"])
            })
            .unscoped_rows_unsafe_for_development()
            .with_policy(AllowAllUnsafeForDevelopment),
    )
}

/// `GET /admin/task?{query}`, awaited: `rt::block_on` inside a tokio test
/// parks the runtime it waits on.
async fn list(admin: &Admin, query: &str) -> Html {
    struct Anyone;
    let response = admin
        .dispatch(
            Principal::new(&Anyone),
            "GET",
            "/admin/task",
            query,
            &Submission::new(),
        )
        .await
        .expect("dispatch");
    assert_eq!(response.status(), 200, "{query}");
    Html::new(response.html().expect("a page"))
}

/// The rows' names, in order.
fn names(page: &Html) -> Vec<String> {
    page.tags("tr")
        .iter()
        .filter(|row| {
            row.attr("id")
                .is_some_and(|id| id.starts_with("admin-row-"))
        })
        .filter_map(|row| {
            row.html()
                .tags("td")
                .get(1)
                .map(|c| c.text().trim().to_string())
        })
        .collect()
}

/// What a GET form sends.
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

#[tokio::test]
async fn a_day_range_on_a_sql_date_compares_day_with_day_in_any_session_zone() {
    let Some((_harness, conn)) = database().await else {
        return;
    };
    assert_eq!(
        text(&conn, "SELECT current_setting('TimeZone') AS it").await,
        ZONE,
        "the session is not in the far zone"
    );
    // The zone is one that moves a day: the first day of December, cast to
    // a `timestamptz` in this session, is still November in UTC.
    assert_eq!(
        text(
            &conn,
            "SELECT (DATE '2026-12-01'::timestamptz AT TIME ZONE 'UTC')::date::text AS it"
        )
        .await,
        "2026-11-30"
    );
    let admin = admin(conn);

    let page = list(&admin, "").await;
    assert_eq!(
        names(&page),
        ["before", "first", "last", "after", "undated"]
    );

    // December, through the page's own form: both days kept, the day
    // before and the day after left out.
    let form = Form::from_page(&page, "/admin/task", "admin-filters")
        .fill("due__ge", "2026-12-01")
        .fill("due__le", "2026-12-31");
    let december = list(&admin, &query_of(&form)).await;
    assert_eq!(names(&december), ["first", "last"]);
    december.assert_text("1–2 of 2");
    let kept = Form::from_page(&december, "/admin/task", "admin-filters");
    assert_eq!(kept.value("due__ge"), Some("2026-12-01".to_string()));
    assert_eq!(kept.value("due__le"), Some("2026-12-31".to_string()));

    for (query, want) in [
        ("due__ge=2026-12-01", &["first", "last", "after"][..]),
        ("due__le=2026-11-30", &["before"]),
        ("due__le=2026-12-01", &["before", "first"]),
        ("due__lt=2026-12-01", &["before"]),
        ("due__gt=2026-12-31", &["after"]),
        ("due__ge=2026-12-31&due__le=2026-12-31", &["last"]),
        ("due__gt=2026-11-30&due__lt=2027-01-01", &["first", "last"]),
    ] {
        let page = list(&admin, query).await;
        assert_eq!(names(&page), want, "{query}");
    }

    // A bad day is dropped, as every bad filter value is (T136).
    for query in [
        "due__ge=2026-02-30",
        "due__le=2026-12-31T23:59",
        "due=2026-12-01",
        "due__ne=2026-12-01",
    ] {
        let page = list(&admin, query).await;
        assert_eq!(names(&page).len(), 5, "{query}");
    }
}
