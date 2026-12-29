//! The `uuid` and `timestamptz` kinds (docs/policy-rls-bridge.md, decision 5),
//! and the `date` kind (docs/tanstack.md T123).
//!
//! A uuid compared as text puts a cast on the column, and PostgreSQL then
//! cannot use the column's index. So each kind is a [`Value`] of its own, a
//! column type with its own [`typed::Kind`], and a bind PostgreSQL types as
//! `uuid`, `timestamptz` or `date`. A day bound as a `timestamptz` casts a
//! `date` column in the session's time zone; the oracle's session is 14
//! hours ahead of UTC, so that mistake fails here.

#[path = "common/postgres.rs"]
mod postgres;

use brocanth_policy::agreement::check;
use brocanth_policy::typed::{self, ColumnType, Kind};
use brocanth_policy::{Bound, Column, Dialect, Entity, Ident, MapRow, Missing, Pred, Value};
use chrono::{DateTime, NaiveDate, TimeZone as _, Utc};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum C {
    Id,
    Owner,
    At,
}

impl Column for C {
    const ALL: &'static [Self] = &[Self::Id, Self::Owner, Self::At];
    fn name(&self) -> &'static str {
        match self {
            Self::Id => "id",
            Self::Owner => "owner",
            Self::At => "at",
        }
    }
}

struct Event;

impl Entity for Event {
    type Column = C;
    const TABLE: Ident = Ident::must("events");
    const PRIMARY_KEY: C = C::Id;
}

const PG: Dialect = Dialect::Postgres;

fn owner(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

fn at(secs: i64) -> DateTime<Utc> {
    Utc.timestamp_opt(secs, 0).single().expect("a valid time")
}

#[test]
fn a_uuid_is_its_sixteen_bytes() {
    let id = owner(0x0123_4567_89ab_cdef_0123_4567_89ab_cdef);
    let value = Value::from(id);
    assert_eq!(value, Value::Uuid(*id.as_bytes()));
    assert_eq!(value.kind(), "uuid");
    assert_eq!(value.to_string(), id.hyphenated().to_string());
    assert_eq!(Bound::from(id), Bound::of(Value::Uuid(id.into_bytes())));
}

#[test]
fn a_timestamp_is_microseconds_since_the_epoch() {
    let t = Utc
        .timestamp_opt(1_700_000_000, 123_456_789)
        .single()
        .expect("a valid time");
    let value = Value::from(t);
    // Truncated to PostgreSQL's resolution.
    assert_eq!(value, Value::Timestamptz(1_700_000_000_123_456));
    assert_eq!(value.kind(), "timestamptz");
    assert_eq!(value.to_string(), "2023-11-14T22:13:20.123456Z");
    assert_eq!(
        Value::Timestamptz(-1).to_string(),
        "1969-12-31T23:59:59.999999Z"
    );
    assert_eq!(
        Value::Timestamptz(0).to_string(),
        "1970-01-01T00:00:00.000000Z"
    );
}

#[test]
fn the_column_types_have_their_own_kinds() {
    assert_eq!(<<Uuid as ColumnType>::Kind as Kind>::NAME, "uuid");
    assert_eq!(
        <<DateTime<Utc> as ColumnType>::Kind as Kind>::NAME,
        "timestamptz"
    );
    const { assert!(!<Uuid as ColumnType>::NULLABLE) };
    const { assert!(<Option<Uuid> as ColumnType>::NULLABLE) };
    assert!(<Option<DateTime<Utc>> as ColumnType>::samples().contains(&Value::Null));
    assert!(<Uuid as ColumnType>::samples()
        .iter()
        .all(|v| matches!(v, Value::Uuid(_))));
    assert!(<DateTime<Utc> as ColumnType>::samples()
        .iter()
        .all(|v| matches!(v, Value::Timestamptz(_))));
    // A key per row, each one different.
    assert_ne!(<Uuid as ColumnType>::key(1), <Uuid as ColumnType>::key(2));
    // No keyset cursor carries either kind yet.
    assert_eq!(<typed::Uuid as Kind>::SORT, None);
    assert_eq!(<typed::Timestamptz as Kind>::SORT, None);
}

#[test]
fn typed_bind_takes_the_value_and_its_reference() {
    let id = owner(7);
    assert_eq!(typed::bind::<typed::Uuid, _>(id), Bound::from(id));
    assert_eq!(typed::bind::<typed::Uuid, _>(&id), Bound::from(id));
    assert_eq!(
        typed::bind::<typed::Timestamptz, _>(at(5)),
        Bound::of(Value::Timestamptz(5_000_000))
    );
    assert_eq!(
        typed::absent::<typed::Uuid, Uuid>(None, Missing::Deny),
        Bound::or_deny(None::<Uuid>)
    );
    assert_eq!(
        typed::set::<typed::Uuid, _>([owner(1), owner(2)]),
        vec![Value::from(owner(1)), Value::from(owner(2))]
    );
}

#[test]
fn a_condition_binds_each_kind_as_a_parameter() {
    let pred = Pred::all([Pred::eq(C::Owner, owner(7)), Pred::lt(C::At, at(10))]);
    let condition = pred.condition::<Event>(PG).expect("compiles");
    assert_eq!(
        condition.sql(),
        r#"("events"."owner" = $1) AND ("events"."at" < $2)"#
    );
    assert_eq!(
        condition.binds(),
        &[Value::from(owner(7)), Value::Timestamptz(10_000_000)]
    );
}

#[test]
fn eval_orders_uuids_by_bytes_and_timestamps_by_time() {
    let row = MapRow::new()
        .with(C::Id, 1i64)
        .with(C::Owner, owner(5))
        .with(C::At, at(100));
    let admits = |pred: Pred<C>| pred.admits(&row).expect("evaluates");
    assert!(admits(Pred::eq(C::Owner, owner(5))));
    assert!(!admits(Pred::eq(C::Owner, owner(6))));
    assert!(admits(Pred::lt(C::Owner, owner(6))));
    assert!(admits(Pred::gt(C::At, at(99))));
    assert!(!admits(Pred::gt(C::At, at(100))));
    assert!(admits(Pred::one_of(C::Owner, [owner(1), owner(5)])));
}

/// The two interpretations agree on PostgreSQL's own `uuid` and
/// `timestamptz`, NULLs and near misses included.
#[test]
fn eval_agrees_with_postgres_on_uuid_and_timestamptz() {
    let Some(mut db) = postgres::Postgres::new(
        "CREATE TABLE events (id BIGINT PRIMARY KEY, owner UUID, at TIMESTAMPTZ)",
    ) else {
        return;
    };
    let ids = [owner(1), owner(2), Uuid::max()];
    let times = [at(-1), at(0), at(1)];
    let mut rows = Vec::new();
    let mut n = 0;
    for owner in ids.iter().map(|u| Value::from(*u)).chain([Value::Null]) {
        for at in times.iter().map(|t| Value::from(*t)).chain([Value::Null]) {
            n += 1;
            db.execute(
                "INSERT INTO events (id, owner, at) VALUES ($1, $2, $3)",
                &[Value::Int(n), owner.clone(), at.clone()],
            );
            rows.push(
                MapRow::new()
                    .with(C::Id, n)
                    .with(C::Owner, owner.clone())
                    .with(C::At, at),
            );
        }
    }

    let preds: Vec<Pred<C>> = vec![
        Pred::eq(C::Owner, owner(2)),
        Pred::ne(C::Owner, owner(2)),
        Pred::lt(C::Owner, owner(2)),
        Pred::ge(C::Owner, Uuid::max()),
        Pred::is(C::Owner, owner(1)),
        Pred::is_not(C::Owner, owner(1)),
        Pred::is_null(C::Owner),
        Pred::one_of(C::Owner, [owner(1), Uuid::max()]),
        Pred::none_of(C::Owner, [owner(1)]),
        Pred::eq(C::At, at(0)),
        Pred::lt(C::At, at(0)),
        Pred::ge(C::At, at(0)),
        Pred::is_not(C::At, at(1)),
        Pred::one_of(C::At, [at(-1), at(1)]),
        Pred::negate(Pred::any([
            Pred::eq(C::Owner, owner(1)),
            Pred::gt(C::At, at(0)),
        ])),
    ];
    for pred in &preds {
        if let Err(e) = check::<Event, _, _>(pred, &rows, PG, &mut db) {
            panic!("{pred:?}: {e}");
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum D {
    Id,
    Due,
}

impl Column for D {
    const ALL: &'static [Self] = &[Self::Id, Self::Due];
    fn name(&self) -> &'static str {
        match self {
            Self::Id => "id",
            Self::Due => "due",
        }
    }
}

struct Task;

impl Entity for Task {
    type Column = D;
    const TABLE: Ident = Ident::must("tasks");
    const PRIMARY_KEY: D = D::Id;
}

fn ymd(year: i32, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, month, day).expect("a day of the calendar")
}

#[test]
fn a_date_is_days_since_the_epoch() {
    assert_eq!(Value::from(ymd(1970, 1, 1)), Value::Date(0));
    assert_eq!(Value::from(ymd(1969, 12, 31)), Value::Date(-1));
    assert_eq!(Value::from(ymd(2024, 2, 29)), Value::Date(19_782));
    assert_eq!(Value::from(ymd(1, 1, 1)), Value::Date(-719_162));
    let value = Value::from(ymd(2026, 12, 29));
    assert_eq!(value.kind(), "date");
    assert_eq!(value.to_string(), "2026-12-29");
    assert_eq!(Value::Date(-1).to_string(), "1969-12-31");
    assert_eq!(Value::Date(-719_162).to_string(), "0001-01-01");
    assert_eq!(Value::Date(2_932_896).to_string(), "9999-12-31");
    assert_eq!(Bound::from(ymd(1970, 1, 2)), Bound::of(Value::Date(1)));
}

#[test]
fn a_date_column_has_its_own_kind() {
    assert_eq!(<<NaiveDate as ColumnType>::Kind as Kind>::NAME, "date");
    assert_eq!(<NaiveDate as ColumnType>::SQL_TYPE, "date");
    assert!(<Option<NaiveDate> as ColumnType>::samples().contains(&Value::Null));
    assert!(<NaiveDate as ColumnType>::samples()
        .iter()
        .all(|v| matches!(v, Value::Date(_))));
    assert_eq!(<typed::Date as Kind>::SORT, None);
    assert_eq!(
        typed::bind::<typed::Date, _>(ymd(1970, 1, 3)),
        Bound::of(Value::Date(2))
    );
    assert_eq!(
        typed::bind::<typed::Date, _>(&ymd(1970, 1, 3)),
        Bound::of(Value::Date(2))
    );
    let condition = Pred::ge(D::Due, ymd(1970, 1, 2))
        .condition::<Task>(PG)
        .expect("compiles");
    assert_eq!(condition.sql(), r#""tasks"."due" >= $1"#);
    assert_eq!(condition.binds(), &[Value::Date(1)]);
}

#[test]
fn eval_orders_dates_by_day() {
    let row = MapRow::new()
        .with(D::Id, 1i64)
        .with(D::Due, ymd(2026, 12, 1));
    let admits = |pred: Pred<D>| pred.admits(&row).expect("evaluates");
    assert!(admits(Pred::eq(D::Due, ymd(2026, 12, 1))));
    assert!(admits(Pred::ge(D::Due, ymd(2026, 12, 1))));
    assert!(admits(Pred::le(D::Due, ymd(2026, 12, 1))));
    assert!(!admits(Pred::gt(D::Due, ymd(2026, 12, 1))));
    assert!(admits(Pred::lt(D::Due, ymd(2026, 12, 2))));
    assert!(!admits(Pred::lt(D::Due, ymd(2026, 11, 30))));
}

/// The two interpretations agree on PostgreSQL's own `date`, in a session
/// whose time zone is 14 hours ahead of UTC: the bind is a `date`, so the
/// zone plays no part.
#[test]
fn eval_agrees_with_postgres_on_date() {
    let Some(mut db) =
        postgres::Postgres::new("CREATE TABLE tasks (id BIGINT PRIMARY KEY, due DATE)")
    else {
        return;
    };
    let days = [
        ymd(2026, 11, 30),
        ymd(2026, 12, 1),
        ymd(2026, 12, 31),
        ymd(2027, 1, 1),
    ];
    let mut rows = Vec::new();
    let dues = days.iter().map(|d| Value::from(*d)).chain([Value::Null]);
    for (n, due) in (1i64..).zip(dues) {
        db.execute(
            "INSERT INTO tasks (id, due) VALUES ($1, $2)",
            &[Value::Int(n), due.clone()],
        );
        rows.push(MapRow::new().with(D::Id, n).with(D::Due, due));
    }
    let preds: Vec<Pred<D>> = vec![
        Pred::eq(D::Due, ymd(2026, 12, 1)),
        Pred::ge(D::Due, ymd(2026, 12, 1)),
        Pred::le(D::Due, ymd(2026, 12, 31)),
        Pred::gt(D::Due, ymd(2026, 12, 1)),
        Pred::lt(D::Due, ymd(2026, 12, 31)),
        Pred::all([
            Pred::ge(D::Due, ymd(2026, 12, 1)),
            Pred::le(D::Due, ymd(2026, 12, 31)),
        ]),
        Pred::is_not(D::Due, ymd(2027, 1, 1)),
        Pred::one_of(D::Due, [ymd(2026, 11, 30), ymd(2027, 1, 1)]),
        Pred::is_null(D::Due),
    ];
    for pred in &preds {
        if let Err(e) = check::<Task, _, _>(pred, &rows, PG, &mut db) {
            panic!("{pred:?}: {e}");
        }
    }
}
