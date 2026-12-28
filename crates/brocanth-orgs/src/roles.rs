//! [`Level`] and the role list: a role is a name with a level.

/// What a role may do in the module (docs/orgs.md, O9). Ordered: an
/// `Owner` may do all an `Admin` may, and an `Admin` all a `Member` may.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "admin", derive(serde::Serialize, serde::Deserialize))]
pub enum Level {
    /// Sees the org and its members, and leaves.
    Member,
    /// Also invites, revokes an invitation, and changes or removes a
    /// member at this level or lower.
    Admin,
    /// Also makes, demotes and removes an owner.
    Owner,
}

impl Level {
    /// The word a page shows: `owner`, `admin`, `member`.
    pub fn as_str(self) -> &'static str {
        match self {
            Level::Member => "member",
            Level::Admin => "admin",
            Level::Owner => "owner",
        }
    }
}

/// The roles a project starts with. The first owner-level role is the
/// creator's.
pub const DEFAULT_ROLES: &[(&str, Level)] = &[
    ("owner", Level::Owner),
    ("admin", Level::Admin),
    ("member", Level::Member),
];

/// Checks a role list: at least one owner-level role, and each name 1 to
/// 32 lowercase letters, digits, `_` or `-`, once.
///
/// # Errors
/// A sentence with a `help:` line, for the first problem.
pub fn check_roles(roles: &[(&str, Level)]) -> Result<(), String> {
    if !roles.iter().any(|(_, level)| *level == Level::Owner) {
        return Err(
            "the role list has no owner-level role, so a new org would have no owner\n\
             help: add (\"owner\", Level::Owner) to ROLES"
                .to_string(),
        );
    }
    for (at, (name, _)) in roles.iter().enumerate() {
        let fits = (1..=32).contains(&name.len())
            && name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-');
        if !fits {
            return Err(format!(
                "the role {name:?} is not a role name\n\
                 help: use 1 to 32 lowercase letters, digits, `_` or `-`"
            ));
        }
        if roles[..at].iter().any(|(other, _)| other == name) {
            return Err(format!(
                "the role {name:?} is listed twice\nhelp: list each role once in ROLES"
            ));
        }
    }
    Ok(())
}

/// The level of `role` in `roles`; a name that is not listed is a
/// [`Level::Member`]: a role removed from the list grants no more than
/// that.
pub(crate) fn level_of(roles: &[(&str, Level)], role: &str) -> Level {
    roles
        .iter()
        .find(|(name, _)| *name == role)
        .map_or(Level::Member, |(_, level)| *level)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_roles_pass_and_a_list_with_no_owner_does_not() {
        assert_eq!(check_roles(DEFAULT_ROLES), Ok(()));
        let e = check_roles(&[("member", Level::Member)]).expect_err("no owner");
        assert!(e.contains("help:"), "{e}");
        assert!(check_roles(&[("owner", Level::Owner), ("Owner", Level::Admin)]).is_err());
        assert!(check_roles(&[("owner", Level::Owner), ("owner", Level::Admin)]).is_err());
        assert!(check_roles(&[("owner", Level::Owner), ("billing", Level::Member)]).is_ok());
    }

    #[test]
    fn a_role_that_is_not_listed_reads_as_a_member() {
        assert_eq!(level_of(DEFAULT_ROLES, "owner"), Level::Owner);
        assert_eq!(level_of(DEFAULT_ROLES, "gone"), Level::Member);
        assert!(Level::Owner > Level::Admin && Level::Admin > Level::Member);
    }
}
