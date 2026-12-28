//! Row selection: form state, never URL state (T9).
//!
//! Each row's checkbox belongs to the actions form through its `form`
//! attribute, so the table needs no form around it and the page works with
//! no script. The form posts:
//!
//! | Field | Holds |
//! |---|---|
//! | `action` | the declared action's key |
//! | `key` | one per ticked row: its primary key |
//! | `scope=matching` | the second button: every row the filters match |
//! | `query` | the filters and `q` the page showed, for `scope=matching` |
//!
//! The browser's idea of "all" is never trusted. A list of keys runs as
//! `WHERE <key> = ANY(..) AND <rule>`, and fewer rows changed than keys sent
//! is a denial that rolls the write back. "All matching" reads the filters
//! again with the same declaration and runs `WHERE <rule> AND <filters>`.

use brocanth_filters::Applied;
use brocanth_pagination::query;
use brocanth_policy::{Entity, Pred, SortKind, Sortable, Value};

use crate::error::TableError;
use crate::state::Q;
use crate::table::Table;

/// The most keys one selection posts. Each is a bind, and a page holds far
/// fewer rows; past it, "all matching" is the button to use.
pub const MAX_SELECTED: usize = 1000;

/// An action a table offers its selected rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Action {
    /// What the form posts as `action`.
    pub key: &'static str,
    /// What the select shows.
    pub label: String,
}

/// Which rows a selection names.
#[derive(Clone, Debug)]
pub enum Scope<C: brocanth_policy::Column> {
    /// The rows ticked, by primary key, each once.
    Keys(Vec<Value>),
    /// Every row the filters and `q` match, under the rule.
    Matching {
        /// The filters, read again with the table's declaration.
        applied: Applied<C>,
        /// The search term.
        q: String,
    },
}

/// What an actions form posted: an action and the rows it names.
///
/// Read with [`Table::selection`]. With `postgres`, [`Selection::update`]
/// and [`Selection::delete`] write under the rule; [`Selection::condition`]
/// gives the `WHERE` for a write the page runs itself.
pub struct Selection<'t, E: Entity, R> {
    pub(crate) table: &'t Table<E, R>,
    pub(crate) action: &'static str,
    pub(crate) scope: Scope<E::Column>,
}

impl<E: Entity, R: 'static> Table<E, R>
where
    E::Column: Sortable,
{
    /// Reads the actions form from a POST body
    /// (`application/x-www-form-urlencoded`).
    ///
    /// # Errors
    ///
    /// [`TableError::Selection`], a 400 with a `help:` line, for an action
    /// the table does not declare, no row ticked, a key that is not the
    /// primary key's kind, or more than [`MAX_SELECTED`] keys; and the
    /// filters' own 400 for a `query` they refuse.
    pub fn selection(&self, body: &str) -> Result<Selection<'_, E, R>, TableError> {
        let pairs = query::pairs(body);
        let asked = pairs
            .iter()
            .find(|(k, _)| k == "action")
            .map_or("", |(_, v)| v.as_str());
        let Some(action) = self.actions.iter().find(|a| a.key == asked) else {
            let keys: Vec<&str> = self.actions.iter().map(|a| a.key).collect();
            return Err(TableError::Selection(format!(
                "`action={asked}` is not an action this table offers\n\
                 help: post one of {}",
                if keys.is_empty() {
                    "no action: the table declares none".to_string()
                } else {
                    keys.join(", ")
                }
            )));
        };
        let matching = pairs.iter().any(|(k, v)| k == "scope" && v == "matching");
        let scope = if matching {
            let query_string = pairs
                .iter()
                .find(|(k, _)| k == "query")
                .map_or("", |(_, v)| v.as_str());
            let applied = self.filters().parse(query_string)?;
            let q = if self.searchable() {
                query::param(query_string, Q)
                    .unwrap_or_default()
                    .trim()
                    .to_string()
            } else {
                String::new()
            };
            Scope::Matching { applied, q }
        } else {
            let kind = E::PRIMARY_KEY.sort_kind();
            let mut keys: Vec<Value> = Vec::new();
            for (_, raw) in pairs.iter().filter(|(k, _)| k == "key") {
                let value = match kind {
                    Some(SortKind::Int) => raw.trim().parse::<i64>().ok().map(Value::Int),
                    Some(SortKind::Text) => Some(raw)
                        .filter(|r| !r.contains('\0'))
                        .map(|r| Value::Text(r.clone())),
                    None => None,
                };
                let Some(value) = value else {
                    return Err(TableError::Selection(format!(
                        "`key={raw}` is not a key of this table\n\
                         help: tick the rows' own checkboxes; do not write a key by hand"
                    )));
                };
                if !keys.contains(&value) {
                    keys.push(value);
                }
            }
            if keys.is_empty() {
                return Err(TableError::Selection(
                    "no row is selected\n\
                     help: tick a row, or use the button that applies the action to every matching row"
                        .to_string(),
                ));
            }
            if keys.len() > MAX_SELECTED {
                return Err(TableError::Selection(format!(
                    "{} rows are selected, more than {MAX_SELECTED}\n\
                     help: use the button that applies the action to every matching row",
                    keys.len()
                )));
            }
            Scope::Keys(keys)
        };
        Ok(Selection {
            table: self,
            action: action.key,
            scope,
        })
    }
}

impl<E: Entity, R: 'static> Selection<'_, E, R> {
    /// The action's key.
    pub fn action(&self) -> &'static str {
        self.action
    }

    /// The rows it names.
    pub fn scope(&self) -> &Scope<E::Column> {
        &self.scope
    }

    /// The `WHERE` of a write to these rows under `rule`, the policy's rule
    /// for that write (`update`, `delete`), and its binds, numbered from
    /// `$1`. For a write the page runs itself; [`Selection::update`] and
    /// [`Selection::delete`] use it.
    ///
    /// # Errors
    ///
    /// [`TableError::Compile`] for a column name that is not a bare SQL
    /// identifier.
    pub fn condition(&self, rule: Pred<E::Column>) -> Result<(String, Vec<Value>), TableError> {
        match &self.scope {
            Scope::Keys(keys) => {
                let pred = Pred::one_of(E::PRIMARY_KEY, keys.iter().cloned()).and(rule);
                Ok(pred
                    .condition::<E>(brocanth_policy::Dialect::Postgres)?
                    .into_parts())
            }
            Scope::Matching { applied, q } => crate::sql::condition(self.table, applied, q, rule),
        }
    }
}

#[cfg(feature = "postgres")]
mod write {
    use brocanth_db::sqlx::postgres::PgArguments;
    use brocanth_db::sqlx::query::Query;
    use brocanth_db::sqlx::{self, AssertSqlSafe, Postgres};
    use brocanth_db::Db;
    use brocanth_policy::{Column, Entity, FieldMask, Pred, Value};

    use super::{Scope, Selection};
    use crate::error::TableError;
    use crate::load::bind_value;

    impl<E: Entity, R: 'static> Selection<'_, E, R> {
        /// Sets `set` on the selected rows, under `rule` (the policy's update
        /// rule for the viewer) and `mask` (its writable mask). Returns the
        /// rows changed.
        ///
        /// One transaction. For a list of keys, fewer rows changed than keys
        /// sent rolls it back and is [`TableError::Denied`]: a key the rule
        /// refuses is a forged or stale form, and half a bulk action is
        /// worse than none.
        ///
        /// # Errors
        ///
        /// [`TableError::Mask`] for a column the mask does not permit,
        /// [`TableError::Denied`], and the database's errors.
        pub async fn update(
            self,
            db: &Db,
            rule: Pred<E::Column>,
            mask: &FieldMask<E::Column>,
            set: Vec<(E::Column, Value)>,
        ) -> Result<u64, TableError> {
            mask.check(set.iter().map(|(c, _)| c.name()))?;
            if set.is_empty() {
                return Ok(0);
            }
            let (filter, mut binds) = self.condition(rule)?;
            let mut assignments = Vec::new();
            for (column, value) in set {
                binds.push(value);
                assignments.push(format!(
                    "\"{}\" = ${}",
                    column.ident()?.as_str(),
                    binds.len()
                ));
            }
            let sql = format!(
                "UPDATE \"{}\" SET {} WHERE {filter}",
                E::TABLE.as_str(),
                assignments.join(", ")
            );
            self.run(db, sql, binds).await
        }

        /// Deletes the selected rows, under `rule` (the policy's delete rule
        /// for the viewer). Returns the rows deleted, with the same denial
        /// as [`Selection::update`].
        ///
        /// # Errors
        ///
        /// [`TableError::Denied`], and the database's errors.
        pub async fn delete(self, db: &Db, rule: Pred<E::Column>) -> Result<u64, TableError> {
            let (filter, binds) = self.condition(rule)?;
            let sql = format!("DELETE FROM \"{}\" WHERE {filter}", E::TABLE.as_str());
            self.run(db, sql, binds).await
        }

        async fn run(&self, db: &Db, sql: String, binds: Vec<Value>) -> Result<u64, TableError> {
            let mut tx = db.begin().await?;
            let mut statement: Query<'_, Postgres, PgArguments> = sqlx::query(AssertSqlSafe(sql));
            for value in &binds {
                statement = bind_value!(statement, value);
            }
            let changed = statement.execute(tx.connection()).await?.rows_affected();
            if let Scope::Keys(keys) = &self.scope {
                let asked = keys.len() as u64;
                if changed != asked {
                    tx.rollback().await?;
                    return Err(TableError::Denied { asked, changed });
                }
            }
            tx.commit().await?;
            Ok(changed)
        }
    }
}
