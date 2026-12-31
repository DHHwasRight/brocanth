#![cfg_attr(feature = "runtime", doc = include_str!("../README.md"))]
//!
//! ---
//!
//! # Map of the crate
//!
//! - [`Table`] and [`Col`]: the declaration. Columns over a policy entity's
//!   column enum, each with a cell, and when it is declared, a sort and a
//!   filter. [`Labels`] holds the words a table writes, for another language.
//! - [`TableState`]: what one request asked for, read from the URL (T5): the
//!   filters, `sort`, `page`, `per_page`, `q` and `cols`, and on a "load
//!   more" table (`Table::more`) `after` or `before`. It writes every link
//!   back in one canonical order.
//! - [`Window`]: a long table as a window over the whole count, which
//!   `dpwindow.js` (in `brocanth-middleware`) scrolls (T19, T20).
//! - With `postgres`: `TableState::load`, the rows from Postgres (T4). It
//!   takes the policy's list rule and puts the rule, the filters, the search
//!   and the sort into one statement. [`Loaded`] holds the page it read.
//! - [`TableState::load_from`]: the rows the process already holds (T142),
//!   under the same rule and filters, evaluated on each row. The same
//!   [`Loaded`] and the same view.
//! - [`TableView`]: the headless view (T6): headers, rows, the pager, the
//!   forms' fields and hidden state. A project or the admin draws it.
//! - With `rsx`: [`views`], the shipped components, with plain semantic
//!   markup and no classes (T27).
//! - [`Selection`]: the rows an action form posted (T9). With `postgres`, its
//!   writes run the rule again in their own `WHERE`.
//! - [`TableError`]: what a request or a write got wrong, with a status and
//!   a `help:` line.
//!
//! `docs/tanstack.md` §4 is the design.

#![forbid(unsafe_code)]

#[cfg(feature = "runtime")]
mod error;
#[cfg(feature = "postgres")]
mod load;
#[cfg(feature = "runtime")]
mod loaded;
#[cfg(feature = "runtime")]
mod memory;
#[cfg(feature = "runtime")]
mod select;
#[cfg(feature = "runtime")]
mod sql;
#[cfg(feature = "runtime")]
mod state;
#[cfg(feature = "runtime")]
mod table;
#[cfg(feature = "runtime")]
mod view;

#[cfg(feature = "scaffold")]
pub mod scaffold;

/// The shipped components: `DataTable`, and its four parts.
///
/// Compiled into the binary by rsx at macro expansion. Each is a plain
/// component a project's own `.rsx` file calls:
///
/// ```text
/// use brocanth_table::views::DataTable;
///
/// pub fn Index(table: &TableView) -> Element {
///     <h1>Posts</h1>
///     <DataTable table={table} />
/// }
/// ```
// rsx writes a struct per component, with no doc comment on its fields.
#[cfg(feature = "rsx")]
#[allow(missing_docs)]
pub mod views {
    rsx::load_dir!("src/views");

    pub use self::table::{
        DataTable, TableActions, TableColumns, TableFilters, TableGrid, TableMore, TablePager,
    };
}

#[cfg(feature = "runtime")]
pub use error::TableError;
#[cfg(feature = "runtime")]
pub use loaded::Loaded;
#[cfg(feature = "runtime")]
pub use select::{Action, Scope, Selection, MAX_SELECTED};
#[cfg(feature = "runtime")]
pub use sql::{Facet, Statements};
#[cfg(feature = "runtime")]
pub use state::{TableState, COLS, MOVE, Q};
#[cfg(feature = "runtime")]
pub use table::{Align, Col, Labels, Pin, Table, Window, RESERVED};
#[cfg(feature = "runtime")]
pub use view::{
    ActionsView, CellView, ColumnOption, ColumnsView, FieldKind, FieldView, FiltersView,
    HeaderView, MoreView, MoveButton, RangeEnd, RangeView, RowView, TableView, WindowView,
};

/// The filters a table declares, re-exported so a page names one crate.
#[cfg(feature = "runtime")]
pub use brocanth_filters as filters;
/// The paginator a table reads its page with.
#[cfg(feature = "runtime")]
pub use brocanth_pagination as pagination;
#[cfg(feature = "runtime")]
pub use brocanth_pagination::{Direction, Limits};
/// The rule algebra a table's rows are loaded under.
#[cfg(feature = "runtime")]
pub use brocanth_policy as policy;
