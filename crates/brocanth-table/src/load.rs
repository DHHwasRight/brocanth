//! The load from Postgres (T4): the rule, the filters, the search and the
//! sort in one statement. Behind `postgres`. Rows in memory load in
//! `memory.rs` (T142).

use brocanth_db::sqlx::postgres::{PgArguments, PgRow};
use brocanth_db::sqlx::query::{Query, QueryAs, QueryScalar};
use brocanth_db::sqlx::{self, AssertSqlSafe, FromRow, Postgres, Row as _};
use brocanth_db::Db;
use brocanth_pagination::{Cursor, Key, KeysetPage, Page};
use brocanth_policy::{Entity, Pred, SortKind, Value};

use crate::error::TableError;
use crate::loaded::{Facets, Loaded};
use crate::sql::{Statements, KEY_ALIAS};
use crate::state::{TableState, Way};
use crate::table::Paging;
use crate::view::More;

impl<'t, E: Entity, R: 'static> TableState<'t, E, R> {
    /// Reads the page this state asks for, under `rule`: the policy's list
    /// rule for the viewer.
    ///
    /// The rule, the filters and the search go into one `WHERE`, which the
    /// count and the page share, so the total counts the rows the pages
    /// show. The sort ends with the primary key, so two pages never share a
    /// row (T8). The count runs first, and a page past the end reads the
    /// last page.
    ///
    /// With [`Table::estimate_count`](crate::Table), the planner's estimate
    /// of the same `WHERE` comes first; at or over the declared size it is
    /// the total, and no `count(*)` runs.
    ///
    /// `R` reads every column of `E`'s table, by name: derive `FromRow` on a
    /// struct with those fields. A row the rule refuses is never read,
    /// never counted and never shown.
    ///
    /// # Errors
    ///
    /// [`TableError::Compile`] for a column name that is not a bare SQL
    /// identifier, and [`TableError::Db`] for what the database refused.
    pub async fn load(self, db: &Db, rule: Pred<E::Column>) -> Result<Loaded<'t, E, R>, TableError>
    where
        R: for<'r> FromRow<'r, PgRow> + Send + Unpin,
    {
        if self.keyset.is_some() {
            return self.load_more(db, rule).await;
        }
        let per_page = self.per_page();
        let facets = self.count_facets(db, &rule).await?;
        let (filter, binds) = self.condition(rule)?;
        let probe = self.statements_at(&filter, binds.clone(), 0, per_page)?;
        let estimate = match self.table.estimate {
            Some(above) => estimate(db, &probe).await?.filter(|rows| *rows >= above),
            None => None,
        };
        let estimated = estimate.is_some();
        let total = match estimate {
            Some(rows) => rows,
            None => {
                let mut count: QueryScalar<'_, Postgres, i64, PgArguments> =
                    sqlx::query_scalar(AssertSqlSafe(probe.count));
                for value in &probe.binds {
                    count = bind_scalar(count, value);
                }
                u64::try_from(count.fetch_one(db.pool()).await?).unwrap_or(0)
            }
        };
        let page = Page::new(self.page, per_page, total);
        if page.is_empty() {
            return Ok(Loaded {
                state: self,
                rows: Vec::new(),
                page,
                facets,
                estimated,
                more: None,
            });
        }
        let statements = self.statements_at(&filter, binds, page.offset(), page.limit())?;
        let mut select: QueryAs<'_, Postgres, R, PgArguments> =
            sqlx::query_as(AssertSqlSafe(statements.select));
        for value in &statements.binds {
            select = bind_as(select, value);
        }
        let rows = select.fetch_all(db.pool()).await?;
        Ok(Loaded {
            state: self,
            rows,
            page,
            facets,
            estimated,
            more: None,
        })
    }

    /// One `GROUP BY` per faceted column (§4.8).
    async fn count_facets(&self, db: &Db, rule: &Pred<E::Column>) -> Result<Facets, TableError> {
        let mut out = Vec::new();
        for facet in self.facets(rule)? {
            let mut select: QueryAs<'_, Postgres, (Option<String>, i64), PgArguments> =
                sqlx::query_as(AssertSqlSafe(facet.select));
            for value in &facet.binds {
                select = bind_as(select, value);
            }
            let counts = select
                .fetch_all(db.pool())
                .await?
                .into_iter()
                .filter_map(|(value, n)| Some((value?, u64::try_from(n).unwrap_or(0))))
                .collect();
            out.push((facet.column, counts));
        }
        Ok(out)
    }

    /// A "load more" table's page: the rows after (or before) the cursor,
    /// one more than the page shows so the page knows whether there is a
    /// next one, each with the cursor its own key makes. Two counts under
    /// the rule give the total and the first row's position: every matching
    /// row, and those from the cursor on.
    async fn load_more(self, db: &Db, rule: Pred<E::Column>) -> Result<Loaded<'t, E, R>, TableError>
    where
        R: for<'r> FromRow<'r, PgRow> + Send + Unpin,
    {
        let per_page = self.per_page();
        let facets = self.count_facets(db, &rule).await?;
        let (all, all_binds) = self.condition(rule.clone())?;
        let table = E::TABLE.as_str();
        let total = count(
            db,
            format!("SELECT count(*) FROM \"{table}\" WHERE {all}"),
            &all_binds,
        )
        .await?;
        let (filter, binds) = self.keyset_condition(rule)?;
        let statements = self.keyset_statements(&filter, binds)?;
        let way = self.cursor.as_ref().map(|read| read.way);
        let from_cursor = match way {
            Some(_) => count(db, statements.count.clone(), &statements.binds).await?,
            None => total,
        };
        let mut select: Query<'_, Postgres, PgArguments> =
            sqlx::query(AssertSqlSafe(statements.select));
        for value in &statements.binds {
            select = bind_query(select, value);
        }
        let mut keyed = Vec::new();
        for row in select.fetch_all(db.pool()).await? {
            keyed.push((R::from_row(&row)?, self.cursor_of(&row)?));
        }
        let key = |pair: &(R, Cursor)| pair.1.clone();
        let page = match way {
            None => KeysetPage::from_rows(keyed, per_page, key),
            Some(Way::After) => KeysetPage::after(keyed, per_page, key),
            Some(Way::Before) => KeysetPage::before(keyed, per_page, key),
        };
        let shown = page.items.len() as u64;
        let first = match way {
            None => 1,
            Some(Way::After) => total.saturating_sub(from_cursor) + 1,
            Some(Way::Before) => from_cursor.saturating_sub(shown) + 1,
        };
        Ok(Loaded {
            state: self,
            rows: page.items.into_iter().map(|(row, _)| row).collect(),
            page: Page::new(1, per_page, total),
            facets,
            // The range the last row says needs both counts exact (T68).
            estimated: false,
            more: Some(More {
                first,
                next: page.next,
                previous: page.previous,
            }),
        })
    }

    /// The cursor a row read by a keyset page makes: its cursor columns,
    /// read back from their aliases.
    fn cursor_of(&self, row: &PgRow) -> Result<Cursor, TableError> {
        let Paging::More(fns) = &self.table.paging else {
            unreachable!("only a `more` table has a keyset");
        };
        let mut keys = Vec::new();
        for (index, column) in self.cursor_columns().into_iter().enumerate() {
            let alias = format!("{KEY_ALIAS}{index}");
            keys.push(match (fns.kind)(&column) {
                Some(SortKind::Int) => Key::Int(row.try_get::<i64, _>(alias.as_str())?),
                _ => Key::Text(row.try_get::<String, _>(alias.as_str())?),
            });
        }
        Ok(Cursor::new(keys))
    }
}

/// `count(*)` of `sql` with `binds`.
async fn count(db: &Db, sql: String, binds: &[Value]) -> Result<u64, TableError> {
    let mut count: QueryScalar<'_, Postgres, i64, PgArguments> =
        sqlx::query_scalar(AssertSqlSafe(sql));
    for value in binds {
        count = bind_scalar(count, value);
    }
    Ok(u64::try_from(count.fetch_one(db.pool()).await?).unwrap_or(0))
}

/// The planner's estimate of the rows `statements.estimate` reads: the
/// `rows=` of the plan's top node, its first line. `None` when the plan
/// has no such number, and the load counts instead.
async fn estimate(db: &Db, statements: &Statements) -> Result<Option<u64>, TableError> {
    let mut explain: QueryScalar<'_, Postgres, String, PgArguments> =
        sqlx::query_scalar(AssertSqlSafe(statements.estimate.clone()));
    for value in &statements.binds {
        explain = bind_text(explain, value);
    }
    let top = explain.fetch_one(db.pool()).await?;
    Ok(plan_rows(&top))
}

/// `rows=1234` in a plan line such as `Seq Scan on posts  (cost=0.00..35.50
/// rows=1234 width=4)`.
pub(crate) fn plan_rows(line: &str) -> Option<u64> {
    let (_, after) = line.split_once(" rows=")?;
    let digits: String = after.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

macro_rules! bind_value {
    ($query:expr, $value:expr) => {
        match $value {
            Value::Null => $query.bind(None::<String>),
            Value::Bool(b) => $query.bind(*b),
            Value::Int(n) => $query.bind(*n),
            Value::Float(f) => $query.bind(*f),
            Value::Text(t) => $query.bind(t.clone()),
            Value::Bytes(b) => $query.bind(b.clone()),
            Value::Uuid(b) => $query.bind(sqlx::types::Uuid::from_bytes(*b)),
            // Outside chrono's range (only a hand-built `Value` is), the
            // timestamp binds as NULL.
            Value::Timestamptz(micros) => $query.bind(sqlx::types::chrono::DateTime::<
                sqlx::types::chrono::Utc,
            >::from_timestamp_micros(*micros)),
            // A day as a SQL `date`, never a `timestamptz`: the comparison
            // then takes no time zone (docs/tanstack.md T123).
            Value::Date(days) => $query.bind(
                sqlx::types::chrono::DateTime::<sqlx::types::chrono::Utc>::from_timestamp(
                    i64::from(*days) * 86_400,
                    0,
                )
                .map(|t| t.date_naive()),
            ),
        }
    };
}
pub(crate) use bind_value;

fn bind_scalar<'q>(
    query: QueryScalar<'q, Postgres, i64, PgArguments>,
    value: &Value,
) -> QueryScalar<'q, Postgres, i64, PgArguments> {
    bind_value!(query, value)
}

fn bind_query<'q>(
    query: Query<'q, Postgres, PgArguments>,
    value: &Value,
) -> Query<'q, Postgres, PgArguments> {
    bind_value!(query, value)
}

fn bind_as<'q, R>(
    query: QueryAs<'q, Postgres, R, PgArguments>,
    value: &Value,
) -> QueryAs<'q, Postgres, R, PgArguments> {
    bind_value!(query, value)
}

fn bind_text<'q>(
    query: QueryScalar<'q, Postgres, String, PgArguments>,
    value: &Value,
) -> QueryScalar<'q, Postgres, String, PgArguments> {
    bind_value!(query, value)
}

#[cfg(test)]
mod tests {
    use super::plan_rows;

    #[test]
    fn the_estimate_is_the_rows_of_the_top_node() {
        assert_eq!(
            plan_rows("Seq Scan on posts  (cost=0.00..35.50 rows=1234 width=4)"),
            Some(1234)
        );
        assert_eq!(
            plan_rows("Gather  (cost=1000.00..9.99 rows=7 width=4)"),
            Some(7)
        );
        assert_eq!(plan_rows("Result"), None);
    }
}
