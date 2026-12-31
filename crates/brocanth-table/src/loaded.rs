//! One page of rows, from either source: Postgres (`TableState::load`,
//! feature `postgres`) or rows in memory (`TableState::load_from`).

use brocanth_pagination::{Cursor, Page};
use brocanth_policy::Entity;

use crate::state::TableState;
use crate::view::{More, TableView};

/// The counts of each faceted column: its id, and each value with its rows.
pub(crate) type Facets = Vec<(String, Vec<(String, u64)>)>;

/// One page of a table, read under a rule: the rows, where the page sits,
/// and the state that asked for it.
///
/// Only a load makes one: `TableState::load` (feature `postgres`) runs the
/// rule in SQL, and [`TableState::load_from`] evaluates it on each row in
/// memory. Both apply the rule before they count, so the total counts the
/// rows the pages show.
/// There is no constructor from rows filtered elsewhere, because a list
/// filtered after it was paged lies about its total (PLAN.md §9).
pub struct Loaded<'t, E: Entity, R> {
    pub(crate) state: TableState<'t, E, R>,
    pub(crate) rows: Vec<R>,
    pub(crate) page: Page,
    pub(crate) facets: Facets,
    pub(crate) estimated: bool,
    pub(crate) more: Option<More>,
}

impl<'t, E: Entity, R: 'static> Loaded<'t, E, R> {
    /// The rows, in the table's order.
    pub fn rows(&self) -> &[R] {
        &self.rows
    }

    /// The page: its number (clamped to the last page), its size and the
    /// total under the same `WHERE`. On a "load more" table the number is
    /// always one; the total is still every matching row.
    pub fn page(&self) -> Page {
        self.page
    }

    /// The cursor of the next keyset page, on a "load more" table that has
    /// one.
    pub fn next(&self) -> Option<&Cursor> {
        self.more.as_ref()?.next.as_ref()
    }

    /// The cursor of the previous keyset page, on a "load more" table read
    /// with a cursor that has rows before it.
    pub fn previous(&self) -> Option<&Cursor> {
        self.more.as_ref()?.previous.as_ref()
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
            .find(|(id, _)| id == column)
            .map(|(_, counts)| counts.as_slice())
    }

    /// Whether the page's total is the planner's estimate, not a count:
    /// the table declares [`Table::estimate_count`](crate::Table) and the
    /// estimate reached it. Never for rows in memory: they are counted.
    pub fn estimated(&self) -> bool {
        self.estimated
    }

    /// The view of this page, for a template.
    pub fn view(&self) -> TableView {
        self.state.view_of(
            &self.rows,
            self.page,
            &self.facets,
            self.estimated,
            self.more.as_ref(),
        )
    }
}
