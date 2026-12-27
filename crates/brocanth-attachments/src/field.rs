//! [`One`] and [`Many`]: a file field, declared as a constant beside the
//! model it belongs to (`docs/attachments.md` A3).
//!
//! ```
//! use brocanth_attachments::{Many, One};
//! # use brocanth_attachments::policy::{Column, Entity, Ident};
//! # #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)] pub enum PostColumn { Id }
//! # impl Column for PostColumn {
//! #     const ALL: &'static [Self] = &[PostColumn::Id];
//! #     fn name(&self) -> &'static str { "id" }
//! # }
//! # pub struct Post;
//! # impl Entity for Post {
//! #     type Column = PostColumn;
//! #     const TABLE: Ident = Ident::must("posts");
//! #     const PRIMARY_KEY: PostColumn = PostColumn::Id;
//! # }
//! pub const COVER: One<Post> = One::new("cover").variants(&["card", "thumb"]);
//! pub const PHOTOS: Many<Post> = Many::new("photos").max(10);
//! ```

use std::marker::PhantomData;

use brocanth_policy::Entity;

/// The most files a [`Many`] holds when nothing says otherwise.
pub const DEFAULT_MAX: u32 = 20;

/// One file or a list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// One file: an attach replaces it.
    One,
    /// An ordered list, at most this many.
    Many(u32),
}

/// What every field says: its name, its store, its presets and its kind.
/// [`One`] and [`Many`] implement it; the store reads it.
pub trait Field<E: Entity> {
    /// The field name, unique per model: `avatar`, `photos`.
    fn name(&self) -> &'static str;
    /// The store its uploads go to: `default`, or a named store.
    fn store(&self) -> &'static str;
    /// The image presets the field shows its files in (A9).
    fn variants(&self) -> &'static [&'static str];
    /// One file or a list.
    fn kind(&self) -> Kind;
    /// Whether `preset` is one the field lists.
    fn has_variant(&self, preset: &str) -> bool {
        self.variants().contains(&preset)
    }
}

/// One file per record: an avatar, a cover. An attach replaces the file
/// the record held, in the same transaction (A7).
pub struct One<E> {
    name: &'static str,
    store: &'static str,
    variants: &'static [&'static str],
    entity: PhantomData<fn() -> E>,
}

/// An ordered list of files per record: photos, documents. An attach
/// appends; at most [`Many::max`] files (A7).
pub struct Many<E> {
    name: &'static str,
    store: &'static str,
    variants: &'static [&'static str],
    max: u32,
    entity: PhantomData<fn() -> E>,
}

impl<E> One<E> {
    /// The field `name`, in the default store, with no preset.
    pub const fn new(name: &'static str) -> Self {
        One {
            name,
            store: "default",
            variants: &[],
            entity: PhantomData,
        }
    }

    /// Its uploads go to the named store `store`.
    pub const fn store(mut self, store: &'static str) -> Self {
        self.store = store;
        self
    }

    /// The image presets the field shows its file in.
    pub const fn variants(mut self, presets: &'static [&'static str]) -> Self {
        self.variants = presets;
        self
    }
}

impl<E> Many<E> {
    /// The field `name`, in the default store, with no preset, at most
    /// [`DEFAULT_MAX`] files.
    pub const fn new(name: &'static str) -> Self {
        Many {
            name,
            store: "default",
            variants: &[],
            max: DEFAULT_MAX,
            entity: PhantomData,
        }
    }

    /// Its uploads go to the named store `store`.
    pub const fn store(mut self, store: &'static str) -> Self {
        self.store = store;
        self
    }

    /// The image presets the field shows its files in.
    pub const fn variants(mut self, presets: &'static [&'static str]) -> Self {
        self.variants = presets;
        self
    }

    /// At most `max` files per record; one more is refused. At least 1.
    pub const fn max(mut self, max: u32) -> Self {
        self.max = if max == 0 { 1 } else { max };
        self
    }
}

impl<E: Entity> Field<E> for One<E> {
    fn name(&self) -> &'static str {
        self.name
    }
    fn store(&self) -> &'static str {
        self.store
    }
    fn variants(&self) -> &'static [&'static str] {
        self.variants
    }
    fn kind(&self) -> Kind {
        Kind::One
    }
}

impl<E: Entity> Field<E> for Many<E> {
    fn name(&self) -> &'static str {
        self.name
    }
    fn store(&self) -> &'static str {
        self.store
    }
    fn variants(&self) -> &'static [&'static str] {
        self.variants
    }
    fn kind(&self) -> Kind {
        Kind::Many(self.max)
    }
}

impl<E> std::fmt::Debug for One<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("One")
            .field("name", &self.name)
            .field("store", &self.store)
            .finish()
    }
}

impl<E> std::fmt::Debug for Many<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Many")
            .field("name", &self.name)
            .field("store", &self.store)
            .field("max", &self.max)
            .finish()
    }
}
