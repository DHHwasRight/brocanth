//! The statements a table runs: one `WHERE` for the count and the page.

use brocanth_filters::Applied;
use brocanth_policy::{Column, Dialect, Entity, Pred, Value};

use crate::error::TableError;
use crate::state::TableState;
use crate::table::Table;

/// The largest `LIMIT` or `OFFSET` Postgres takes.
const BIGINT_MAX: u64 = i64::MAX as u64;

/// The two statements of one load, as text, with their binds: what
/// [`TableState::load`](crate::TableState) runs. For a test or a log line;
/// rows come only from the load (T4).
#[derive(Clone, Debug, PartialEq)]
pub struct Statements {
    /// `count(*)` over the `WHERE`.
    pub count: String,
    /// `EXPLAIN` of a read of the same `WHERE`: the planner's guess of its
    /// rows, which a table with [`Table::estimate_count`] reads first.
    pub estimate: String,
    /// The page: every column of the entity, the same `WHERE`, the sort with
    /// the primary key last, `LIMIT` and `OFFSET`.
    pub select: String,
    /// The binds of both, in placeholder order.
    pub binds: Vec<Value>,
}

/// The count of one faceted column: its value as text and the rows of
/// each, under the rule, `q` and every filter but the column's own.
#[derive(Clone, Debug, PartialEq)]
pub struct Facet {
    /// The column's id.
    pub column: &'static str,
    /// `SELECT <column>::text, count(*) ... GROUP BY 1`.
    pub select: String,
    /// Its binds, in placeholder order.
    pub binds: Vec<Value>,
}

/// `<rule> AND <filters> [AND <match>]`, compiled, with its binds.
pub(crate) fn condition<E: Entity, R: 'static>(
    table: &Table<E, R>,
    applied: &Applied<E::Column>,
    q: &str,
    rule: Pred<E::Column>,
) -> Result<(String, Vec<Value>), TableError> {
    let (sql, binds) = applied
        .condition::<E>(rule, Dialect::Postgres)?
        .into_parts();
    search(table, sql, binds, q)
}

#[cfg(feature = "search")]
fn search<E: Entity, R: 'static>(
    table: &Table<E, R>,
    sql: String,
    mut binds: Vec<Value>,
    q: &str,
) -> Result<(String, Vec<Value>), TableError> {
    match &table.search {
        Some(index) if !q.is_empty() => {
            binds.push(brocanth_search::Index::<E>::term(q));
            let matches = index.matches(binds.len())?;
            Ok((format!("({sql}) AND ({matches})"), binds))
        }
        _ => Ok((sql, binds)),
    }
}

#[cfg(not(feature = "search"))]
fn search<E: Entity, R: 'static>(
    _table: &Table<E, R>,
    sql: String,
    binds: Vec<Value>,
    _q: &str,
) -> Result<(String, Vec<Value>), TableError> {
    Ok((sql, binds))
}

impl<E: Entity, R: 'static> TableState<'_, E, R> {
    /// The statements a load of this state runs under `rule`, for the page
    /// asked for (the load clamps it past the end).
    ///
    /// # Errors
    ///
    /// [`TableError::Compile`] for a column name that is not a bare SQL
    /// identifier.
    pub fn statements(&self, rule: Pred<E::Column>) -> Result<Statements, TableError> {
        let per_page = self.per_page();
        let offset = self.page.saturating_sub(1).saturating_mul(per_page);
        let (filter, binds) = self.condition(rule)?;
        self.statements_at(&filter, binds, offset, per_page)
    }

    /// The facet counts a load of this state runs under `rule`, one per
    /// column with [`Col::facet`](crate::Col::facet), in declaration order.
    ///
    /// # Errors
    ///
    /// [`TableError::Compile`] for a column name that is not a bare SQL
    /// identifier.
    pub fn facets(&self, rule: &Pred<E::Column>) -> Result<Vec<Facet>, TableError> {
        let table = E::TABLE.as_str();
        let mut out = Vec::new();
        for col in self.table.columns.iter().filter(|c| c.facet) {
            let Some((column, _)) = col.filter else {
                continue;
            };
            let applied = self.applied_without(col.id)?;
            let (filter, binds) = condition(self.table, &applied, &self.q, rule.clone())?;
            let name = column.ident()?;
            out.push(Facet {
                column: col.id,
                select: format!(
                    "SELECT \"{table}\".\"{}\"::text, count(*) FROM \"{table}\" WHERE {filter} GROUP BY 1",
                    name.as_str()
                ),
                binds,
            });
        }
        Ok(out)
    }

    /// The `WHERE` of this state under `rule`, compiled once for both
    /// statements.
    pub(crate) fn condition(
        &self,
        rule: Pred<E::Column>,
    ) -> Result<(String, Vec<Value>), TableError> {
        condition(self.table, &self.applied, &self.q, rule)
    }

    pub(crate) fn statements_at(
        &self,
        filter: &str,
        binds: Vec<Value>,
        offset: u64,
        limit: u64,
    ) -> Result<Statements, TableError> {
        let table = E::TABLE.as_str();
        let mut columns = Vec::new();
        for column in E::Column::ALL {
            columns.push(format!("\"{table}\".\"{}\"", column.ident()?.as_str()));
        }
        let order = self.applied.order_by::<E>(E::PRIMARY_KEY)?;
        let (limit, offset) = (limit.min(BIGINT_MAX), offset.min(BIGINT_MAX));
        Ok(Statements {
            count: format!("SELECT count(*) FROM \"{table}\" WHERE {filter}"),
            estimate: format!("EXPLAIN SELECT 1 FROM \"{table}\" WHERE {filter}"),
            select: format!(
                "SELECT {} FROM \"{table}\" WHERE {filter} ORDER BY {order} LIMIT {limit} OFFSET {offset}",
                columns.join(", ")
            ),
            binds,
        })
    }
}
