//! The seam between the admin and whatever stores the rows.
//!
//! **This is the trait the model layer has to satisfy, and it is deliberately
//! the smallest one that can serve four screens**: enumerate models, describe
//! columns, count, list, fetch, insert, update, delete. Nothing in this crate
//! knows SeaORM exists. [`crate::fixture::Fixture`] implements the trait in
//! memory and is what every test here runs against; [`crate::adapter`] is the
//! one module an application fills in to reach a real database.
//!
//! The trait is `async` because an ORM is. It is object-safe through
//! `async_trait`, because the admin holds one `Arc<dyn AdminData>` and must
//! not be generic over it — a generic would reach the `Views` struct, then
//! every context type, then every template, and the override seam would stop
//! being a plain `Box<dyn View<_>>`.
//!
//! # Every read and write of an existing row carries a [`Scope`]
//!
//! PLAN.md §9: list authorisation is a set comprehension, so the row policy
//! goes into the `WHERE` clause and nowhere else. Every method that touches
//! an existing row takes a [`Scope`], and a source **must** `AND` a
//! [`Scope::Where`] condition into its statement:
//!
//! | method | statement |
//! |---|---|
//! | [`AdminData::count`] | `SELECT count(*) … WHERE <search> AND <filters> AND <scope>` |
//! | [`AdminData::list`] | `SELECT … WHERE <search> AND <filters> AND <filter> AND <scope> ORDER BY … LIMIT … OFFSET …` |
//!
//! `<search>` is [`Search::term`] over [`Search::columns`]; `<filters>` is
//! each of [`Search::filters`], as [`Filter`] says.
//! | [`AdminData::fetch`] | `SELECT … WHERE <pk> = ? AND <scope>` |
//! | [`AdminData::fetch_many`] | `SELECT … WHERE <column> IN (…) AND <scope>` |
//! | [`AdminData::update`] | the write, guarded by `<pk> = ? AND <scope>`; report rows changed |
//! | [`AdminData::delete`] | the same, for a delete |
//!
//! [`AdminData::begin`] opens an [`AdminTransaction`]. It has the same three
//! writes under the same rules, and keeps them all together or not at all.
//!
//! The count and the page get the same scope, so the total and the pages
//! describe one set. A write that reports zero rows is an authorisation
//! failure, and the admin answers `409`: the row stopped matching between the
//! check and the write. So a source must not report a missing row as success.

use std::sync::Arc;

use async_trait::async_trait;
use brocanth_policy::Condition;
use thiserror::Error;

use crate::discovery::RegistryEntry;
use crate::model::{ModelDescriptor, PrimaryKey, Row, Value};
use crate::query::Sort;

/// Field-level failures, as a form needs them.
///
/// The data source raises these when a write is rejected: the model layer's
/// validations run inside the write path (PLAN §7.1), so the admin only learns
/// a record is invalid by trying. Returning them in this shape is what lets
/// the form re-render with the message beside the field that caused it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct FieldErrors {
    entries: Vec<(String, String)>,
    base: Vec<String>,
}

impl FieldErrors {
    /// No errors.
    pub fn new() -> Self {
        FieldErrors::default()
    }

    /// Records a message against a field.
    pub fn add(&mut self, field: impl Into<String>, message: impl Into<String>) {
        self.entries.push((field.into(), message.into()));
    }

    /// Records a message against the record as a whole.
    pub fn add_base(&mut self, message: impl Into<String>) {
        self.base.push(message.into());
    }

    /// Records a message against a field, by value.
    pub fn with(mut self, field: impl Into<String>, message: impl Into<String>) -> Self {
        self.add(field, message);
        self
    }

    /// Every message on one field.
    pub fn on<'a>(&'a self, field: &'a str) -> impl Iterator<Item = &'a str> {
        self.entries
            .iter()
            .filter(move |(f, _)| f == field)
            .map(|(_, m)| m.as_str())
    }

    /// Messages that belong to no single field.
    pub fn base(&self) -> &[String] {
        &self.base
    }

    /// Whether anything is wrong.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty() && self.base.is_empty()
    }
}

/// What a data source can fail with.
#[derive(Debug, Error)]
pub enum DataError {
    /// The key names no model this source holds.
    #[error("no model named `{0}`")]
    UnknownModel(String),
    /// The record is not valid. Carries the per-field messages.
    #[error("the record is not valid")]
    Invalid(FieldErrors),
    /// Anything the storage layer raised.
    #[error("{0}")]
    Backend(String),
}

impl DataError {
    /// A backend failure from any message.
    pub fn backend(message: impl Into<String>) -> Self {
        DataError::Backend(message.into())
    }

    /// The field errors, when this is a validation failure.
    pub fn field_errors(&self) -> Option<&FieldErrors> {
        match self {
            DataError::Invalid(errors) => Some(errors),
            _ => None,
        }
    }
}

/// A search term and the columns it applies to, and the list's filters.
///
/// The columns are the model's configured searchable set, already checked
/// against the schema, so a data source may use them in a query directly.
/// [`AdminData::count`] and [`AdminData::list`] get the same search, so the
/// total and the page describe one set.
#[derive(Clone, Copy, Debug)]
pub struct Search<'a> {
    /// The term. Empty means no search, and a source must then match every row.
    pub term: &'a str,
    /// The columns to match against.
    pub columns: &'a [String],
    /// The filters of the list's filter form. `AND` each one into the
    /// `WHERE` clause, beside the term and the scope. **Do not ignore
    /// them:** a source that does shows the rows the person filtered out,
    /// and a count that does not describe the page.
    pub filters: &'a [Filter],
}

impl<'a> Search<'a> {
    /// A search for `term` over `columns`, with no filter.
    pub fn new(term: &'a str, columns: &'a [String]) -> Search<'a> {
        Search {
            term,
            columns,
            filters: &[],
        }
    }

    /// Whether the term matches every row: no term, or no column to match
    /// it in. The filters still apply.
    pub fn has_no_term(&self) -> bool {
        self.term.is_empty() || self.columns.is_empty()
    }

    /// Whether this search matches everything: no term and no filter.
    pub fn is_empty(&self) -> bool {
        self.has_no_term() && self.filters.is_empty()
    }
}

/// How a [`Filter`] compares a column with its values.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Compare {
    /// Equal to one of the values: `=`, or `IN` for more than one.
    Eq,
    /// Not equal, null-safe: `IS DISTINCT FROM`. A `NULL` cell is kept.
    Ne,
    /// `<`.
    Lt,
    /// `<=`.
    Le,
    /// `>`.
    Gt,
    /// `>=`.
    Ge,
}

impl Compare {
    /// Every comparison, in URL order.
    pub const ALL: &'static [Compare] = &[
        Compare::Eq,
        Compare::Ne,
        Compare::Lt,
        Compare::Le,
        Compare::Gt,
        Compare::Ge,
    ];

    /// The suffix of the query key after `__`: `views__ge`. Empty for
    /// [`Compare::Eq`], which is the bare name.
    pub fn suffix(self) -> &'static str {
        match self {
            Compare::Eq => "",
            Compare::Ne => "ne",
            Compare::Lt => "lt",
            Compare::Le => "le",
            Compare::Gt => "gt",
            Compare::Ge => "ge",
        }
    }
}

/// One filter of the list screen: `AND <column> <compare> <values>`.
///
/// Built only by the admin, from a column whose kind takes a filter
/// (docs/tanstack.md T52). The column is checked against the schema, and
/// the values are typed by its kind: an integer column gets [`Value::Int`].
/// A [`Value::Text`] value compares with the column **as text**
/// (`CAST(<column> AS TEXT)`), so an enum, a `uuid` and a `varchar` column
/// compare alike. A [`Value::Instant`] value (a date filter, T120) compares
/// with a date-time column as a `timestamptz`, never as text: the text of a
/// `timestamptz` depends on the session's `TimeZone`. A [`Value::Date`]
/// value (a filter on a SQL `date` column, T139) compares with the column
/// as a `date`, day with day. `NULL` passes no comparison but
/// [`Compare::Ne`].
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Filter {
    /// The column.
    pub column: String,
    /// The comparison.
    pub compare: Compare,
    /// One value; more than one only for [`Compare::Eq`]: `IN`. Never
    /// empty.
    pub values: Vec<Value>,
}

impl Filter {
    /// Whether a cell holding `cell` passes this filter, for a source that
    /// holds its rows in memory, as [`crate::Fixture`] does. A SQL source
    /// writes the same rule into its `WHERE` clause.
    pub fn matches(&self, cell: Option<&Value>) -> bool {
        use std::cmp::Ordering::{Equal, Greater, Less};
        let Some(cell) = cell.filter(|v| !v.is_null()) else {
            return self.compare == Compare::Ne;
        };
        let ordering = |wanted: &Value| -> Option<std::cmp::Ordering> {
            match (cell, wanted) {
                (_, Value::Text(text)) => Some(cell.as_input().as_str().cmp(text.as_str())),
                (_, Value::Instant(at)) => Some(cell.as_instant()?.cmp(at)),
                (_, Value::Date(day)) => Some(cell.as_date()?.cmp(day)),
                (Value::Int(a), Value::Int(b)) => Some(a.cmp(b)),
                (Value::Bool(a), Value::Bool(b)) => Some(a.cmp(b)),
                (a, b) => number(a)?.partial_cmp(&number(b)?),
            }
        };
        let all = |pass: fn(std::cmp::Ordering) -> bool| {
            self.values.iter().all(|v| ordering(v).is_some_and(pass))
        };
        match self.compare {
            Compare::Eq => self.values.iter().any(|v| ordering(v) == Some(Equal)),
            Compare::Ne => self.values.iter().all(|v| ordering(v) != Some(Equal)),
            Compare::Lt => all(|o| o == Less),
            Compare::Le => all(|o| o != Greater),
            Compare::Gt => all(|o| o == Greater),
            Compare::Ge => all(|o| o != Less),
        }
    }
}

/// A number as a float, to compare an integer cell with a fractional value.
fn number(value: &Value) -> Option<f64> {
    match value {
        Value::Int(n) => Some(*n as f64),
        Value::Float(f) => Some(*f),
        _ => None,
    }
}

/// Which rows a request may touch.
///
/// Built only by the admin, from the model's row policy. There is no
/// `Default`: a source is never handed a scope that nobody decided.
#[derive(Clone, Copy, Debug)]
pub enum Scope<'a> {
    /// No row rule applies.
    ///
    /// Reached only when the configuration called
    /// [`AdminConfig::unscoped_rows_unsafe_for_development`](crate::AdminConfig::unscoped_rows_unsafe_for_development)
    /// and the model has no [`AdminResource`](crate::rows::AdminResource).
    Unscoped,
    /// `AND` this condition into the `WHERE` clause.
    ///
    /// SQL text and an ordered bind list from `brocanth-policy`. Columns are
    /// qualified with the table name, so the table must appear under its own
    /// name: do not alias it. [`Condition::dialect`] says which SQL it is; a
    /// source for another dialect must refuse it, not run it.
    Where(&'a Condition),
}

impl<'a> Scope<'a> {
    /// The condition, when there is one.
    pub fn condition(&self) -> Option<&'a Condition> {
        match self {
            Scope::Unscoped => None,
            Scope::Where(condition) => Some(condition),
        }
    }
}

/// An exact match on one column: `AND <column> = <value>`.
///
/// The admin sets it on [`ListRequest::filter`] to read the children of one
/// record for an inline (see [`crate::inline`]): the posts whose
/// `author_id` is the user on the form. `column` is a column of the listed
/// model, checked against its schema. `value` is typed by that column's
/// kind, so an integer column gets [`Value::Int`].
#[derive(Clone, Copy, Debug)]
pub struct Equals<'a> {
    /// The column.
    pub column: &'a str,
    /// The value it must hold.
    pub value: &'a Value,
}

/// One page of a listing, as the data source is asked for it.
///
/// `offset` and `limit` are already clamped by [`crate::paging::Page`], so an
/// implementation never has to think about a page past the end.
#[derive(Clone, Copy, Debug)]
pub struct ListRequest<'a> {
    /// The model being listed.
    pub model: &'a ModelDescriptor,
    /// Rows to skip.
    pub offset: usize,
    /// Rows to return.
    pub limit: usize,
    /// The search to apply.
    pub search: Search<'a>,
    /// The sort to apply, already checked against the schema.
    pub sort: Option<&'a Sort>,
    /// Only the rows where one column holds one value. `AND` it into the
    /// `WHERE` clause, beside the search and the scope. **Do not ignore
    /// it:** an inline that gets every row shows another record's children
    /// as this one's.
    pub filter: Option<Equals<'a>>,
    /// The row policy. `AND` it into the `WHERE` clause. The matching
    /// [`AdminData::count`] call gets the same one.
    pub scope: Scope<'a>,
}

/// What a guarded write did: the rows it changed, and the row as the write
/// read it, under its lock.
///
/// The admin journals `before` as the values before the write. A source
/// that reads no row returns `None`, and the admin then journals the row it
/// read before the write, which another write may have changed meanwhile.
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub struct Locked {
    /// Rows changed. Zero means what it means for [`AdminData::update`].
    pub rows: u64,
    /// The row as the write found it, when the source read one.
    pub before: Option<Row>,
}

impl Locked {
    /// `rows` changed, and the row the write found.
    pub fn new(rows: u64, before: Option<Row>) -> Locked {
        Locked { rows, before }
    }
}

/// Who a request is for, as a data source may need it: to open its
/// connection as that person, for a database that applies its own row
/// rules (`SET ROLE`, a session variable an RLS policy reads).
///
/// `#[non_exhaustive]`, so a field can be added -- a request id -- without
/// a change to the sources that do not read it. A database identity is not
/// a field: the source builds it from the principal, as
/// `brocanth_admin_model`'s `as_identity` does.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct RequestCx<'a> {
    /// The person, as the policy sees them.
    pub principal: crate::policy::Principal<'a>,
}

impl<'a> RequestCx<'a> {
    /// The context of a request made by `principal`.
    pub fn new(principal: crate::policy::Principal<'a>) -> RequestCx<'a> {
        RequestCx { principal }
    }
}

/// Everything the admin needs from the layer that stores rows.
#[async_trait]
pub trait AdminData: Send + Sync + 'static {
    /// The source one request reads and writes through, or `None` for this
    /// one.
    ///
    /// The admin asks before each read and write of a request, and sends
    /// that call to the source returned. A source over a database that
    /// applies its own row rules returns one bound to the person's database
    /// identity. The default returns `None`: every request shares this
    /// source.
    fn for_request(&self, cx: &RequestCx<'_>) -> Option<SharedData> {
        let _ = cx;
        None
    }

    /// Refuses a configuration this source cannot serve a request with,
    /// before the admin serves one.
    ///
    /// [`Admin::try_new`](crate::Admin::try_new) calls it, so a generated
    /// project fails at start, not on the first request. A source that
    /// runs each request as a database identity builds one here and checks
    /// it. The default accepts.
    ///
    /// # Errors
    ///
    /// [`DataError::Backend`] with the problem and a `help:` line.
    fn check(&self) -> Result<(), DataError> {
        Ok(())
    }

    /// Every model this source holds, before the admin's discovery filter.
    ///
    /// Synchronous, because an entity registry is read out of the binary and
    /// not out of a database. The migration table belongs in this list; it is
    /// [`crate::discovery`]'s job to drop it, not this one's.
    fn registry(&self) -> Vec<RegistryEntry>;

    /// How many rows match the search, its filters **and** the scope.
    async fn count(
        &self,
        model: &ModelDescriptor,
        search: Search<'_>,
        scope: Scope<'_>,
    ) -> Result<usize, DataError>;

    /// One page of rows, filtered by [`ListRequest::scope`] in the query.
    async fn list(&self, request: ListRequest<'_>) -> Result<Vec<Row>, DataError>;

    /// One row, or `None` when the key matches nothing **or** the scope
    /// refuses it. The two are one case on purpose: to tell them apart
    /// discloses that a forbidden row exists.
    async fn fetch(
        &self,
        model: &ModelDescriptor,
        key: &PrimaryKey,
        scope: Scope<'_>,
    ) -> Result<Option<Row>, DataError>;

    /// The rows whose `column` holds one of `keys`, under the scope:
    /// `SELECT … WHERE <column> IN (…) AND <scope>`.
    ///
    /// The admin reads the labels of a page's foreign keys with it, one call
    /// per column. A key that matches nothing, or that the scope refuses, is
    /// left out. The default calls [`AdminData::fetch`] once per key; a SQL
    /// source overrides it with one query.
    async fn fetch_many(
        &self,
        model: &ModelDescriptor,
        column: &str,
        keys: &[String],
        scope: Scope<'_>,
    ) -> Result<Vec<Row>, DataError> {
        let mut out = Vec::new();
        for key in keys {
            let key = PrimaryKey::single(column, key);
            if let Some(row) = self.fetch(model, &key, scope).await? {
                out.push(row);
            }
        }
        Ok(out)
    }

    /// Writes a new row and returns its key.
    ///
    /// Raise [`DataError::Invalid`] rather than a backend error when the
    /// model layer rejects the record: that is what reaches the form as a
    /// message beside the field.
    async fn insert(
        &self,
        model: &ModelDescriptor,
        values: &[(String, Value)],
    ) -> Result<PrimaryKey, DataError>;

    /// Writes over an existing row, guarded by the scope, and reports how
    /// many rows it changed.
    ///
    /// **Do not report zero as success, and do not report a missing row as
    /// one.** The scope is the condition the admin checked a moment ago.
    /// Applying it again inside the write closes the window between the
    /// check and the write (PLAN.md §9 obligation 2). Zero rows is how the
    /// admin learns it lost that race.
    async fn update(
        &self,
        model: &ModelDescriptor,
        key: &PrimaryKey,
        values: &[(String, Value)],
        scope: Scope<'_>,
    ) -> Result<u64, DataError>;

    /// Removes a row, guarded by the scope, and reports how many rows it
    /// removed. Zero means what it means for [`AdminData::update`].
    async fn delete(
        &self,
        model: &ModelDescriptor,
        key: &PrimaryKey,
        scope: Scope<'_>,
    ) -> Result<u64, DataError>;

    /// [`AdminData::update`], and the row as the write read it under its
    /// lock: the journal's "before". The admin calls this one. The default
    /// calls `update` and reads no row.
    async fn update_locked(
        &self,
        model: &ModelDescriptor,
        key: &PrimaryKey,
        values: &[(String, Value)],
        scope: Scope<'_>,
    ) -> Result<Locked, DataError> {
        Ok(Locked::new(
            self.update(model, key, values, scope).await?,
            None,
        ))
    }

    /// [`AdminData::delete`], and the row as the write read it under its
    /// lock. The default calls `delete` and reads no row.
    async fn delete_locked(
        &self,
        model: &ModelDescriptor,
        key: &PrimaryKey,
        scope: Scope<'_>,
    ) -> Result<Locked, DataError> {
        Ok(Locked::new(self.delete(model, key, scope).await?, None))
    }

    /// Opens a unit of work: writes that are kept all together or not at
    /// all.
    ///
    /// The admin opens one for a save that writes more than one row: a
    /// parent and its inline children. A SQL source opens a database
    /// transaction. A source without one can stage the writes and apply
    /// them in [`AdminTransaction::commit`], as [`crate::Fixture`] does.
    /// **Do not return a pass-through that writes at once:** when a write
    /// fails, the admin tells the person that nothing was saved, and a
    /// pass-through makes that false.
    async fn begin(&self) -> Result<Box<dyn AdminTransaction + '_>, DataError>;
}

/// The writes of one unit of work, from [`AdminData::begin`].
///
/// Each write has the contract of the [`AdminData`] method with the same
/// name, the scope and the zero-rows answer included. Other requests see
/// nothing before [`AdminTransaction::commit`]. A transaction that is
/// dropped, or that [`AdminTransaction::rollback`] ends, keeps nothing.
#[async_trait]
pub trait AdminTransaction: Send {
    /// Writes a new row and returns its key. See [`AdminData::insert`].
    async fn insert(
        &mut self,
        model: &ModelDescriptor,
        values: &[(String, Value)],
    ) -> Result<PrimaryKey, DataError>;

    /// Writes over a row, guarded by the scope. See [`AdminData::update`].
    async fn update(
        &mut self,
        model: &ModelDescriptor,
        key: &PrimaryKey,
        values: &[(String, Value)],
        scope: Scope<'_>,
    ) -> Result<u64, DataError>;

    /// Removes a row, guarded by the scope. See [`AdminData::delete`].
    async fn delete(
        &mut self,
        model: &ModelDescriptor,
        key: &PrimaryKey,
        scope: Scope<'_>,
    ) -> Result<u64, DataError>;

    /// [`AdminTransaction::update`], and the row it read under its lock.
    /// See [`AdminData::update_locked`].
    async fn update_locked(
        &mut self,
        model: &ModelDescriptor,
        key: &PrimaryKey,
        values: &[(String, Value)],
        scope: Scope<'_>,
    ) -> Result<Locked, DataError> {
        Ok(Locked::new(
            self.update(model, key, values, scope).await?,
            None,
        ))
    }

    /// [`AdminTransaction::delete`], and the row it read under its lock.
    /// See [`AdminData::delete_locked`].
    async fn delete_locked(
        &mut self,
        model: &ModelDescriptor,
        key: &PrimaryKey,
        scope: Scope<'_>,
    ) -> Result<Locked, DataError> {
        Ok(Locked::new(self.delete(model, key, scope).await?, None))
    }

    /// Keeps every write. An error means that none is kept.
    async fn commit(self: Box<Self>) -> Result<(), DataError>;

    /// Discards every write.
    async fn rollback(self: Box<Self>) -> Result<(), DataError>;
}

/// A shared data source, which is how the admin holds one.
pub type SharedData = Arc<dyn AdminData>;
