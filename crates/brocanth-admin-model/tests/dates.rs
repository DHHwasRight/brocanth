//! The admin's date filter on a real database, through the list screen
//! (docs/tanstack.md §21, T118–T121).
//!
//! A date-time column named in `ModelAdmin::filterable` takes a range of
//! days, read in UTC. The rows sit on the edges of December 2026: the
//! microsecond before it, its first instant, its last microsecond, and the
//! first instant after it. The connection's `TimeZone` is 14 hours ahead
//! of UTC, so the test also shows that the session's zone changes nothing,
//! for a `timestamptz` column and for a `timestamp` one.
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

mod blog {
    pub mod event {
        use brocanth_model::prelude::*;
        use serde::{Deserialize, Serialize};

        #[sea_orm::model]
        #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel, Serialize, Deserialize)]
        #[sea_orm(table_name = "event")]
        pub struct Model {
            #[sea_orm(primary_key)]
            pub id: i32,
            pub name: String,
            /// A `timestamptz`.
            pub at: Option<DateTimeWithTimeZone>,
            /// A `timestamp`, with no zone: the UTC wall clock.
            pub stamp: Option<DateTime>,
        }

        impl ActiveModelBehavior for ActiveModel {}
    }
}

admin_source! {
    /// The one entity.
    pub struct Models;
    "blog::event" => blog::event::Entity,
}

const SCHEMA: &str = "CREATE TABLE event (id SERIAL PRIMARY KEY, name TEXT NOT NULL, \
     at TIMESTAMPTZ, stamp TIMESTAMP)";

/// The rows, by key: December's edges, and a row with no date.
const ROWS: &str = "INSERT INTO event (id, name, at, stamp) VALUES \
     (1, 'before', '2026-11-30 23:59:59.999999+00', '2026-11-30 23:59:59.999999'), \
     (2, 'first', '2026-12-01 00:00:00+00', '2026-12-01 00:00:00'), \
     (3, 'last', '2026-12-31 23:59:59.999999+00', '2026-12-31 23:59:59.999999'), \
     (4, 'after', '2027-01-01 00:00:00+00', '2027-01-01 00:00:00'), \
     (5, 'undated', NULL, NULL)";

/// The isolated schema with the rows in it, and a connection to it whose
/// session `TimeZone` is 14 hours ahead of UTC. The harness drops the
/// schema; keep it alive as long as the connection.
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
    let schema = harness
        .conn()
        .query_one_raw(brocanth_model::sea_orm::Statement::from_string(
            brocanth_model::sea_orm::DbBackend::Postgres,
            "SELECT current_schema() AS name",
        ))
        .await
        .expect("the schema")
        .expect("a row")
        .try_get::<String>("", "name")
        .expect("its name");

    let url = Harness::postgres_url().expect("the server's URL");
    let mut options = ConnectOptions::new(url);
    options
        // One session, kept: the `SET` below holds for every query.
        .max_connections(1)
        .min_connections(1)
        .sqlx_logging(false)
        .map_sqlx_postgres_opts(move |opts| opts.options([("search_path", schema.as_str())]));
    let conn = Database::connect(options).await.expect("connect");
    // A startup option does not reach the session here: the driver sends
    // its own `TimeZone`. A `SET` on the one session does.
    conn.execute_unprepared("SET TIME ZONE 'Pacific/Kiritimati'")
        .await
        .expect("the zone");
    Some((harness, conn))
}

fn admin(conn: DatabaseConnection) -> Admin {
    Admin::new(
        Arc::new(Models::new(conn)),
        AdminConfig::new()
            .at("/admin")
            .discovering(Discovery::new().under("blog"))
            .model("event", |m| {
                m.list_columns(["id", "name", "at", "stamp"])
                    .filterable(["at", "stamp"])
            })
            .unscoped_rows_unsafe_for_development()
            .with_policy(AllowAllUnsafeForDevelopment),
    )
}

/// `GET /admin/event?{query}`, awaited: `rt::block_on` inside a tokio test
/// parks the runtime it waits on.
async fn list(admin: &Admin, query: &str) -> Html {
    struct Anyone;
    let response = admin
        .dispatch(
            Principal::new(&Anyone),
            "GET",
            "/admin/event",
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
async fn a_date_range_narrows_the_admin_list_in_utc() {
    let Some((_harness, conn)) = database().await else {
        return;
    };
    let zone = conn
        .query_one_raw(brocanth_model::sea_orm::Statement::from_string(
            brocanth_model::sea_orm::DbBackend::Postgres,
            "SELECT current_setting('TimeZone') AS zone",
        ))
        .await
        .expect("the zone")
        .expect("a row")
        .try_get::<String>("", "zone")
        .expect("its name");
    assert_eq!(zone, "Pacific/Kiritimati", "the session is not in UTC");
    let admin = admin(conn);

    let page = list(&admin, "").await;
    assert_eq!(
        names(&page),
        ["before", "first", "last", "after", "undated"]
    );

    // December, through the page's own form: both days kept, the
    // microsecond before and the instant after left out.
    for column in ["at", "stamp"] {
        let form = Form::from_page(&page, "/admin/event", "admin-filters")
            .fill(&format!("{column}__ge"), "2026-12-01")
            .fill(&format!("{column}__le"), "2026-12-31");
        let december = list(&admin, &query_of(&form)).await;
        assert_eq!(names(&december), ["first", "last"], "{column}");
        december.assert_text("1–2 of 2");
        let kept = Form::from_page(&december, "/admin/event", "admin-filters");
        assert_eq!(
            kept.value(&format!("{column}__ge")),
            Some("2026-12-01".to_string())
        );
    }

    for (query, want) in [
        ("at__ge=2026-12-01", &["first", "last", "after"][..]),
        ("at__le=2026-11-30", &["before"]),
        ("at__lt=2026-12-01", &["before"]),
        ("at__gt=2026-12-31", &["after"]),
        ("at__ge=2026-12-31&at__le=2026-12-31", &["last"]),
        (
            "stamp__gt=2026-11-30&stamp__lt=2027-01-01",
            &["first", "last"],
        ),
        // A filter on each column: both apply.
        ("at__ge=2026-12-01&stamp__le=2026-12-01", &["first"]),
    ] {
        let page = list(&admin, query).await;
        assert_eq!(names(&page), want, "{query}");
    }

    // A bad date is dropped, as every bad filter value is (§16 Q4).
    for query in [
        "at__ge=2026-02-30",
        "at__le=2026-12-31T23:59",
        "at=2026-12-01",
    ] {
        let page = list(&admin, query).await;
        assert_eq!(names(&page).len(), 5, "{query}");
    }
}
