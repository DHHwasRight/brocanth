//! [`Journal`]: what the store tells after each change it commits, and
//! [`Event`], the change it tells.
//!
//! The store calls the journal after the commit, so a change that rolled
//! back is never told. With the `audit` feature, a `brocanth_audit::Trail`
//! is a journal: each event is an entry of the change history, under the
//! org's row (docs/orgs.md, O24).

use crate::store::Org;

/// One change the store committed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    /// Who made it: the member's account, or the member of staff's name in
    /// the backoffice.
    pub actor: String,
    /// Whether a member of staff made it, in the backoffice.
    pub staff: bool,
    /// The org, as it is after the change (its old name for a delete).
    pub org: Org,
    /// What changed.
    pub change: Change,
}

/// What changed in an org.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// The org was made, and the actor is its owner.
    Created,
    /// The org has a new name. The slug stays (O20).
    Renamed {
        /// The name before.
        from: String,
        /// The name after.
        to: String,
    },
    /// The org, its members and its invitations were deleted, and the
    /// application's own rows went with them (O19).
    Deleted,
    /// The owner gave the org to another member, and became an admin
    /// (O21).
    Transferred {
        /// The account that was the owner.
        from: String,
        /// The account that is the owner now.
        to: String,
    },
    /// An invitation was sent.
    Invited {
        /// The address it went to.
        email: String,
        /// The role it gives.
        role: String,
    },
    /// A pending invitation was revoked.
    Revoked {
        /// The address it went to.
        email: String,
    },
    /// An account accepted an invitation and joined.
    Joined {
        /// The account.
        account: String,
        /// Its role.
        role: String,
    },
    /// A member's role changed.
    RoleChanged {
        /// The member's account.
        account: String,
        /// The role before.
        from: String,
        /// The role after.
        to: String,
    },
    /// A member was removed, or left (the account is the actor's).
    Removed {
        /// The member's account.
        account: String,
        /// Its role when it went.
        role: String,
    },
}

impl Event {
    /// One line that says what happened, for a log or a history label.
    pub fn describe(&self) -> String {
        match &self.change {
            Change::Created => format!("created {}", self.org.slug),
            Change::Renamed { from, to } => format!("renamed {from:?} to {to:?}"),
            Change::Deleted => format!("deleted {}", self.org.slug),
            Change::Transferred { from, to } => format!("ownership from {from} to {to}"),
            Change::Invited { email, role } => format!("invited {email} as {role}"),
            Change::Revoked { email } => format!("revoked the invitation of {email}"),
            Change::Joined { account, role } => format!("{account} joined as {role}"),
            Change::RoleChanged { account, from, to } => {
                format!("role of {account} from {from} to {to}")
            }
            Change::Removed { account, .. } if *account == self.actor => {
                format!("{account} left")
            }
            Change::Removed { account, .. } => format!("removed {account}"),
        }
    }
}

/// Hears every change the store commits. Set one with
/// [`OrgStore::with_journal`](crate::OrgStore::with_journal).
///
/// It must not wait: it runs on the request that made the change, after
/// the commit. A `brocanth_audit::Trail` (feature `audit`) only queues.
pub trait Journal: Send + Sync + 'static {
    /// Records one committed change.
    fn record(&self, event: &Event);
}

#[cfg(feature = "audit")]
mod audit {
    use brocanth_audit::{Entry, Field, Kind, Trail};

    use super::{Change, Event, Journal};

    impl Event {
        /// The change-history entry of this event: the table
        /// `brocanth_orgs`, the org's id as the row, so the history of one
        /// org is one query; `orgs` or `backoffice` as the source.
        pub fn entry(&self) -> Entry {
            let field = |name: &str, before: Option<&str>, after: Option<&str>| Field {
                name: name.to_string(),
                before: before.map(str::to_string),
                after: after.map(str::to_string),
            };
            let (kind, fields) = match &self.change {
                Change::Created => (
                    Kind::Created,
                    vec![
                        field("slug", None, Some(&self.org.slug)),
                        field("name", None, Some(&self.org.name)),
                    ],
                ),
                Change::Deleted => (
                    Kind::Deleted,
                    vec![
                        field("slug", Some(&self.org.slug), None),
                        field("name", Some(&self.org.name), None),
                    ],
                ),
                Change::Renamed { from, to } => {
                    (Kind::Updated, vec![field("name", Some(from), Some(to))])
                }
                Change::Transferred { from, to } => {
                    (Kind::Updated, vec![field("owner", Some(from), Some(to))])
                }
                Change::Invited { email, role } => (
                    Kind::Updated,
                    vec![field(&format!("invitation {email}"), None, Some(role))],
                ),
                Change::Revoked { email } => (
                    Kind::Updated,
                    vec![field(&format!("invitation {email}"), Some("pending"), None)],
                ),
                Change::Joined { account, role } => (
                    Kind::Updated,
                    vec![field(&format!("member {account}"), None, Some(role))],
                ),
                Change::RoleChanged { account, from, to } => (
                    Kind::Updated,
                    vec![field(&format!("member {account}"), Some(from), Some(to))],
                ),
                Change::Removed { account, role } => (
                    Kind::Updated,
                    vec![field(&format!("member {account}"), Some(role), None)],
                ),
            };
            Entry {
                id: 0,
                at: 0,
                actor: Some(self.actor.clone()),
                source: if self.staff { "backoffice" } else { "orgs" }.to_string(),
                table: "brocanth_orgs".to_string(),
                row: self.org.id.to_string(),
                label: format!("{}: {}", self.org.name, self.describe()),
                kind,
                fields,
            }
        }
    }

    /// Each event is an entry of the change history.
    impl Journal for Trail {
        fn record(&self, event: &Event) {
            Trail::record(self, event.entry());
        }
    }
}
