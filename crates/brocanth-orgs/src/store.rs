//! [`OrgStore`]: the three tables, and every change to an org's members.
//!
//! Plain SQL through the pool the `db` module opened. Every value is a
//! bound parameter. Each call runs in one transaction; a store made with
//! [`OrgStore::as_identity`] assumes that identity first (`SET LOCAL
//! ROLE`, the `brocanth.*` settings), so a row-level security policy on
//! the tables checks the role one floor down.

use std::sync::Arc;

use brocanth_db::sqlx::postgres::{PgArguments, PgRow};
use brocanth_db::sqlx::query::QueryAs;
use brocanth_db::sqlx::{self, AssertSqlSafe, FromRow, Postgres, Row as _};
use brocanth_db::{Db, DbError, DbIdentity, Tx};
use brocanth_policy::{Condition, Value};
use sha2::Digest as _;

use crate::roles::{level_of, Level, DEFAULT_ROLES};
use crate::{is_slug, slugify};

/// The tables, in the order [`SCHEMA`] creates them.
pub const TABLES: &[&str] = &[
    "brocanth_orgs",
    "brocanth_org_members",
    "brocanth_org_invitations",
];

/// The tables and their indexes, idempotent. Run by the plugin's first
/// readiness check with `migrate`, or put it in a migration.
pub const SCHEMA: &str = "\
CREATE TABLE IF NOT EXISTS brocanth_orgs (
    id          bigserial   PRIMARY KEY,
    slug        text        NOT NULL UNIQUE,
    name        text        NOT NULL,
    created_at  timestamptz NOT NULL DEFAULT now()
);
CREATE TABLE IF NOT EXISTS brocanth_org_members (
    id          bigserial   PRIMARY KEY,
    org_id      bigint      NOT NULL REFERENCES brocanth_orgs (id) ON DELETE CASCADE,
    account     text        NOT NULL,
    role        text        NOT NULL,
    created_at  timestamptz NOT NULL DEFAULT now(),
    UNIQUE (org_id, account)
);
CREATE INDEX IF NOT EXISTS brocanth_org_members_account
    ON brocanth_org_members (account);
CREATE TABLE IF NOT EXISTS brocanth_org_invitations (
    id          bigserial   PRIMARY KEY,
    org_id      bigint      NOT NULL REFERENCES brocanth_orgs (id) ON DELETE CASCADE,
    email       text        NOT NULL,
    role        text        NOT NULL,
    digest      bytea       NOT NULL UNIQUE,
    invited_by  text        NOT NULL,
    created_at  timestamptz NOT NULL DEFAULT now(),
    expires_at  timestamptz NOT NULL,
    accepted_at timestamptz,
    accepted_by text,
    revoked_at  timestamptz
);
CREATE INDEX IF NOT EXISTS brocanth_org_invitations_org
    ON brocanth_org_invitations (org_id, id DESC)";

/// Why a change to an org was refused, or a read failed.
#[derive(Debug, thiserror::Error)]
pub enum OrgError {
    /// The org's name makes no slug.
    #[error("the name {0:?} has fewer than two letters or digits\nhelp: give the org a name with at least two letters or digits")]
    BadName(String),
    /// The role is not in the project's list.
    #[error("{0:?} is not a role of this application\nhelp: pick one of the roles in ROLES, in src/plugins/orgs/mod.rs")]
    UnknownRole(String),
    /// The address is not one a mail can go to.
    #[error("{0:?} is not an email address\nhelp: type the address the invitation goes to, such as ada@example.com")]
    BadAddress(String),
    /// The acting member's level does not allow the change.
    #[error("{0}\nhelp: ask an owner of the organization")]
    Forbidden(&'static str),
    /// No member of the org has that account.
    #[error("that account is not a member of this organization\nhelp: reload the members page")]
    NotFound,
    /// The change would leave the org with no owner.
    #[error("the organization would have no owner\nhelp: make another member owner first")]
    LastOwner,
    /// A pending invitation to that address exists in the org.
    #[error("an invitation to that address is waiting already\nhelp: revoke it on the organization page to send a new one")]
    AlreadyInvited,
    /// The account is a member of the org already.
    #[error("this account is a member of the organization already\nhelp: open the organization from your list")]
    AlreadyMember,
    /// The token is unknown, spent, revoked or expired: one answer for all.
    #[error("this invitation is not valid any more\nhelp: ask the organization for a new one")]
    InvitationInvalid,
    /// The signed-in account's address is not the invited one.
    #[error("this invitation is for another address\nhelp: sign in with the address the invitation was sent to")]
    WrongAddress,
    /// The role list has no owner-level role.
    #[error("{0}")]
    Misconfigured(String),
    /// The database refused the statement.
    #[error("[orgs] {0}")]
    Database(#[from] sqlx::Error),
    /// The transaction did not begin, take the identity or commit.
    #[error("[orgs] {0}")]
    Transaction(#[from] DbError),
}

/// An organization.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Org {
    /// Its id: what an org-owned row stores in `org_id`.
    pub id: i64,
    /// Its name in a URL. It does not change.
    pub slug: String,
    /// The name people read.
    pub name: String,
}

/// One account in one org, as the extractor answers it: who acts, where,
/// and with what role.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    /// The org.
    pub org: Org,
    /// The account, as text.
    pub account: String,
    /// The role's name.
    pub role: String,
    /// The role's level.
    pub level: Level,
}

impl Member {
    /// Whether this member invites, revokes, and changes or removes the
    /// members at its level or lower.
    pub fn manages(&self) -> bool {
        self.level >= Level::Admin
    }
}

/// One line of an org's member list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemberRow {
    /// The account, as text.
    pub account: String,
    /// The role's name.
    pub role: String,
    /// The role's level.
    pub level: Level,
    /// When it joined, in seconds since 1970-01-01 UTC.
    pub joined_at: i64,
}

/// A pending invitation, as the org page lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Invitation {
    /// Its id: what a revoke form sends.
    pub id: i64,
    /// The address it went to, in lowercase.
    pub email: String,
    /// The role it gives.
    pub role: String,
    /// The account that sent it.
    pub invited_by: String,
    /// When it ends, in seconds since 1970-01-01 UTC.
    pub expires_at: i64,
}

/// A pending invitation, as its link's page shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvitationView {
    /// The org it opens.
    pub org: Org,
    /// The address it went to, in lowercase.
    pub email: String,
    /// The role it gives.
    pub role: String,
}

/// A new invitation: the token, once, for the link in the mail.
#[derive(Clone, PartialEq, Eq)]
pub struct Issued {
    /// The row's id.
    pub id: i64,
    /// The token, 64 hex digits. The store keeps only its SHA-256: put it
    /// in the mail, and nowhere else.
    pub token: String,
    /// The address, in lowercase.
    pub email: String,
}

impl std::fmt::Debug for Issued {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Issued")
            .field("id", &self.id)
            .field("token", &"<redacted>")
            .field("email", &self.email)
            .finish()
    }
}

/// The orgs of every account. Cheap to clone: it holds the pool, the
/// settings and a pointer to the role list.
#[derive(Clone, Debug)]
pub struct OrgStore {
    db: Db,
    config: Arc<crate::OrgsConfig>,
    roles: &'static [(&'static str, Level)],
    /// Who each statement runs as: `None` is the login role.
    identity: Option<Arc<DbIdentity>>,
}

impl OrgStore {
    /// A store over `db`, with the default settings and roles. Creates
    /// nothing: see [`OrgStore::migrate`].
    pub fn new(db: Db) -> Self {
        Self::configured(db, crate::OrgsConfig::default())
    }

    /// A store over `db` with these settings, as the plugin builds it.
    pub fn configured(db: Db, config: crate::OrgsConfig) -> Self {
        Self {
            db,
            config: Arc::new(config),
            roles: DEFAULT_ROLES,
            identity: None,
        }
    }

    /// This store with the project's roles. Cheap: a pointer. Check the
    /// list once with [`crate::check_roles`].
    #[must_use]
    pub fn with_roles(&self, roles: &'static [(&'static str, Level)]) -> Self {
        Self {
            roles,
            ..self.clone()
        }
    }

    /// This store, with every statement run as `identity`. The generated
    /// project runs it as the `orgs` role under row-level security.
    #[must_use]
    pub fn as_identity(&self, identity: DbIdentity) -> Self {
        Self {
            identity: Some(Arc::new(identity)),
            ..self.clone()
        }
    }

    /// The settings: `invitation_days`.
    pub fn config(&self) -> &crate::OrgsConfig {
        &self.config
    }

    /// The role list, in the order a page offers it.
    pub fn roles(&self) -> &'static [(&'static str, Level)] {
        self.roles
    }

    /// The level of a role name; [`Level::Member`] for a name not listed.
    pub fn level(&self, role: &str) -> Level {
        level_of(self.roles, role)
    }

    fn known(&self, role: &str) -> Result<Level, OrgError> {
        self.roles
            .iter()
            .find(|(name, _)| *name == role)
            .map(|(_, level)| *level)
            .ok_or_else(|| OrgError::UnknownRole(role.to_string()))
    }

    /// The owner-level role names, for the last-owner count.
    fn owner_roles(&self) -> Vec<String> {
        self.roles
            .iter()
            .filter(|(_, level)| *level == Level::Owner)
            .map(|(name, _)| (*name).to_string())
            .collect()
    }

    async fn begin(&self) -> Result<Tx<'static>, OrgError> {
        let mut tx = self.db.begin().await?;
        if let Some(identity) = &self.identity {
            tx.assume(identity).await?;
        }
        Ok(tx)
    }

    /// Runs [`SCHEMA`] under a transaction-scoped advisory lock, so two
    /// replicas that boot together take turns.
    ///
    /// # Errors
    /// The database refused a statement.
    pub async fn migrate(&self) -> Result<(), OrgError> {
        let mut tx = self.db.pool().begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtext('brocanth_orgs'))")
            .execute(&mut *tx)
            .await?;
        for statement in SCHEMA.split(';') {
            sqlx::query(AssertSqlSafe(statement.to_string()))
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Makes an org named `name`, with `account` as its owner: the first
    /// owner-level role of the list. The slug comes from the name; a taken
    /// slug gets `-2`, `-3`, and so on.
    ///
    /// # Errors
    /// [`OrgError::BadName`] for a name that makes no slug or is longer
    /// than 100 characters, [`OrgError::Misconfigured`] for a role list
    /// with no owner, and what the database raised.
    pub async fn create(&self, account: &str, name: &str) -> Result<Member, OrgError> {
        let name = name.trim();
        let base = slugify(name)
            .filter(|_| name.chars().count() <= 100)
            .ok_or_else(|| OrgError::BadName(name.to_string()))?;
        let owner = self
            .roles
            .iter()
            .find(|(_, level)| *level == Level::Owner)
            .map(|(role, _)| (*role).to_string())
            .ok_or_else(|| {
                OrgError::Misconfigured(crate::check_roles(self.roles).err().unwrap_or_default())
            })?;
        let mut tx = self.begin().await?;
        let mut made = None;
        for n in 1..=50_u32 {
            let slug = match n {
                1 => base.clone(),
                n => format!("{base}-{n}"),
            };
            let id: Option<i64> = sqlx::query_scalar(
                "INSERT INTO brocanth_orgs (slug, name) VALUES ($1, $2) \
                 ON CONFLICT (slug) DO NOTHING RETURNING id",
            )
            .bind(&slug)
            .bind(name)
            .fetch_optional(tx.connection())
            .await?;
            if let Some(id) = id {
                made = Some(Org {
                    id,
                    slug,
                    name: name.to_string(),
                });
                break;
            }
        }
        let org = match made {
            Some(org) => org,
            // Fifty orgs of one name: a random tail, which does not collide.
            None => {
                let slug = format!("{base}-{}", hex(&random::<4>()));
                let id = sqlx::query_scalar(
                    "INSERT INTO brocanth_orgs (slug, name) VALUES ($1, $2) RETURNING id",
                )
                .bind(&slug)
                .bind(name)
                .fetch_one(tx.connection())
                .await?;
                Org {
                    id,
                    slug,
                    name: name.to_string(),
                }
            }
        };
        sqlx::query("INSERT INTO brocanth_org_members (org_id, account, role) VALUES ($1, $2, $3)")
            .bind(org.id)
            .bind(account)
            .bind(&owner)
            .execute(tx.connection())
            .await?;
        tx.commit().await?;
        Ok(Member {
            org,
            account: account.to_string(),
            role: owner,
            level: Level::Owner,
        })
    }

    /// `account` in the org at `slug`: what every page in an org starts
    /// with. `None` for an unknown slug and for an org the account is not a
    /// member of alike, so a page answers both with the same 404.
    ///
    /// # Errors
    /// What the database raised.
    pub async fn membership(&self, slug: &str, account: &str) -> Result<Option<Member>, OrgError> {
        if !is_slug(slug) {
            return Ok(None);
        }
        let mut tx = self.begin().await?;
        let row = sqlx::query(
            "SELECT o.id, o.slug, o.name, m.role FROM brocanth_orgs o \
             JOIN brocanth_org_members m ON m.org_id = o.id \
             WHERE o.slug = $1 AND m.account = $2",
        )
        .bind(slug)
        .bind(account)
        .fetch_optional(tx.connection())
        .await?;
        tx.commit().await?;
        row.map(|row| self.member(&row, account)).transpose()
    }

    fn member(&self, row: &PgRow, account: &str) -> Result<Member, OrgError> {
        let role: String = row.try_get("role")?;
        Ok(Member {
            org: Org {
                id: row.try_get("id")?,
                slug: row.try_get("slug")?,
                name: row.try_get("name")?,
            },
            account: account.to_string(),
            level: self.level(&role),
            role,
        })
    }

    /// The orgs of `account`, by name.
    ///
    /// # Errors
    /// What the database raised.
    pub async fn orgs_of(&self, account: &str) -> Result<Vec<Member>, OrgError> {
        let mut tx = self.begin().await?;
        let rows = sqlx::query(
            "SELECT o.id, o.slug, o.name, m.role FROM brocanth_orgs o \
             JOIN brocanth_org_members m ON m.org_id = o.id \
             WHERE m.account = $1 ORDER BY o.name, o.id",
        )
        .bind(account)
        .fetch_all(tx.connection())
        .await?;
        tx.commit().await?;
        rows.iter().map(|row| self.member(row, account)).collect()
    }

    /// The members of `of`'s org, owners first, then by when they joined.
    ///
    /// `rule` is a policy condition over the members table, ANDed into the
    /// same `WHERE` as the org: it can narrow the list, not reach another
    /// org.
    ///
    /// # Errors
    /// What the database raised.
    pub async fn members(
        &self,
        of: &Member,
        rule: Option<&Condition>,
    ) -> Result<Vec<MemberRow>, OrgError> {
        let mut binds: Vec<Value> = rule.map(|c| c.binds().to_vec()).unwrap_or_default();
        let narrowed = rule.map_or_else(|| "TRUE".to_string(), |c| c.sql().to_string());
        binds.push(Value::Int(of.org.id));
        let org = binds.len();
        let sql = format!(
            "SELECT account, role, EXTRACT(EPOCH FROM created_at)::bigint AS joined \
             FROM brocanth_org_members WHERE ({narrowed}) AND org_id = ${org} \
             ORDER BY created_at, id"
        );
        let mut query: QueryAs<'_, Postgres, Joined, PgArguments> =
            sqlx::query_as(AssertSqlSafe(sql));
        for value in &binds {
            query = bind(query, value);
        }
        let mut tx = self.begin().await?;
        let rows = query.fetch_all(tx.connection()).await?;
        tx.commit().await?;
        let mut rows: Vec<MemberRow> = rows
            .into_iter()
            .map(|Joined(account, role, joined_at)| MemberRow {
                level: self.level(&role),
                account,
                role,
                joined_at,
            })
            .collect();
        // Owners first: stable, so the join order holds inside a level.
        rows.sort_by_key(|row| std::cmp::Reverse(row.level));
        Ok(rows)
    }

    /// Invites `email` into `by`'s org with `role`, for
    /// `[orgs] invitation_days`. Answers the token, for the mail.
    ///
    /// # Errors
    /// [`OrgError::Forbidden`] when `by` is not an admin or an owner, or
    /// asks for a role above its own level; [`OrgError::UnknownRole`],
    /// [`OrgError::BadAddress`], [`OrgError::AlreadyInvited`]; and what the
    /// database raised.
    pub async fn invite(&self, by: &Member, email: &str, role: &str) -> Result<Issued, OrgError> {
        let level = self.known(role)?;
        let email = address(email)?;
        let mut tx = self.begin().await?;
        let acting = self.lock(&mut tx, by).await?;
        if acting < Level::Admin {
            return Err(OrgError::Forbidden("only an admin or an owner invites"));
        }
        if level > acting {
            return Err(OrgError::Forbidden(
                "an invitation cannot give a role above your own",
            ));
        }
        let waiting: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM brocanth_org_invitations \
             WHERE org_id = $1 AND email = $2 AND accepted_at IS NULL \
             AND revoked_at IS NULL AND expires_at > now())",
        )
        .bind(by.org.id)
        .bind(&email)
        .fetch_one(tx.connection())
        .await?;
        if waiting {
            return Err(OrgError::AlreadyInvited);
        }
        let token = hex(&random::<32>());
        let days = self.config.invitation_days.clamp(1, 90);
        let id = sqlx::query_scalar(
            "INSERT INTO brocanth_org_invitations \
             (org_id, email, role, digest, invited_by, expires_at) \
             VALUES ($1, $2, $3, $4, $5, now() + make_interval(days => $6)) RETURNING id",
        )
        .bind(by.org.id)
        .bind(&email)
        .bind(role)
        .bind(digest(&token))
        .bind(&by.account)
        .bind(i32::try_from(days).unwrap_or(7))
        .fetch_one(tx.connection())
        .await?;
        tx.commit().await?;
        Ok(Issued { id, token, email })
    }

    /// The pending invitations of `of`'s org, newest first.
    ///
    /// # Errors
    /// What the database raised.
    pub async fn invitations(&self, of: &Member) -> Result<Vec<Invitation>, OrgError> {
        let mut tx = self.begin().await?;
        let rows = sqlx::query(
            "SELECT id, email, role, invited_by, EXTRACT(EPOCH FROM expires_at)::bigint AS ends \
             FROM brocanth_org_invitations \
             WHERE org_id = $1 AND accepted_at IS NULL AND revoked_at IS NULL \
             AND expires_at > now() ORDER BY id DESC",
        )
        .bind(of.org.id)
        .fetch_all(tx.connection())
        .await?;
        tx.commit().await?;
        rows.iter()
            .map(|row| {
                Ok(Invitation {
                    id: row.try_get("id")?,
                    email: row.try_get("email")?,
                    role: row.try_get("role")?,
                    invited_by: row.try_get("invited_by")?,
                    expires_at: row.try_get("ends")?,
                })
            })
            .collect()
    }

    /// Ends a pending invitation of `by`'s org. `false` when the org has no
    /// pending invitation with that id, which is also the answer for
    /// another org's id.
    ///
    /// # Errors
    /// [`OrgError::Forbidden`] when `by` is not an admin or an owner, and
    /// what the database raised.
    pub async fn revoke(&self, by: &Member, invitation: i64) -> Result<bool, OrgError> {
        let mut tx = self.begin().await?;
        if self.lock(&mut tx, by).await? < Level::Admin {
            return Err(OrgError::Forbidden(
                "only an admin or an owner revokes an invitation",
            ));
        }
        let done = sqlx::query(
            "UPDATE brocanth_org_invitations SET revoked_at = now() \
             WHERE id = $1 AND org_id = $2 AND accepted_at IS NULL AND revoked_at IS NULL",
        )
        .bind(invitation)
        .bind(by.org.id)
        .execute(tx.connection())
        .await?;
        tx.commit().await?;
        Ok(done.rows_affected() == 1)
    }

    /// The pending invitation a token opens, or `None` for an unknown,
    /// spent, revoked or expired one alike. A token that is not 64 hex
    /// digits costs no query.
    ///
    /// # Errors
    /// What the database raised.
    pub async fn invitation(&self, token: &str) -> Result<Option<InvitationView>, OrgError> {
        if !is_token(token) {
            return Ok(None);
        }
        let mut tx = self.begin().await?;
        let row = sqlx::query(
            "SELECT o.id, o.slug, o.name, i.email, i.role \
             FROM brocanth_org_invitations i JOIN brocanth_orgs o ON o.id = i.org_id \
             WHERE i.digest = $1 AND i.accepted_at IS NULL AND i.revoked_at IS NULL \
             AND i.expires_at > now()",
        )
        .bind(digest(token))
        .fetch_optional(tx.connection())
        .await?;
        tx.commit().await?;
        row.map(|row| {
            Ok(InvitationView {
                org: Org {
                    id: row.try_get("id")?,
                    slug: row.try_get("slug")?,
                    name: row.try_get("name")?,
                },
                email: row.try_get("email")?,
                role: row.try_get("role")?,
            })
        })
        .transpose()
    }

    /// `account`, whose address is `email`, accepts the invitation `token`
    /// opens, and joins its org with its role. The invitation is spent.
    ///
    /// # Errors
    /// [`OrgError::InvitationInvalid`] for an unknown, spent, revoked or
    /// expired token; [`OrgError::WrongAddress`] when `email` is not the
    /// invited address; [`OrgError::AlreadyMember`], which spends nothing;
    /// and what the database raised.
    pub async fn accept(
        &self,
        token: &str,
        account: &str,
        email: &str,
    ) -> Result<Member, OrgError> {
        if !is_token(token) {
            return Err(OrgError::InvitationInvalid);
        }
        let mut tx = self.begin().await?;
        let row = sqlx::query(
            "SELECT i.id AS invitation, i.email, i.role, o.id, o.slug, o.name \
             FROM brocanth_org_invitations i JOIN brocanth_orgs o ON o.id = i.org_id \
             WHERE i.digest = $1 AND i.accepted_at IS NULL AND i.revoked_at IS NULL \
             AND i.expires_at > now() FOR UPDATE OF i, o",
        )
        .bind(digest(token))
        .fetch_optional(tx.connection())
        .await?
        .ok_or(OrgError::InvitationInvalid)?;
        let invited: String = row.try_get("email")?;
        if !invited.eq_ignore_ascii_case(email.trim()) {
            return Err(OrgError::WrongAddress);
        }
        let member = self.member(&row, account)?;
        let joined = sqlx::query(
            "INSERT INTO brocanth_org_members (org_id, account, role) VALUES ($1, $2, $3) \
             ON CONFLICT (org_id, account) DO NOTHING",
        )
        .bind(member.org.id)
        .bind(account)
        .bind(&member.role)
        .execute(tx.connection())
        .await?;
        if joined.rows_affected() == 0 {
            return Err(OrgError::AlreadyMember);
        }
        let id: i64 = row.try_get("invitation")?;
        sqlx::query(
            "UPDATE brocanth_org_invitations SET accepted_at = now(), accepted_by = $2 \
             WHERE id = $1",
        )
        .bind(id)
        .bind(account)
        .execute(tx.connection())
        .await?;
        tx.commit().await?;
        Ok(member)
    }

    /// `by` gives `account`, a member of the same org, the role `role`.
    ///
    /// # Errors
    /// [`OrgError::Forbidden`] when `by` is not an admin or an owner, or
    /// when the member's current or new role is above `by`'s level;
    /// [`OrgError::LastOwner`] when it would demote the last owner;
    /// [`OrgError::NotFound`], [`OrgError::UnknownRole`]; and what the
    /// database raised.
    pub async fn change_role(
        &self,
        by: &Member,
        account: &str,
        role: &str,
    ) -> Result<(), OrgError> {
        let new = self.known(role)?;
        let mut tx = self.begin().await?;
        let acting = self.lock(&mut tx, by).await?;
        if acting < Level::Admin {
            return Err(OrgError::Forbidden(
                "only an admin or an owner changes a role",
            ));
        }
        let now = self.current(&mut tx, by, account).await?;
        if now > acting || new > acting {
            return Err(OrgError::Forbidden(
                "only an owner makes, demotes or removes an owner",
            ));
        }
        if now == Level::Owner && new < Level::Owner {
            self.keep_an_owner(&mut tx, by).await?;
        }
        sqlx::query("UPDATE brocanth_org_members SET role = $3 WHERE org_id = $1 AND account = $2")
            .bind(by.org.id)
            .bind(account)
            .bind(role)
            .execute(tx.connection())
            .await?;
        tx.commit().await?;
        Ok(())
    }

    /// `by` removes `account` from its org. With `account` equal to `by`'s
    /// own, the member leaves, at any level.
    ///
    /// # Errors
    /// [`OrgError::Forbidden`] when `by` removes another member and is not
    /// an admin or an owner, or the member's level is above `by`'s;
    /// [`OrgError::LastOwner`] when it would remove the last owner;
    /// [`OrgError::NotFound`]; and what the database raised.
    pub async fn remove(&self, by: &Member, account: &str) -> Result<(), OrgError> {
        let mut tx = self.begin().await?;
        let acting = self.lock(&mut tx, by).await?;
        let theirs = self.current(&mut tx, by, account).await?;
        if account != by.account {
            if acting < Level::Admin {
                return Err(OrgError::Forbidden(
                    "only an admin or an owner removes a member",
                ));
            }
            if theirs > acting {
                return Err(OrgError::Forbidden(
                    "only an owner makes, demotes or removes an owner",
                ));
            }
        }
        if theirs == Level::Owner {
            self.keep_an_owner(&mut tx, by).await?;
        }
        sqlx::query("DELETE FROM brocanth_org_members WHERE org_id = $1 AND account = $2")
            .bind(by.org.id)
            .bind(account)
            .execute(tx.connection())
            .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Locks the org's row, so every change to its members takes its turn,
    /// and answers `by`'s level as it stands under the lock: a member
    /// demoted a moment ago acts with its new role.
    async fn lock(&self, tx: &mut Tx<'static>, by: &Member) -> Result<Level, OrgError> {
        sqlx::query("SELECT id FROM brocanth_orgs WHERE id = $1 FOR UPDATE")
            .bind(by.org.id)
            .fetch_optional(tx.connection())
            .await?
            .ok_or(OrgError::NotFound)?;
        self.current(tx, by, &by.account).await
    }

    /// The level of `account` in `by`'s org.
    async fn current(
        &self,
        tx: &mut Tx<'static>,
        by: &Member,
        account: &str,
    ) -> Result<Level, OrgError> {
        let role: String = sqlx::query_scalar(
            "SELECT role FROM brocanth_org_members WHERE org_id = $1 AND account = $2",
        )
        .bind(by.org.id)
        .bind(account)
        .fetch_optional(tx.connection())
        .await?
        .ok_or(OrgError::NotFound)?;
        Ok(self.level(&role))
    }

    /// Refuses when `by`'s org has one owner-level member or none. Under
    /// the lock of [`OrgStore::lock`].
    async fn keep_an_owner(&self, tx: &mut Tx<'static>, by: &Member) -> Result<(), OrgError> {
        let owners: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM brocanth_org_members WHERE org_id = $1 AND role = ANY($2)",
        )
        .bind(by.org.id)
        .bind(self.owner_roles())
        .fetch_one(tx.connection())
        .await?;
        if owners <= 1 {
            return Err(OrgError::LastOwner);
        }
        Ok(())
    }
}

/// One row of [`OrgStore::members`]: the account, the role, the join time.
struct Joined(String, String, i64);

impl<'r> FromRow<'r, PgRow> for Joined {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Joined(
            row.try_get("account")?,
            row.try_get("role")?,
            row.try_get("joined")?,
        ))
    }
}

/// An address in lowercase, when it has one `@` with text on each side, no
/// space and no control character, and at most 254 bytes.
fn address(email: &str) -> Result<String, OrgError> {
    let email = email.trim().to_ascii_lowercase();
    let fits = email.len() <= 254
        && !email.chars().any(|c| c.is_whitespace() || c.is_control())
        && email.split_once('@').is_some_and(|(local, domain)| {
            !local.is_empty()
                && domain.contains('.')
                && !domain.contains('@')
                && !domain.starts_with('.')
                && !domain.ends_with('.')
        });
    if fits {
        Ok(email)
    } else {
        Err(OrgError::BadAddress(email))
    }
}

fn is_token(token: &str) -> bool {
    token.len() == 64
        && token
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn digest(token: &str) -> Vec<u8> {
    sha2::Sha256::digest(token.as_bytes()).to_vec()
}

fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0_u8; N];
    getrandom::fill(&mut bytes).expect("the OS random source");
    bytes
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    })
}

fn bind<'q>(
    query: QueryAs<'q, Postgres, Joined, PgArguments>,
    value: &Value,
) -> QueryAs<'q, Postgres, Joined, PgArguments> {
    match value {
        Value::Null => query.bind(None::<String>),
        Value::Bool(b) => query.bind(*b),
        Value::Int(n) => query.bind(*n),
        Value::Float(f) => query.bind(*f),
        Value::Text(t) => query.bind(t.clone()),
        Value::Bytes(b) => query.bind(b.clone()),
        Value::Uuid(b) => query.bind(sqlx::types::Uuid::from_bytes(*b)),
        // Outside chrono's range (only a hand-built `Value` is), the
        // timestamp binds as NULL.
        Value::Timestamptz(micros) => query.bind(sqlx::types::chrono::DateTime::<
            sqlx::types::chrono::Utc,
        >::from_timestamp_micros(*micros)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_lowercase_with_one_at_and_a_dotted_domain() {
        assert_eq!(
            address(" Ada@Example.COM ").expect("an address"),
            "ada@example.com"
        );
        for bad in [
            "",
            "ada",
            "@example.com",
            "ada@",
            "ada@example",
            "a b@example.com",
            "a@b@c.com",
            "ada@.com",
        ] {
            assert!(address(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_token_is_64_lowercase_hex_digits_and_the_store_keeps_its_digest() {
        let token = hex(&random::<32>());
        assert!(is_token(&token), "{token}");
        assert!(!is_token(&token.to_uppercase()));
        assert!(!is_token(&token[1..]));
        assert_eq!(digest(&token).len(), 32);
        assert_ne!(digest(&token), token.as_bytes());
        let issued = Issued {
            id: 1,
            token: token.clone(),
            email: "ada@example.com".to_string(),
        };
        assert!(!format!("{issued:?}").contains(&token), "a redacted token");
    }
}
