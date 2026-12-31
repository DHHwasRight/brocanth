//! What a request, a load or a write got wrong.

use std::fmt;

use brocanth_filters::FilterError;
use brocanth_pagination::{CursorError, ParamError};
use brocanth_policy::{CompileError, MaskViolation};

/// A table request or write that cannot go on. Each message ends with a
/// `help:` line; [`TableError::status`] is the HTTP status to answer with.
#[derive(Debug)]
#[non_exhaustive]
pub enum TableError {
    /// A filter or a sort the table refuses: 400.
    Filter(FilterError),
    /// `page` or `per_page` is not a number: 400.
    Param(ParamError),
    /// `after` or `before` on a table that pages by number: 400.
    Keyset,
    /// `page` past the first on a "load more" table, which pages by
    /// cursor: 400.
    Paged,
    /// A cursor that does not fit the sort: a key of the wrong kind or
    /// number (400), or a sort a cursor cannot carry (500, the
    /// declaration's bug).
    Cursor(CursorError),
    /// A window page that starts at the deepest offset or past it: 400.
    Deep {
        /// The deepest offset the table reads.
        max_offset: u64,
    },
    /// A selection form that names no action, an action the table does not
    /// declare, no row, a key of the wrong kind, or too many keys: 400.
    Selection(String),
    /// A write changed fewer rows than the keys it was sent: some are not
    /// the viewer's to change, or are gone (PLAN.md §9, obligation 2). The
    /// write is rolled back: 403.
    Denied {
        /// The keys sent.
        asked: u64,
        /// The rows the rule let the write change.
        changed: u64,
    },
    /// A write sets a column the viewer's mask does not permit: 403.
    Mask(MaskViolation),
    /// A column or table name that is not a bare SQL identifier: the
    /// declaration's bug, 500.
    Compile(CompileError),
    /// A column the declaration refuses: an id that cannot name a column,
    /// one declared twice, or a reserved query key. `Col::new` and
    /// `Table::column` panic with it; `Col::try_new` and
    /// `Table::try_column` return it, for columns made from data: 500.
    Declaration(String),
    /// The rows' source cannot run what the table or the rule asks: a rule
    /// that needs the database over rows in memory, or a search of the
    /// other source (T143): 500.
    Source(String),
    /// The table's search cannot be written: 500.
    #[cfg(feature = "search")]
    Search(brocanth_search::SearchError),
    /// The database refused or failed: 500.
    #[cfg(feature = "postgres")]
    Db(brocanth_db::DbError),
}

impl TableError {
    /// The HTTP status to answer with.
    ///
    /// A page's blanket `From` makes every error a 500, so map this one by
    /// hand: `.map_err(|e| Error::new(e.status(), e.to_string()))?`.
    #[must_use]
    pub fn status(&self) -> u16 {
        match self {
            TableError::Filter(_)
            | TableError::Param(_)
            | TableError::Keyset
            | TableError::Paged
            | TableError::Deep { .. }
            | TableError::Selection(_) => 400,
            TableError::Cursor(e) => e.status(),
            TableError::Denied { .. } | TableError::Mask(_) => 403,
            TableError::Compile(_) | TableError::Declaration(_) | TableError::Source(_) => 500,
            #[cfg(feature = "search")]
            TableError::Search(_) => 500,
            #[cfg(feature = "postgres")]
            TableError::Db(_) => 500,
        }
    }
}

impl fmt::Display for TableError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TableError::Filter(e) => e.fmt(f),
            TableError::Param(e) => e.fmt(f),
            TableError::Keyset => f.write_str(
                "`after` and `before` are keyset cursors, and this table pages by number\n\
                 help: follow the table's own page links, which write `page`",
            ),
            TableError::Paged => f.write_str(
                "`page` is a page number, and this table loads more rows by cursor\n\
                 help: follow the table's own \"next\" link, which writes `after`, or drop `page`",
            ),
            TableError::Cursor(e) => e.fmt(f),
            TableError::Deep { max_offset } => write!(
                f,
                "this page starts past row {max_offset}, the deepest this table reads\n\
                 help: narrow the list with a filter or a search, then scroll"
            ),
            TableError::Selection(e) => f.write_str(e),
            TableError::Denied { asked, changed } => write!(
                f,
                "{asked} row(s) were selected and the rule let {changed} change; nothing was written\n\
                 help: reload the list: some rows are not yours to change, or are gone"
            ),
            TableError::Mask(e) => e.fmt(f),
            TableError::Compile(e) => write!(
                f,
                "{e}\nhelp: name each column of the entity with letters, digits and `_`"
            ),
            TableError::Declaration(e) | TableError::Source(e) => f.write_str(e),
            #[cfg(feature = "search")]
            TableError::Search(e) => e.fmt(f),
            #[cfg(feature = "postgres")]
            TableError::Db(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for TableError {}

impl From<FilterError> for TableError {
    fn from(e: FilterError) -> Self {
        TableError::Filter(e)
    }
}

impl From<ParamError> for TableError {
    fn from(e: ParamError) -> Self {
        TableError::Param(e)
    }
}

impl From<CursorError> for TableError {
    fn from(e: CursorError) -> Self {
        TableError::Cursor(e)
    }
}

impl From<CompileError> for TableError {
    fn from(e: CompileError) -> Self {
        TableError::Compile(e)
    }
}

impl From<MaskViolation> for TableError {
    fn from(e: MaskViolation) -> Self {
        TableError::Mask(e)
    }
}

#[cfg(feature = "search")]
impl From<brocanth_search::SearchError> for TableError {
    fn from(e: brocanth_search::SearchError) -> Self {
        TableError::Search(e)
    }
}

#[cfg(feature = "postgres")]
impl From<brocanth_db::DbError> for TableError {
    fn from(e: brocanth_db::DbError) -> Self {
        TableError::Db(e)
    }
}

#[cfg(feature = "postgres")]
impl From<brocanth_db::sqlx::Error> for TableError {
    fn from(e: brocanth_db::sqlx::Error) -> Self {
        TableError::Db(brocanth_db::DbError::from(e))
    }
}
