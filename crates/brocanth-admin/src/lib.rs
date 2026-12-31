#![cfg_attr(feature = "runtime", doc = include_str!("../README.md"))]
//!
//! # Design notes
//!
//! A Django-admin-shaped backoffice for brocanth, configured through rsx.
//!
//! Four screens, which is what an admin is: a list with pagination, search and
//! sortable columns; a detail view; one form that creates and edits; and a
//! delete behind a confirmation. Forms come from the schema, with a widget per
//! column type and a foreign-key picker that shows a person's name rather than
//! their row id.
//!
//! Two things make it worth having rather than writing by hand.
//!
//! **Every screen is replaceable with your own rsx component.** That is the
//! point of the crate, so the seam was designed first and the shipped screens
//! are its first consumer: [`Views`] holds one [`View`] per screen and
//! `Views::default()` is the templates in `src/templates`. An override is a
//! closure around a component and nothing else, which means the extension
//! path is the path the defaults take.
//!
//! **It ships locked.** The admin has no authentication scheme — PLAN §8
//! forbids assuming one — so it takes a [`Policy`] the application supplies,
//! and the default is [`DenyAll`]. An admin mounted without a policy answers
//! 403 to its own index. Shipping open and asking people to remember to lock
//! it is a security incident waiting for someone's first deploy.
//!
//! **Rows go through the entity's policy.** The [`Policy`] above decides
//! which screens a person may open. Which *rows* those screens show and
//! change is `brocanth-policy`'s typed predicate, registered per model with
//! [`AdminConfig::resource`]: the list and its count filter in the query,
//! a record is read with a guarded select, a write is guarded by the
//! condition it was checked against, and a form accepts only the columns the
//! field mask allows. A model with no resource answers 403. See [`rows`].
//!
//! **A tab can come from another crate.** Four screens about a table is not
//! a whole backoffice: a queue has a dashboard and a kill button, a feature
//! flag has a switch, and neither is a row. [`Panel`](panel::Panel) is a tab
//! that renders its own body and is given this chrome for free. It lives in
//! the crate that owns the data, because this one keeps its dependencies few
//! and intends to keep them so.
//!
//! # Modularity
//!
//! Five dependencies: `brocanth`, `rsx`, `async-trait`, `thiserror`, and
//! `brocanth-policy`, whose own only dependency is `thiserror`. No SQL
//! driver, no ORM, no serde, no async runtime, no TOML. The admin takes an
//! [`AdminData`] the application supplies and never learns what is behind it;
//! PLAN §8.4 says the ORM is recommended and absent, and that applies to a
//! plugin as much as to the core. An application that does not name this crate
//! in `main` pays nothing for it, not even a template.
//!
//! # What was assumed, and what SeaORM cannot do
//!
//! The model layer is being written in parallel, so this crate depends on
//! neither it nor SeaORM: [`data::AdminData`] is the small trait it needs,
//! [`Fixture`] implements it in memory, and [`adapter`] is the one module to
//! fill in. Every assumption, and the four things SeaORM 2.0.4 does not report
//! that the admin wanted, are written down in [`adapter`].

#![forbid(unsafe_code)]
#![warn(missing_docs)]

#[cfg(feature = "runtime")]
mod assets;

#[cfg(feature = "runtime")]
pub mod actions;
#[cfg(feature = "runtime")]
pub mod adapter;
#[cfg(feature = "runtime")]
pub mod admin;
#[cfg(feature = "runtime")]
pub mod config;
#[cfg(feature = "runtime")]
pub mod data;
#[cfg(feature = "runtime")]
pub mod discovery;
#[cfg(feature = "runtime")]
pub mod fixture;
#[cfg(feature = "runtime")]
pub mod form;
#[cfg(feature = "runtime")]
pub mod inline;
#[cfg(feature = "runtime")]
pub mod journal;
#[cfg(feature = "runtime")]
pub mod late;
#[cfg(feature = "runtime")]
mod listing;
#[cfg(feature = "runtime")]
mod masked;
#[cfg(feature = "runtime")]
pub mod model;
#[cfg(feature = "runtime")]
pub mod paging;
#[cfg(feature = "runtime")]
pub mod panel;
#[cfg(feature = "plugin")]
#[cfg(feature = "runtime")]
pub mod plugin;
#[cfg(feature = "runtime")]
pub mod policy;
#[cfg(feature = "runtime")]
pub mod query;
#[cfg(feature = "runtime")]
pub mod rows;
#[cfg(feature = "runtime")]
pub mod rt;
#[cfg(feature = "runtime")]
pub mod view;

/// What `brocanth create` writes for `admin`, and why `admin-model` is listed
/// and not available.
///
/// Behind an off-by-default feature. The one program that reads it is the
/// CLI.
#[cfg(feature = "scaffold")]
pub mod scaffold;

/// The shipped screens as source, for `brocanth admin eject`.
///
/// Behind the same off-by-default feature as [`scaffold`]: it embeds the
/// template text, which no application needs at run time.
#[cfg(feature = "scaffold")]
pub mod eject;

/// The shipped screens.
///
/// Compiled into the binary by rsx at macro expansion: nothing is read from
/// disk at runtime, and an application that replaces every view still pays for
/// these, which is the one cost of shipping defaults at all.
#[cfg(feature = "runtime")]
mod templates {
    rsx::load_dir!("src/templates");
}

#[cfg(feature = "runtime")]
pub use admin::{Admin, AdminError, Response, Route};
#[cfg(feature = "runtime")]
pub use late::{Late, LateCells};

/// The one inline script of the admin layout that is not dp-swap's own
/// partial script. A Content-Security-Policy allows it by its hash:
/// `Csp::default().inline_script(brocanth_admin::INLINE_SCRIPT)`.
#[cfg(feature = "runtime")]
pub const INLINE_SCRIPT: &str = assets::SCRIPT;

/// The shipped stylesheet, which the layout inlines in a `<style>`.
///
/// Public for an ejected layout, which inlines it the same way. Its
/// content changes with every release; the custom properties listed in
/// `docs/admin-customization.md` are the stable part.
#[cfg(feature = "runtime")]
pub const STYLESHEET: &str = assets::STYLE;

/// dp-swap's mutating verbs, the layout's second script.
///
/// Re-exported from `brocanth_middleware::dp::SCRIPT` so an ejected layout
/// needs no dependency of its own on the middleware crate.
#[cfg(feature = "runtime")]
pub const MUTATE_SCRIPT: &str = brocanth_middleware::dp::SCRIPT;

/// dp-morph, the layout's third script: `dp-swap="morph"` and
/// `dp-swap-oob="morph"` in a panel keep focus and typed values.
///
/// Re-exported from `brocanth_middleware::dp::MORPH` for an ejected
/// layout, as [`MUTATE_SCRIPT`] is. The default Content-Security-Policy
/// allows it by hash.
#[cfg(feature = "runtime")]
pub const MORPH_SCRIPT: &str = brocanth_middleware::dp::MORPH;

/// dp-query, the layout's fourth script: a region with `dp-key` refetches
/// when a write answers with `DP-Invalidate`, and every request marks its
/// target `aria-busy`.
///
/// Re-exported from `brocanth_middleware::dp::QUERY` for an ejected
/// layout, as [`MORPH_SCRIPT`] is. The default Content-Security-Policy
/// allows it by hash.
#[cfg(feature = "runtime")]
pub const QUERY_SCRIPT: &str = brocanth_middleware::dp::QUERY;

/// dp-window, the layout's fifth script. The admin pages by number and
/// draws no window; it is here for its second block, dp-select, which
/// shows the list's select-all box and keeps it ticked, mixed or clear
/// (docs/tanstack.md T113–T116, T122).
///
/// Re-exported from `brocanth_middleware::dp::WINDOW` for an ejected
/// layout, as [`QUERY_SCRIPT`] is. The default Content-Security-Policy
/// allows it by hash.
#[cfg(feature = "runtime")]
pub const WINDOW_SCRIPT: &str = brocanth_middleware::dp::WINDOW;

/// The class strings the shipped screens are written in.
///
/// Public so an ejected screen compiles in the application with the same
/// vocabulary. **Stable:** the function names. **Not stable:** the class
/// strings they return, which follow the stylesheet.
///
/// Also the two helpers a panel writing its own markup needs: [`parts::escape`]
/// for text, and [`parts::encode`] for a query value.
#[cfg(feature = "runtime")]
pub mod parts {
    pub use crate::templates::parts::*;

    /// Percent-encodes a query value: everything outside the unreserved set
    /// of RFC 3986.
    pub use brocanth_pagination::query::encode;

    /// Escapes text for HTML: element content or a quoted attribute value.
    pub fn escape(text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        for c in text.chars() {
            match c {
                '&' => out.push_str("&amp;"),
                '<' => out.push_str("&lt;"),
                '>' => out.push_str("&gt;"),
                '"' => out.push_str("&quot;"),
                '\'' => out.push_str("&#39;"),
                c => out.push(c),
            }
        }
        out
    }
}
#[cfg(feature = "runtime")]
pub use config::{AdminConfig, ModelAdmin};
#[cfg(feature = "runtime")]
pub use data::{
    AdminData, AdminTransaction, Compare, DataError, Equals, FieldErrors, Filter, ListRequest,
    Locked, Scope, Search, SharedData,
};
#[cfg(feature = "runtime")]
pub use inline::Inline;
#[cfg(feature = "runtime")]
pub use rows::{AdminResource, RowAction, RowCheck};

/// Re-exported so an [`AdminResource`] and its policy name one crate.
#[cfg(feature = "runtime")]
pub use brocanth_policy as row_policy;
#[cfg(feature = "runtime")]
pub use discovery::{discover, Discovery, RegistryEntry};
#[cfg(feature = "runtime")]
pub use fixture::Fixture;
#[cfg(feature = "runtime")]
pub use form::{widget_for, Choice, Field, Form, Submission, SubmittedFile, Widget};
#[cfg(feature = "runtime")]
pub use model::{ColumnDescriptor, ColumnKind, ModelDescriptor, PrimaryKey, Relation, Row, Value};
#[cfg(feature = "runtime")]
pub use paging::Page;
#[cfg(feature = "plugin")]
#[cfg(feature = "runtime")]
pub use plugin::{AdminPlugin, AdminSetup};
#[cfg(feature = "runtime")]
pub use policy::{policy_fn, Action, DenyAll, Level, Policy, Principal};
#[cfg(feature = "runtime")]
pub use query::{Direction, Sort};

/// The shared form view the form screen draws: `View`, `FieldView` and
/// their attributes (docs/form-builder.md §5). Re-exported so an ejected
/// `form.rsx` names one crate, as [`table`] is.
#[cfg(feature = "runtime")]
pub use brocanth_forms as forms;
/// The headless table the list screen draws: `TableView` and its parts.
/// Re-exported so an ejected `list.rsx` names one crate (docs/tanstack.md
/// T7).
#[cfg(feature = "runtime")]
pub use brocanth_table as table;
#[cfg(feature = "runtime")]
pub use view::{View, Views};

/// Re-exported so a template file and an override need one dependency, and so
/// the rsx this crate was built against is the rsx an override compiles with.
#[cfg(feature = "runtime")]
pub use rsx;
