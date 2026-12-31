//! The second source: rows the process already holds (T142).
//!
//! The same state and the same predicates as the load from Postgres. The
//! rule AND the filters, one `Pred`, are evaluated on each row with
//! `Pred::eval`: brocanth-policy's interpretation that agrees with SQL,
//! `NULL` included. The rule runs on every row before the count, so the
//! total counts the rows the pages show. Then the order of the SQL path
//! (the sort column, then the primary key, one direction), the page and
//! the facets, each under the rule.

use std::cmp::Ordering;

use brocanth_pagination::{Cursor, Direction, Key, Keyset, KeysetPage, Page};
use brocanth_policy::{Column, Entity, FieldMask, Pred, RowView, SortKind, Value};

use crate::error::TableError;
use crate::loaded::{Facets, Loaded};
use crate::select::{Scope, Selection};
use crate::state::{TableState, Way};
use crate::table::{Matcher, Paging, Table};
use crate::view::More;

impl<'t, E: Entity, R: RowView<E::Column> + 'static> TableState<'t, E, R> {
    /// Reads the page this state asks for from `rows`, under `rule`: the
    /// policy's list rule for the viewer. For rows that are not in
    /// Postgres: a CLI's output, a fixture, another service's answer.
    ///
    /// The same filters, sort, `q`, pages, "load more", window and facets
    /// as [`TableState::load`](crate::TableState), through the same
    /// predicates: each row is kept when `rule` AND the filters admit it
    /// ([`Pred::admits`], SQL's three-valued logic), and `q` when
    /// [`Table::search_rows`] says it matches. The rule runs on every row
    /// before the count, so a row it refuses is never counted, never in a
    /// facet and never shown. The sort ends with the primary key, so two
    /// pages never share a row. The total is a count, never an estimate.
    ///
    /// `R` answers each column of `E` with [`RowView::get`]: the sort, the
    /// filters, the rule and the facets read the row through it, never
    /// through its cells. Text sorts in byte order, as PostgreSQL's `C`
    /// collation does (T146); `NULL` sorts last ascending, as PostgreSQL
    /// does.
    ///
    /// # Errors
    ///
    /// [`TableError::Source`], a 500, when `rule` needs the database (an
    /// `EXISTS`, an opaque fragment with no evaluator), or `q` is set and
    /// the table searches with a Postgres index (`Table::search`) and not
    /// with [`Table::search_rows`].
    pub fn load_from<I>(
        self,
        rows: I,
        rule: Pred<E::Column>,
    ) -> Result<Loaded<'t, E, R>, TableError>
    where
        I: IntoIterator<Item = R>,
    {
        let matcher = matcher(self.table, &self.q)?;
        // The rule and `q` first: the facets count under them, and every
        // other count does too.
        let mut seen = Vec::new();
        for row in rows {
            if admits(&rule, &row)? && matcher.is_none_or(|m| m(&row, &self.q)) {
                seen.push(row);
            }
        }
        let facets = self.count_facets_in(&seen)?;
        let filters = self.applied.pred();
        let mut kept = Vec::new();
        for row in seen {
            if admits(filters, &row)? {
                kept.push(row);
            }
        }
        if self.keyset.is_some() {
            return self.more_from(kept, facets);
        }
        let (column, way) = match self.applied.sort() {
            Some(sort) => (sort.column, sort.direction),
            None => (E::PRIMARY_KEY, Direction::Ascending),
        };
        let mut keyed: Vec<(Vec<Value>, R)> = kept
            .into_iter()
            .map(|row| (vec![row.get(column), row.get(E::PRIMARY_KEY)], row))
            .collect();
        keyed.sort_by(|a, b| along(way, compare(&a.0, &b.0)));
        let total = keyed.len() as u64;
        let page = Page::new(self.page, self.per_page(), total);
        let rows = if page.is_empty() {
            Vec::new()
        } else {
            keyed
                .into_iter()
                .skip(usize::try_from(page.offset()).unwrap_or(usize::MAX))
                .take(usize::try_from(page.limit()).unwrap_or(usize::MAX))
                .map(|(_, row)| row)
                .collect()
        };
        Ok(Loaded {
            state: self,
            rows,
            page,
            facets,
            estimated: false,
            more: None,
        })
    }

    /// A "load more" page of `kept`, the rows the rule and the filters
    /// admit: those after (or before) the cursor in the keyset's order, one
    /// more than the page shows, each with the cursor its keys make. The
    /// cursor compares as the SQL path's does: its columns, cast to their
    /// kind, then the key.
    fn more_from(self, kept: Vec<R>, facets: Facets) -> Result<Loaded<'t, E, R>, TableError> {
        let Paging::More(fns) = &self.table.paging else {
            unreachable!("only a `more` table has a keyset");
        };
        let per_page = self.per_page();
        let way = self
            .applied
            .sort()
            .map_or(Direction::Ascending, |s| s.direction);
        let columns = self.cursor_columns();
        let keys_of = |row: &R| -> Vec<Key> {
            columns
                .iter()
                .map(|column| match ((fns.kind)(column), row.get(*column)) {
                    (Some(SortKind::Int), Value::Int(n)) => Key::Int(n),
                    (_, Value::Text(text)) => Key::Text(text),
                    (_, other) => Key::Text(text_of(&other).unwrap_or_default()),
                })
                .collect()
        };
        let mut keyed: Vec<(Vec<Value>, R, Cursor)> = kept
            .into_iter()
            .map(|row| {
                let keys = keys_of(&row);
                (keys.iter().map(value_of).collect(), row, Cursor::new(keys))
            })
            .collect();
        keyed.sort_by(|a, b| along(way, compare(&a.0, &b.0)));
        let total = keyed.len() as u64;
        let fetch = usize::try_from(Keyset::<E::Column>::fetch(per_page)).unwrap_or(usize::MAX);
        let read = self.cursor.as_ref().map(|read| {
            let at: Vec<Value> = read.cursor.keys().iter().map(value_of).collect();
            (read.way, at)
        });
        let (window, from_cursor): (Vec<(R, Cursor)>, u64) = match &read {
            None => (
                keyed
                    .into_iter()
                    .take(fetch)
                    .map(|(_, r, c)| (r, c))
                    .collect(),
                total,
            ),
            Some((Way::After, at)) => {
                let after: Vec<(R, Cursor)> = keyed
                    .into_iter()
                    .filter(|(keys, _, _)| along(way, compare(keys, at)) == Ordering::Greater)
                    .map(|(_, r, c)| (r, c))
                    .collect();
                let n = after.len() as u64;
                (after.into_iter().take(fetch).collect(), n)
            }
            Some((Way::Before, at)) => {
                // Nearest the cursor first, as the SQL path reads them.
                let before: Vec<(R, Cursor)> = keyed
                    .into_iter()
                    .rev()
                    .filter(|(keys, _, _)| along(way, compare(keys, at)) == Ordering::Less)
                    .map(|(_, r, c)| (r, c))
                    .collect();
                let n = before.len() as u64;
                (before.into_iter().take(fetch).collect(), n)
            }
        };
        let key = |pair: &(R, Cursor)| pair.1.clone();
        let page = match read.as_ref().map(|(way, _)| *way) {
            None => KeysetPage::from_rows(window, per_page, key),
            Some(Way::After) => KeysetPage::after(window, per_page, key),
            Some(Way::Before) => KeysetPage::before(window, per_page, key),
        };
        let shown = page.items.len() as u64;
        let first = match read.as_ref().map(|(way, _)| *way) {
            None => 1,
            Some(Way::After) => total.saturating_sub(from_cursor) + 1,
            Some(Way::Before) => from_cursor.saturating_sub(shown) + 1,
        };
        Ok(Loaded {
            state: self,
            rows: page.items.into_iter().map(|(row, _)| row).collect(),
            page: Page::new(1, per_page, total),
            facets,
            estimated: false,
            more: Some(More {
                first,
                next: page.next,
                previous: page.previous,
            }),
        })
    }

    /// The rows of each value of each faceted column, among `seen` (the
    /// rows the rule and `q` admit), under every filter but the column's
    /// own: the SQL path's `GROUP BY`, value as text.
    fn count_facets_in(&self, seen: &[R]) -> Result<Facets, TableError> {
        let mut out = Vec::new();
        for col in self.table.columns.iter().filter(|c| c.facet) {
            let Some((column, _)) = &col.filter else {
                continue;
            };
            let applied = self.applied_without(&col.id)?;
            let mut counts: Vec<(String, u64)> = Vec::new();
            for row in seen {
                if !admits(applied.pred(), row)? {
                    continue;
                }
                let Some(value) = text_of(&row.get(*column)) else {
                    continue;
                };
                match counts.iter_mut().find(|(v, _)| *v == value) {
                    Some((_, n)) => *n += 1,
                    None => counts.push((value, 1)),
                }
            }
            out.push((col.id.to_string(), counts));
        }
        Ok(out)
    }
}

impl<E: Entity, R: RowView<E::Column> + 'static> Selection<'_, E, R> {
    /// The rows of `rows` this selection names, under `rule` (the policy's
    /// rule for the write): the in-memory side of [`Selection::condition`].
    /// Change them, and only them.
    ///
    /// A list of keys keeps the rows with those primary keys that the rule
    /// admits; "every matching row" reads the filters and `q` again, as the
    /// page did.
    ///
    /// # Errors
    ///
    /// [`TableError::Denied`], a 403, when fewer rows are picked than keys
    /// were sent: a key the rule refuses, or a row that is gone. Change
    /// nothing then, as the SQL write rolls back. [`TableError::Source`] as
    /// for [`TableState::load_from`].
    pub fn pick<'r>(
        &self,
        rows: impl IntoIterator<Item = &'r R>,
        rule: Pred<E::Column>,
    ) -> Result<Vec<&'r R>, TableError>
    where
        R: 'r,
    {
        let (pred, q) = match &self.scope {
            Scope::Keys(keys) => (
                Pred::one_of(E::PRIMARY_KEY, keys.iter().cloned()).and(rule),
                "",
            ),
            Scope::Matching { applied, q } => (applied.within(rule), q.as_str()),
        };
        let matcher = matcher(self.table, q)?;
        let mut picked = Vec::new();
        for row in rows {
            if admits(&pred, row)? && matcher.is_none_or(|m| m(row, q)) {
                picked.push(row);
            }
        }
        if let Scope::Keys(keys) = &self.scope {
            let (asked, changed) = (keys.len() as u64, picked.len() as u64);
            if asked != changed {
                return Err(TableError::Denied { asked, changed });
            }
        }
        Ok(picked)
    }

    /// [`Selection::pick`] for a write that sets `columns`: each must be in
    /// `mask`, the policy's writable mask, as for `Selection::update`.
    ///
    /// # Errors
    ///
    /// [`TableError::Mask`], a 403, for a column the mask does not permit,
    /// before any row is read; then what [`Selection::pick`] returns.
    pub fn pick_for_update<'r>(
        &self,
        rows: impl IntoIterator<Item = &'r R>,
        rule: Pred<E::Column>,
        mask: &FieldMask<E::Column>,
        columns: &[E::Column],
    ) -> Result<Vec<&'r R>, TableError>
    where
        R: 'r,
    {
        mask.check(columns.iter().map(|c| c.name()))?;
        self.pick(rows, rule)
    }
}

/// The search of rows in memory for `q`: `None` with no term.
fn matcher<'a, E: Entity, R>(
    table: &'a Table<E, R>,
    q: &str,
) -> Result<Option<&'a Matcher<R>>, TableError> {
    if q.is_empty() {
        return Ok(None);
    }
    match &table.matcher {
        Some(matches) => Ok(Some(matches)),
        None => Err(TableError::Source(format!(
            "the table `{}` searches with a Postgres index (`Table::search`), and these rows \
             are in memory\n\
             help: declare `Table::search_rows` with a test of a row against the term, or \
             load the rows with `TableState::load`",
            table.id
        ))),
    }
}

/// Whether `pred` admits `row`, as a `WHERE` does.
fn admits<C: Column>(pred: &Pred<C>, row: &dyn RowView<C>) -> Result<bool, TableError> {
    pred.admits(row).map_err(|e| {
        let e = e.to_string();
        TableError::Source(format!(
            "the rule cannot run on rows in memory: {}\n\
             help: load the rows with `TableState::load`, or give each opaque part of the \
             rule an evaluator (`Opaque::with_eval`)",
            e.lines().next().unwrap_or_default()
        ))
    })
}

/// A cursor key as the value it compares as.
fn value_of(key: &Key) -> Value {
    match key {
        Key::Int(n) => Value::Int(*n),
        Key::Text(text) => Value::Text(text.clone()),
    }
}

/// A value as PostgreSQL's `::text` writes it, for a facet; `None` for
/// `NULL`, which the SQL path drops too.
fn text_of(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::Text(text) => Some(text.clone()),
        other => Some(other.to_string()),
    }
}

/// `ordering` for `way`: as it is ascending, reversed descending.
fn along(way: Direction, ordering: Ordering) -> Ordering {
    match way {
        Direction::Ascending => ordering,
        Direction::Descending => ordering.reverse(),
    }
}

/// Two sort keys, column by column, in PostgreSQL's ascending order.
fn compare(a: &[Value], b: &[Value]) -> Ordering {
    a.iter()
        .zip(b)
        .map(|(a, b)| order(a, b))
        .find(|o| o.is_ne())
        .unwrap_or(Ordering::Equal)
}

/// One value against another, ascending: `NULL` last, as PostgreSQL's
/// default `NULLS LAST`; text in byte order, as the `C` collation (T146).
/// Values of two kinds, which one column never holds, order by kind.
fn order(a: &Value, b: &Value) -> Ordering {
    match (a, b) {
        (Value::Null, Value::Null) => Ordering::Equal,
        (Value::Null, _) => Ordering::Greater,
        (_, Value::Null) => Ordering::Less,
        (Value::Bool(x), Value::Bool(y)) => x.cmp(y),
        (Value::Int(x), Value::Int(y)) => x.cmp(y),
        (Value::Float(x), Value::Float(y)) => x.total_cmp(y),
        (Value::Text(x), Value::Text(y)) => x.as_bytes().cmp(y.as_bytes()),
        (Value::Bytes(x), Value::Bytes(y)) => x.cmp(y),
        (Value::Uuid(x), Value::Uuid(y)) => x.cmp(y),
        (Value::Timestamptz(x), Value::Timestamptz(y)) => x.cmp(y),
        (Value::Date(x), Value::Date(y)) => x.cmp(y),
        _ => a.kind().cmp(b.kind()),
    }
}
