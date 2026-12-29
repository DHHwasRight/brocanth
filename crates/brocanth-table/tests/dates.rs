//! Date and date-time filters (§26, T103–T108), on a real Postgres with
//! `BROCANTH_TEST_DATABASE_URL`: a range keeps the right rows at its edges
//! and stays under the rule; the filter form draws two labelled inputs that
//! keep their values after a submit; a bad date is a 400 with `help:`.
//! A SQL `date` column (§26, T123–T125) compares day with day.
//!
//! Each test runs in a schema of its own and drops it after. The session's
//! `TimeZone` is not UTC, so a test also shows that it changes nothing: a
//! day bound as a `timestamptz` against the `date` column `due` would drop
//! the first day of each range here.

use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};

use brocanth_db::sqlx::postgres::{PgConnectOptions, PgPoolOptions, PgRow};
use brocanth_db::sqlx::types::chrono::{DateTime, Utc};
use brocanth_db::sqlx::{self, AssertSqlSafe, PgPool, Row as _};
use brocanth_db::Db;
use brocanth_policy::{Column, Entity, Ident, Pred};
use brocanth_table::{Col, Direction, Limits, Table};
use brocanth_test::{Form, Html};
use rsx::Template as _;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum EventColumn {
    Id,
    AuthorId,
    Title,
    At,
    Due,
}

impl Column for EventColumn {
    const ALL: &'static [Self] = &[Self::Id, Self::AuthorId, Self::Title, Self::At, Self::Due];
    fn name(&self) -> &'static str {
        match self {
            Self::Id => "id",
            Self::AuthorId => "author_id",
            Self::Title => "title",
            Self::At => "at",
            Self::Due => "due",
        }
    }
}

struct Event;

impl Entity for Event {
    type Column = EventColumn;
    const TABLE: Ident = Ident::must("events");
    const PRIMARY_KEY: EventColumn = EventColumn::Id;
}

struct EventRow {
    id: i64,
    title: String,
    at: DateTime<Utc>,
}

impl<'r> sqlx::FromRow<'r, PgRow> for EventRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(EventRow {
            id: row.try_get("id")?,
            title: row.try_get("title")?,
            at: row.try_get("at")?,
        })
    }
}

/// Title; `day`, a date filter on `at`; `moment`, a date-time filter on
/// the same column, hidden; `due`, a date filter on the SQL `date` column,
/// hidden. Oldest first, ten rows a page.
fn events() -> Table<Event, EventRow> {
    Table::new("events", "Events")
        .key(|row: &EventRow| row.id)
        .column(Col::new("title", "Title").text(|row: &EventRow| row.title.clone()))
        .column(
            Col::new("day", "Day")
                .text(|row: &EventRow| row.at.to_rfc3339())
                .filter_date(EventColumn::At),
        )
        .column(
            Col::new("moment", "Moment")
                .text(|row: &EventRow| row.at.to_rfc3339())
                .filter_datetime(EventColumn::At)
                .hidden(),
        )
        .column(
            Col::new("due", "Due")
                .text(|row: &EventRow| row.at.to_rfc3339())
                .filter_sql_date(EventColumn::Due)
                .hidden(),
        )
        .default_sort("id", EventColumn::Id, Direction::Ascending)
        .per_page(Limits::new(10, 10))
}

/// What each row's `at` is, in UTC. Its `due` is the day of `at` in UTC,
/// as a `date`. Author 2 wrote row 3 only.
const ROWS: &[(i64, &str)] = &[
    (1, "2026-11-30T23:59:59.999999Z"),
    (2, "2026-12-01T00:00:00Z"),
    (3, "2026-12-15T12:00:00Z"),
    (4, "2026-12-31T23:59:59.999999Z"),
    (5, "2027-01-01T00:00:00Z"),
    (6, "2026-12-31T23:59:30Z"),
];

/// The list rule of author 1: their own events. Row 3 is not theirs.
fn mine() -> Pred<EventColumn> {
    Pred::eq(EventColumn::AuthorId, 1_i64)
}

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

/// A schema of its own with `events` in it, read in a session whose time
/// zone is 14 hours ahead of UTC.
async fn scoped() -> Option<Scoped> {
    let Ok(url) = std::env::var("BROCANTH_TEST_DATABASE_URL") else {
        eprintln!("skipped: set BROCANTH_TEST_DATABASE_URL to run the Postgres tests");
        return None;
    };
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let schema = format!(
        "brocanth_table_dates_t{}_{}",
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
    // Set after the connection, not as a startup option: sqlx sends
    // `TimeZone=UTC` at startup, and that one wins.
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::raw_sql("SET TIME ZONE 'Pacific/Kiritimati'")
                    .execute(conn)
                    .await?;
                Ok(())
            })
        })
        .connect_with(options)
        .await
        .expect("connecting to the test schema");
    let zone: String = sqlx::query_scalar("SELECT current_setting('TimeZone')")
        .fetch_one(&pool)
        .await
        .expect("the session's time zone");
    assert_eq!(zone, "Pacific/Kiritimati", "the session is not UTC");
    sqlx::raw_sql(AssertSqlSafe(
        "CREATE TABLE events (
            id bigint PRIMARY KEY,
            author_id bigint NOT NULL,
            title text NOT NULL,
            at timestamptz NOT NULL,
            due date NOT NULL
        )",
    ))
    .execute(&pool)
    .await
    .expect("the events table");
    for (id, at) in ROWS {
        // `due` from the text, not from `at`: `at::date` is cast in the
        // session's time zone.
        sqlx::query(
            "INSERT INTO events VALUES ($1, $2, $3, $4::text::timestamptz, left($4::text, 10)::date)",
        )
            .bind(id)
            .bind(if *id == 3 { 2_i64 } else { 1 })
            .bind(format!("Event {id}"))
            .bind(*at)
            .execute(&pool)
            .await
            .expect("an event");
    }
    Some(Scoped {
        db: Db::from_pool(pool),
        admin,
        schema,
    })
}

async fn ids(db: &Db, query: &str, rule: Pred<EventColumn>) -> (Vec<i64>, u64) {
    let table = events();
    let state = table.state("/events", query).expect("a valid query");
    let loaded = state.load(db, rule).await.expect("the load");
    (
        loaded.rows().iter().map(|r| r.id).collect(),
        loaded.page().total(),
    )
}

#[tokio::test]
async fn a_date_range_keeps_both_days_whole_and_stays_under_the_rule() {
    let Some(scoped) = scoped().await else { return };
    let db = &scoped.db;
    let december = "day__ge=2026-12-01&day__le=2026-12-31";

    // Both ends kept whole: the first instant of the 1st and the last
    // microsecond of the 31st. The microsecond before and the instant
    // after are out.
    assert_eq!(ids(db, december, Pred::Always).await, (vec![2, 3, 4, 6], 4));
    // The rule removes row 3, from the page and from the count.
    assert_eq!(ids(db, december, mine()).await, (vec![2, 4, 6], 3));
    // `__lt` is the exclusive end, and `__gt` leaves its day out.
    assert_eq!(
        ids(db, "day__ge=2026-12-01&day__lt=2027-01-01", mine()).await,
        (vec![2, 4, 6], 3)
    );
    assert_eq!(
        ids(db, "day__gt=2026-11-30", mine()).await,
        (vec![2, 4, 5, 6], 4)
    );
    // One day: `ge` and `le` of the same date.
    assert_eq!(
        ids(db, "day__ge=2026-12-31&day__le=2026-12-31", mine()).await,
        (vec![4, 6], 2)
    );
    scoped.drop_schema().await;
}

#[tokio::test]
async fn a_sql_date_range_compares_days_in_any_session_zone_under_the_rule() {
    let Some(scoped) = scoped().await else { return };
    let db = &scoped.db;
    let december = "due__ge=2026-12-01&due__le=2026-12-31";

    // Both ends kept: the 1st (row 2) and the 31st (rows 4 and 6), in a
    // session 14 hours ahead of UTC. The 30th and the 1st of January are
    // out.
    assert_eq!(ids(db, december, Pred::Always).await, (vec![2, 3, 4, 6], 4));
    // The rule removes row 3, from the page and from the count.
    assert_eq!(ids(db, december, mine()).await, (vec![2, 4, 6], 3));
    // `__lt` and `__gt` leave their day out.
    assert_eq!(
        ids(db, "due__ge=2026-12-01&due__lt=2027-01-01", mine()).await,
        (vec![2, 4, 6], 3)
    );
    assert_eq!(
        ids(db, "due__gt=2026-11-30", mine()).await,
        (vec![2, 4, 5, 6], 4)
    );
    assert_eq!(
        ids(db, "due__gt=2026-12-01&due__lt=2026-12-31", Pred::Always).await,
        (vec![3], 1)
    );
    // One day: `ge` and `le` of the same date.
    assert_eq!(
        ids(db, "due__ge=2026-12-31&due__le=2026-12-31", mine()).await,
        (vec![4, 6], 2)
    );
    assert_eq!(ids(db, "due__le=2026-11-30", mine()).await, (vec![1], 1));
    scoped.drop_schema().await;
}

#[tokio::test]
async fn a_moment_range_keeps_its_whole_minute_or_second_in_utc() {
    let Some(scoped) = scoped().await else { return };
    let db = &scoped.db;
    // The minute 23:59 of the 31st, in UTC, holds rows 6 and 4.
    assert_eq!(
        ids(
            db,
            "moment__ge=2026-12-31T23:59&moment__le=2026-12-31T23:59",
            mine()
        )
        .await,
        (vec![4, 6], 2)
    );
    // To the second: 23:59:30 holds row 6 alone.
    assert_eq!(
        ids(
            db,
            "moment__ge=2026-12-31T23:59:30&moment__le=2026-12-31T23:59:30",
            mine()
        )
        .await,
        (vec![6], 1)
    );
    // Midnight of the new year starts there, and `__lt` leaves it out.
    assert_eq!(
        ids(db, "moment__ge=2027-01-01T00:00", mine()).await,
        (vec![5], 1)
    );
    assert_eq!(
        ids(
            db,
            "moment__gt=2026-12-31T23:58&moment__lt=2027-01-01T00:00",
            mine()
        )
        .await,
        (vec![4, 6], 2)
    );
    scoped.drop_schema().await;
}

/// The page at `target`, drawn by `DataTable`, under author 1's rule.
async fn screen(db: &Db, target: &str) -> Html {
    let table = events();
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let state = table.state(path, query).expect("a valid query");
    let loaded = state.load(db, mine()).await.expect("the load");
    let html = brocanth_table::views::DataTable {
        table: &loaded.view(),
    }
    .render_to_string()
    .expect("the components render");
    Html::new(html)
}

fn row_ids(page: &Html) -> Vec<String> {
    page.tags("tr")
        .iter()
        .filter_map(|tr| tr.attr("id").map(str::to_string))
        .collect()
}

/// The label whose `for` is `id`.
fn label_for(page: &Html, id: &str) -> String {
    page.tags("label")
        .iter()
        .find(|l| l.attr("for") == Some(id))
        .map(|l| l.text())
        .unwrap_or_else(|| panic!("no label for `{id}` in {}", page.source()))
}

fn field(page: &Html, name: &str) -> brocanth_test::Element {
    page.fields()
        .into_iter()
        .find(|f| f.attr("name") == Some(name))
        .unwrap_or_else(|| panic!("no field `{name}` in {}", page.source()))
}

#[tokio::test]
async fn the_filter_form_draws_labelled_ranges_and_keeps_their_values() {
    let Some(scoped) = scoped().await else { return };
    let db = &scoped.db;

    let page = screen(db, "/events?day__lt=2027-01-01").await;
    // A fieldset per range, its legend the column's label; a moment says
    // UTC. Each input has a label of its own.
    let legends: Vec<String> = page.tags("legend").iter().map(|l| l.text()).collect();
    assert!(legends.contains(&"Day".to_string()), "{legends:?}");
    assert!(legends.contains(&"Moment (UTC)".to_string()), "{legends:?}");
    assert_eq!(label_for(&page, "events-filter-day-from"), "From");
    assert_eq!(label_for(&page, "events-filter-day-to"), "To");
    assert_eq!(label_for(&page, "events-filter-moment-from"), "From");
    let from = field(&page, "day__ge");
    assert_eq!(from.attr("type"), Some("date"));
    assert_eq!(from.attr("id"), Some("events-filter-day-from"));
    assert_eq!(field(&page, "day__le").attr("type"), Some("date"));
    assert_eq!(
        field(&page, "moment__ge").attr("type"),
        Some("datetime-local")
    );
    // `__lt` from a link has no field: the form carries it hidden.
    assert_eq!(field(&page, "day__lt").attr("type"), Some("hidden"));
    // A SQL date draws as a date does, and its legend names no zone.
    assert!(legends.contains(&"Due".to_string()), "{legends:?}");
    assert_eq!(label_for(&page, "events-filter-due-from"), "From");
    assert_eq!(label_for(&page, "events-filter-due-to"), "To");
    assert_eq!(field(&page, "due__ge").attr("type"), Some("date"));
    assert_eq!(field(&page, "due__le").attr("type"), Some("date"));
    let dues = Form::from_page(&page, "/events", "events-filters")
        .fill("due__ge", "2026-12-31")
        .fill("due__le", "2026-12-31")
        .submit();
    let target = dues.target().to_string();
    assert!(
        target.contains("due__ge=2026-12-31&due__le=2026-12-31"),
        "{target}"
    );
    let due = screen(db, &target).await;
    assert_eq!(row_ids(&due), ["events-row-4", "events-row-6"]);
    assert_eq!(field(&due, "due__ge").attr("value"), Some("2026-12-31"));

    // Submitted through the page's own form, with no script.
    let sent = Form::from_page(&page, "/events", "events-filters")
        .fill("day__ge", "2026-12-01")
        .fill("day__le", "2026-12-31")
        .submit();
    let target = sent.target().to_string();
    assert!(
        target.starts_with("/events?day__ge=2026-12-01&day__le=2026-12-31&"),
        "{target}"
    );
    let filtered = screen(db, &target).await;
    assert_eq!(
        row_ids(&filtered),
        ["events-row-2", "events-row-4", "events-row-6"]
    );
    // The values stay in their fields, and nowhere else: emptying one
    // drops it.
    assert_eq!(
        field(&filtered, "day__ge").attr("value"),
        Some("2026-12-01")
    );
    assert_eq!(
        field(&filtered, "day__le").attr("value"),
        Some("2026-12-31")
    );
    let form = filtered.within("form", "id", "events-filters");
    assert_eq!(
        form.fields()
            .iter()
            .filter(|f| f.attr("name") == Some("day__le"))
            .count(),
        1,
        "{}",
        form.source()
    );
    let wider = Form::from_page(&filtered, "/events", "events-filters")
        .fill("day__le", "")
        .submit();
    assert!(!wider.target().contains("day__le=2"), "{}", wider.target());
    assert_eq!(
        row_ids(&screen(db, wider.target()).await),
        ["events-row-2", "events-row-4", "events-row-6"],
        "`day__lt` still holds the end"
    );

    // The columns form carries the range, so showing a column keeps it.
    let columns = Form::from_page(&filtered, "/events", "events-columns")
        .select("cols", "moment")
        .submit();
    assert!(
        columns
            .target()
            .contains("day__ge=2026-12-01&day__le=2026-12-31"),
        "{}",
        columns.target()
    );
    scoped.drop_schema().await;
}

#[test]
fn a_bad_date_is_a_400_with_help_as_any_bad_filter() {
    let table = events();
    for query in [
        "day__ge=2026-02-30",
        "day__le=12/31/2026",
        "day__ge=2026-12-01T10:00",
        "moment__ge=2026-12-01",
        "moment__le=2026-12-01T10:00Z",
        "moment__le=2026-12-01T25:00",
        "due__ge=2026-02-30",
        "due__le=2026-12-01T10:00",
    ] {
        let Err(error) = table.state("/events", query) else {
            panic!("`{query}` was read");
        };
        assert_eq!(error.status(), 400, "{query}");
        let text = error.to_string();
        assert!(text.contains("help:"), "{query}: {text}");
    }
    // `=` is no date lookup: the help names the ones there are.
    let Err(error) = table.state("/events", "day=2026-12-01") else {
        panic!("`day=` was read");
    };
    assert_eq!(error.status(), 400);
    assert!(error.to_string().contains("day__ge"), "{error}");
    // An empty field is no filter, as for the other kinds.
    assert!(table.state("/events", "day__ge=&day__le=").is_ok());
    let Err(error) = table.state("/events", "due=2026-12-01") else {
        panic!("`due=` was read");
    };
    assert_eq!(error.status(), 400);
    assert!(error.to_string().contains("due__ge"), "{error}");
}
