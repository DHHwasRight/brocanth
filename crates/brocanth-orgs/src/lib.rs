#![cfg_attr(feature = "runtime", doc = include_str!("../README.md"))]
//!
//! # Decisions
//!
//! The design, with its reasons, is `docs/orgs.md` (O1 to O24). The ones
//! this crate holds:
//!
//! - **The acting member is a value.** [`OrgStore::invite`],
//!   [`OrgStore::change_role`] and [`OrgStore::remove`] take the
//!   [`Member`] that acts, and read its org from it. A form names the
//!   other account, never the org, so a forged form reaches no other org.
//! - **The level decides, the name is the project's.** A role is a name
//!   with a [`Level`]. The store compares levels; the application reads the
//!   name. A role that is no longer listed reads as [`Level::Member`].
//! - **An org keeps an owner.** A change that leaves no owner-level member
//!   is [`OrgError::LastOwner`]. Each change to the members runs in one
//!   transaction that locks the org's row first, and reads the acting
//!   member's role again under that lock.
//! - **An invitation keeps a digest.** The token is 32 bytes from the OS;
//!   the row keeps its SHA-256. Accepting needs the token and the invited
//!   address.
//! - **The account is text.** Whatever `brocanth-auth` uses as an id is
//!   stored as its text, as `brocanth-notifications` does.
//! - **A delete takes the application's rows with it.** A [`DeleteHook`]
//!   runs in the delete's transaction; its error rolls the delete back.
//! - **Each committed change is told.** A [`Journal`] hears it after the
//!   commit; with `audit`, a `brocanth_audit::Trail` is one.
//! - **Staff act through the backoffice, not as members.** The
//!   `*_by_staff` methods skip the level check, which the tab's RBAC made,
//!   and keep the last-owner guard.

#[cfg(feature = "scaffold")]
pub mod scaffold;

#[cfg(feature = "admin")]
pub mod admin;
#[cfg(feature = "runtime")]
mod journal;
#[cfg(feature = "runtime")]
mod plugin;
#[cfg(feature = "runtime")]
mod roles;
#[cfg(feature = "runtime")]
mod store;

#[cfg(feature = "runtime")]
pub use journal::{Change, Event, Journal};
#[cfg(feature = "runtime")]
pub use plugin::{OrgsConfig, OrgsPlugin};
#[cfg(feature = "runtime")]
pub use roles::{check_roles, Level, DEFAULT_ROLES};
#[cfg(feature = "runtime")]
pub use store::{
    DeleteHook, HookFuture, Invitation, InvitationView, Issued, Member, MemberRow, Org, OrgError,
    OrgStore, OrgSummary, SCHEMA, TABLES,
};

/// The database layer a [`DeleteHook`] writes through: its transaction
/// type, and `sqlx`.
#[cfg(feature = "runtime")]
pub use brocanth_db as db;

/// The rule algebra a list takes a condition from, so a page writes a rule
/// without a dependency of its own.
#[cfg(feature = "runtime")]
pub use brocanth_policy as policy;

/// The slug an org's name makes: lowercase ASCII letters and digits, a
/// single `-` between words, at most 40 characters. `None` when nothing
/// is left, or less than two characters: the store then refuses the name.
pub fn slugify(name: &str) -> Option<String> {
    let mut out = String::new();
    for c in name.chars() {
        let c = c.to_ascii_lowercase();
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            out.push(c);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    out.truncate(40);
    let out = out.trim_end_matches('-').to_string();
    (out.len() >= 2).then_some(out)
}

/// Whether `slug` is one [`slugify`] could have made: what a path segment
/// must be before the store looks it up.
pub fn is_slug(slug: &str) -> bool {
    (2..=48).contains(&slug.len())
        && slug
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !slug.starts_with('-')
        && !slug.ends_with('-')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_makes_a_lowercase_slug_with_single_dashes() {
        assert_eq!(slugify("Acme Inc.").as_deref(), Some("acme-inc"));
        assert_eq!(slugify("  Été -- 2026 ").as_deref(), Some("t-2026"));
        assert_eq!(slugify("ÉÉ"), None);
        assert_eq!(slugify("a"), None);
        assert_eq!(slugify(&"x".repeat(60)).map(|s| s.len()), Some(40));
        assert_eq!(slugify("ab-").as_deref(), Some("ab"));
    }

    #[test]
    fn a_path_segment_is_a_slug_or_nothing() {
        assert!(is_slug("acme-inc"));
        assert!(is_slug("acme-inc-2"));
        for bad in [
            "", "a", "-acme", "acme-", "Acme", "acme inc", "acme/inc", "é",
        ] {
            assert!(!is_slug(bad), "{bad}");
        }
    }
}
