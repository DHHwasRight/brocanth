//! The read mask, at the one door every read goes through.
//!
//! [`Policy::readable`](brocanth_policy::Policy::readable) says which
//! columns a subject may read. The screens leave a refused column out of
//! what they draw and out of what they let a person sort, filter or search
//! by (docs/tanstack.md T128). This module is the second line: the source a
//! request reads through ([`crate::Admin`]'s `source`) is wrapped, so that
//!
//! - each row a read returns loses the refused columns before any screen,
//!   label function or page sees it;
//! - a count or a list that searches, filters or sorts by a refused column
//!   is an error, not an answer. A count by a column is an oracle on its
//!   values, so no screen may build one; reaching this error is a bug in
//!   the screen, and it fails loudly (T129).
//!
//! The writes pass through: they set only columns the write mask permits.
//! The row a locked write read loses the refused columns too, so the
//! journal hears a write as its author may read it, in one process or over
//! the backoffice wire alike (T129).

use async_trait::async_trait;

use crate::data::{
    AdminData, AdminTransaction, DataError, ListRequest, Locked, Scope, Search, SharedData,
};
use crate::discovery::RegistryEntry;
use crate::model::{ModelDescriptor, PrimaryKey, Row, Value};
use crate::query::Sort;
use crate::rows::Unreadable;

/// The columns one request may not read, per model key.
pub(crate) type Hidden = Vec<(String, Unreadable)>;

/// A source whose reads lose the columns of [`Hidden`].
struct Masked {
    inner: SharedData,
    hidden: Hidden,
}

/// A transaction of a [`Masked`] source.
struct MaskedTx<'a> {
    inner: Box<dyn AdminTransaction + 'a>,
    hidden: &'a Hidden,
}

/// The columns of `model` in `hidden`.
fn of<'h>(hidden: &'h Hidden, model: &ModelDescriptor) -> Option<&'h Unreadable> {
    hidden
        .iter()
        .find(|(key, _)| *key == model.key)
        .map(|(_, columns)| columns)
}

/// The locked row without the columns of `model` in `hidden`.
fn locked(hidden: &Hidden, model: &ModelDescriptor, mut done: Locked) -> Locked {
    if let Some(row) = &mut done.before {
        if let Some(columns) = of(hidden, model) {
            row.retain(|name| !columns.hides(name));
        }
    }
    done
}

/// `inner`, behind the read mask of one request. `inner` itself when the
/// mask hides nothing.
pub(crate) fn wrap(inner: SharedData, hidden: Hidden) -> SharedData {
    if hidden.iter().all(|(_, columns)| columns.is_empty()) {
        return inner;
    }
    std::sync::Arc::new(Masked { inner, hidden })
}

impl Masked {
    fn of(&self, model: &ModelDescriptor) -> Option<&Unreadable> {
        of(&self.hidden, model)
    }

    fn strip(&self, model: &ModelDescriptor, row: &mut Row) {
        if let Some(hidden) = self.of(model) {
            row.retain(|name| !hidden.hides(name));
        }
    }

    /// Refuses a read that names a hidden column.
    fn refuse(
        &self,
        model: &ModelDescriptor,
        search: Search<'_>,
        sort: Option<&Sort>,
        column: Option<&str>,
    ) -> Result<(), DataError> {
        let Some(hidden) = self.of(model) else {
            return Ok(());
        };
        let named = search
            .columns
            .iter()
            .map(String::as_str)
            .filter(|_| !search.has_no_term())
            .chain(search.filters.iter().map(|f| f.column.as_str()))
            .chain(sort.map(|s| s.column.as_str()))
            .chain(column)
            .find(|name| hidden.hides(name));
        match named {
            None => Ok(()),
            Some(name) => Err(DataError::backend(format!(
                "a read of `{}` names `{name}`, a column the read mask hides from this \
                 person\nhelp: build the screen's columns, sorts, filters and search from \
                 the masked model, as the admin's own screens do",
                model.key
            ))),
        }
    }
}

#[async_trait]
impl AdminData for Masked {
    fn check(&self) -> Result<(), DataError> {
        self.inner.check()
    }

    fn registry(&self) -> Vec<RegistryEntry> {
        self.inner.registry()
    }

    async fn count(
        &self,
        model: &ModelDescriptor,
        search: Search<'_>,
        scope: Scope<'_>,
    ) -> Result<usize, DataError> {
        self.refuse(model, search, None, None)?;
        self.inner.count(model, search, scope).await
    }

    async fn list(&self, request: ListRequest<'_>) -> Result<Vec<Row>, DataError> {
        self.refuse(
            request.model,
            request.search,
            request.sort,
            request.filter.map(|f| f.column),
        )?;
        let mut rows = self.inner.list(request).await?;
        for row in &mut rows {
            self.strip(request.model, row);
        }
        Ok(rows)
    }

    async fn fetch(
        &self,
        model: &ModelDescriptor,
        key: &PrimaryKey,
        scope: Scope<'_>,
    ) -> Result<Option<Row>, DataError> {
        let mut row = self.inner.fetch(model, key, scope).await?;
        if let Some(row) = &mut row {
            self.strip(model, row);
        }
        Ok(row)
    }

    async fn fetch_many(
        &self,
        model: &ModelDescriptor,
        column: &str,
        keys: &[String],
        scope: Scope<'_>,
    ) -> Result<Vec<Row>, DataError> {
        self.refuse(model, Search::new("", &[]), None, Some(column))?;
        let mut rows = self.inner.fetch_many(model, column, keys, scope).await?;
        for row in &mut rows {
            self.strip(model, row);
        }
        Ok(rows)
    }

    async fn insert(
        &self,
        model: &ModelDescriptor,
        values: &[(String, Value)],
    ) -> Result<PrimaryKey, DataError> {
        self.inner.insert(model, values).await
    }

    async fn update(
        &self,
        model: &ModelDescriptor,
        key: &PrimaryKey,
        values: &[(String, Value)],
        scope: Scope<'_>,
    ) -> Result<u64, DataError> {
        self.inner.update(model, key, values, scope).await
    }

    async fn delete(
        &self,
        model: &ModelDescriptor,
        key: &PrimaryKey,
        scope: Scope<'_>,
    ) -> Result<u64, DataError> {
        self.inner.delete(model, key, scope).await
    }

    async fn update_locked(
        &self,
        model: &ModelDescriptor,
        key: &PrimaryKey,
        values: &[(String, Value)],
        scope: Scope<'_>,
    ) -> Result<Locked, DataError> {
        let done = self.inner.update_locked(model, key, values, scope).await?;
        Ok(locked(&self.hidden, model, done))
    }

    async fn delete_locked(
        &self,
        model: &ModelDescriptor,
        key: &PrimaryKey,
        scope: Scope<'_>,
    ) -> Result<Locked, DataError> {
        let done = self.inner.delete_locked(model, key, scope).await?;
        Ok(locked(&self.hidden, model, done))
    }

    async fn begin(&self) -> Result<Box<dyn AdminTransaction + '_>, DataError> {
        Ok(Box::new(MaskedTx {
            inner: self.inner.begin().await?,
            hidden: &self.hidden,
        }))
    }
}

#[async_trait]
impl AdminTransaction for MaskedTx<'_> {
    async fn insert(
        &mut self,
        model: &ModelDescriptor,
        values: &[(String, Value)],
    ) -> Result<PrimaryKey, DataError> {
        self.inner.insert(model, values).await
    }

    async fn update(
        &mut self,
        model: &ModelDescriptor,
        key: &PrimaryKey,
        values: &[(String, Value)],
        scope: Scope<'_>,
    ) -> Result<u64, DataError> {
        self.inner.update(model, key, values, scope).await
    }

    async fn delete(
        &mut self,
        model: &ModelDescriptor,
        key: &PrimaryKey,
        scope: Scope<'_>,
    ) -> Result<u64, DataError> {
        self.inner.delete(model, key, scope).await
    }

    async fn update_locked(
        &mut self,
        model: &ModelDescriptor,
        key: &PrimaryKey,
        values: &[(String, Value)],
        scope: Scope<'_>,
    ) -> Result<Locked, DataError> {
        let done = self.inner.update_locked(model, key, values, scope).await?;
        Ok(locked(self.hidden, model, done))
    }

    async fn delete_locked(
        &mut self,
        model: &ModelDescriptor,
        key: &PrimaryKey,
        scope: Scope<'_>,
    ) -> Result<Locked, DataError> {
        let done = self.inner.delete_locked(model, key, scope).await?;
        Ok(locked(self.hidden, model, done))
    }

    async fn commit(self: Box<Self>) -> Result<(), DataError> {
        self.inner.commit().await
    }

    async fn rollback(self: Box<Self>) -> Result<(), DataError> {
        self.inner.rollback().await
    }
}
