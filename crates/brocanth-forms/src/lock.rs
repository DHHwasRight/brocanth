//! The lock: which fields a form draws read-only, and the values it reads
//! for them (FB10, FB32, `docs/form-builder.md` §4.10).
//!
//! ```ignore
//! let mask = policy.writable(&subject);               // FieldMask<PostColumn>
//! let lock = Lock::new(&mask, &PostForm::from_model(&post))
//!     .readable(&policy.readable(&subject));
//! let form = PostForm::edit_in(ctx, &PostForm::from_model(&post)).lock(&lock); // GET
//! match ctx.form_locked::<PostForm>(&lock)? { .. }                          // POST
//! ```
//!
//! **The lock is not the enforcement.** It hides a control. The write
//! still checks the mask against the columns it changes
//! (`mask.check(tracked.changed())`), with the `Verified` witness the
//! handler holds. A form that forgot to lock a field shows a control that
//! fails on save; it never writes a column the policy refuses.

use std::fmt;
use std::marker::PhantomData;

use brocanth_policy::{Column, FieldMask};
use zod::Value;

use crate::typed::Form;

/// The fields of a `T` form that the subject may not change, and the
/// current value they show and read as.
///
/// A locked field is drawn as an `<output>` with no name, so it posts
/// nothing. [`read_locked`](crate::read_locked) takes it from the current
/// value, and a model form's `apply` does not write it. A field the
/// subject may not read ([`Lock::readable`]) is locked too, and not drawn
/// at all.
pub struct Lock<T: Form> {
    locked: Vec<&'static str>,
    withheld: Vec<&'static str>,
    current: Value,
    kind: PhantomData<fn() -> T>,
}

impl<T: Form> Clone for Lock<T> {
    fn clone(&self) -> Self {
        Lock {
            locked: self.locked.clone(),
            withheld: self.withheld.clone(),
            current: self.current.clone(),
            kind: PhantomData,
        }
    }
}

impl<T: Form> fmt::Debug for Lock<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Lock")
            .field("form", &std::any::type_name::<T>())
            .field("locked", &self.locked)
            .field("withheld", &self.withheld)
            .finish()
    }
}

impl<T: Form> Lock<T> {
    /// Lock each field whose column the write mask refuses:
    /// `policy.writable(&subject)` for an update,
    /// `policy.writable_on_create(&subject)` for a create. The page passes
    /// the mask, not the policy, so it says which one.
    ///
    /// A field matches a column by its name in the struct, which is the
    /// column's name in a model form (`Column::name`, the names
    /// `Tracked::changed()` gives).
    ///
    /// # Panics
    ///
    /// When a field names no column of the mask's entity: the form and the
    /// mask are about different tables.
    pub fn new<C: Column>(mask: &FieldMask<C>, current: &T) -> Self {
        Self::from_fn(|column| mask.permits(column_of::<T, C>(column)), current)
    }

    /// Lock each field for which `writable` says no. `writable` gets the
    /// field's name in the struct (a model form's column).
    pub fn from_fn(writable: impl Fn(&str) -> bool, current: &T) -> Self {
        Lock {
            locked: T::hints()
                .iter()
                .filter(|h| !writable(h.column))
                .map(|h| h.field)
                .collect(),
            withheld: Vec::new(),
            current: current.give(),
            kind: PhantomData,
        }
    }

    /// No field locked: every field is drawn and read as usual.
    pub fn none() -> Self {
        Lock {
            locked: Vec::new(),
            withheld: Vec::new(),
            current: Value::Null,
            kind: PhantomData,
        }
    }

    /// Withhold each field whose column the read mask refuses
    /// (`policy.readable(&subject)`, T126): it is locked and not drawn at
    /// all, so its value never reaches the page. A field the subject may
    /// not read is never written by the form either: an empty control
    /// would write an empty value over the one the subject cannot see.
    ///
    /// # Panics
    ///
    /// As [`Lock::new`].
    #[must_use]
    pub fn readable<C: Column>(mut self, mask: &FieldMask<C>) -> Self {
        for hint in T::hints() {
            if mask.permits(column_of::<T, C>(hint.column)) {
                continue;
            }
            if !self.locked.contains(&hint.field) {
                self.locked.push(hint.field);
            }
            self.withheld.push(hint.field);
        }
        self
    }

    /// Whether the field with this wire name is locked.
    pub fn locks(&self, field: &str) -> bool {
        self.locked.contains(&field)
    }

    /// Whether the field with this wire name is withheld: locked and not
    /// drawn.
    pub fn withholds(&self, field: &str) -> bool {
        self.withheld.contains(&field)
    }

    /// The wire names of the locked fields.
    pub fn locked(&self) -> &[&'static str] {
        &self.locked
    }

    /// The current value, as `T::give()` wrote it.
    pub fn current(&self) -> &Value {
        &self.current
    }
}

/// The column of `C` called `name`.
fn column_of<T, C: Column>(name: &str) -> C {
    C::ALL
        .iter()
        .copied()
        .find(|c| c.name() == name)
        .unwrap_or_else(|| {
            let names: Vec<&str> = C::ALL.iter().map(Column::name).collect();
            panic!(
                "`{}` has a field `{name}`, and the mask's columns are {}\n\
                 help: lock a form with the mask of the entity its fields are columns of",
                std::any::type_name::<T>(),
                names.join(", ")
            )
        })
}
