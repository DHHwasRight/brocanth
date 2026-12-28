#![cfg_attr(feature = "runtime", doc = include_str!("../README.md"))]
//!
//! # Decisions
//!
//! The design is `docs/attachments.md` (A1 to A20). In short:
//!
//! - **Rows, not a column.** `brocanth_attachments` holds one row per
//!   attached file, keyed by the record's table, its key, the field name
//!   and a position. The model's own table does not change (A1).
//! - **A row references the files index.** A foreign key to
//!   `brocanth_files (store, address)`, so an attachment never names a file
//!   the index does not know (A2).
//! - **The record's policy.** A write consumes the record's
//!   [`Verified`](brocanth_policy::Verified) and re-applies its condition
//!   inside the transaction; a read checks the record under the read rule
//!   (A4).
//! - **The sweep purges.** A detach releases the file when no other row
//!   holds it, and `storage-sweep --apply` deletes it after `sweep_after`.
//!   The request never deletes bytes (A5, A6).
//! - **Two roles under row-level security.** The record is checked as the
//!   request ([`Attachments::as_request`]), then a `SET LOCAL ROLE` switch,
//!   and the rows are written as the files index's writer, in the same
//!   transaction (A16, A17).

#[cfg(feature = "scaffold")]
pub mod scaffold;

#[cfg(feature = "runtime")]
mod field;
#[cfg(feature = "runtime")]
pub mod lift;
#[cfg(feature = "runtime")]
mod plugin;
#[cfg(feature = "runtime")]
mod store;

#[cfg(feature = "runtime")]
pub use field::{Field, Kind, Many, One, DEFAULT_MAX};
#[cfg(feature = "runtime")]
pub use lift::CsrfLift;
#[cfg(feature = "runtime")]
pub use plugin::{AttachmentsConfig, AttachmentsPlugin};
#[cfg(feature = "runtime")]
pub use store::{AttachError, Attachment, Attachments, Source, Trusted, DROP, SCHEMA, TABLE};

/// The rule algebra a read takes its condition from, and the witness a
/// write consumes, so a page needs no dependency of its own.
#[cfg(feature = "runtime")]
pub use brocanth_policy as policy;

/// Text into HTML, for the five characters that matter in an element and an
/// attribute. For the generated pages, which write HTML by hand.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_covers_markup_and_quotes() {
        assert_eq!(
            escape("<a href=\"x\">'&"),
            "&lt;a href=&quot;x&quot;&gt;&#39;&amp;"
        );
    }
}
