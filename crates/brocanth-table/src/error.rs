//! What a request, a load or a write got wrong.

use std::fmt;

use brocanth_filters::FilterError;
use brocanth_pagination::ParamError;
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
            | TableError::Selection(_) => 400,
            TableError::Denied { .. } | TableError::Mask(_) => 403,
            TableError::Compile(_) => 500,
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
