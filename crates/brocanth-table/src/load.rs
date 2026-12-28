//! The load: the only way to a table's rows (T4). Behind `postgres`.

use brocanth_db::sqlx::postgres::{PgArguments, PgRow};
use brocanth_db::sqlx::query::{QueryAs, QueryScalar};
use brocanth_db::sqlx::{self, AssertSqlSafe, FromRow, Postgres};
use brocanth_db::Db;
use brocanth_pagination::Page;
use brocanth_policy::{Entity, Pred, Value};

use crate::error::TableError;
use crate::state::TableState;

/// One page of a table, read under a rule: the rows, where the page sits,
/// and the state that asked for it.
///
/// Only [`TableState::load`] makes one. There is no constructor from rows
/// loaded elsewhere, because a list filtered after it was read lies about
/// its total (PLAN.md §9).
pub struct Loaded<'t, E: Entity, R> {
    pub(crate) state: TableState<'t, E, R>,
    pub(crate) rows: Vec<R>,
    pub(crate) page: Page,
    pub(crate) facets: Vec<(&'static str, Vec<(String, u64)>)>,
}

impl<'t, E: Entity, R: 'static> Loaded<'t, E, R> {
    /// The rows, in the table's order.
    pub fn rows(&self) -> &[R] {
        &self.rows
    }

    /// The page: its number (clamped to the last page), its size and the
    /// total under the same `WHERE`.
    pub fn page(&self) -> Page {
        self.page
    }

    /// The state the rows were read for.
    pub fn state(&self) -> &TableState<'t, E, R> {
        &self.state
    }

    /// The rows of each value of a faceted column (`Col::facet`), under the
    /// rule and the other filters. A value with no row is not listed.
    pub fn facet(&self, column: &str) -> Option<&[(String, u64)]> {
        self.facets
            .iter()
            .find(|(id, _)| *id == column)
            .map(|(_, counts)| counts.as_slice())
    }
}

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
        let per_page = self.per_page();
        let facets = self.count_facets(db, &rule).await?;
        let (filter, binds) = self.condition(rule)?;
        let probe = self.statements_at(&filter, binds.clone(), 0, per_page)?;
        let mut count: QueryScalar<'_, Postgres, i64, PgArguments> =
            sqlx::query_scalar(AssertSqlSafe(probe.count));
        for value in &probe.binds {
            count = bind_scalar(count, value);
        }
        let total = u64::try_from(count.fetch_one(db.pool()).await?).unwrap_or(0);
        let page = Page::new(self.page, per_page, total);
        if page.is_empty() {
            return Ok(Loaded {
                state: self,
                rows: Vec::new(),
                page,
                facets,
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
        })
    }

    /// One `GROUP BY` per faceted column (§4.8).
    async fn count_facets(
        &self,
        db: &Db,
        rule: &Pred<E::Column>,
    ) -> Result<Vec<(&'static str, Vec<(String, u64)>)>, TableError> {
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

fn bind_as<'q, R>(
    query: QueryAs<'q, Postgres, R, PgArguments>,
    value: &Value,
) -> QueryAs<'q, Postgres, R, PgArguments> {
    bind_value!(query, value)
}
