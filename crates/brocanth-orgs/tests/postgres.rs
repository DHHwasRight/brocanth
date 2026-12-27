//! The store against a real Postgres. Each test makes its own schema,
//! points its pool's `search_path` at it, and drops it at the end, so the
//! tests run in parallel and truncate nothing.
//!
//! ```sh
//! BROCANTH_TEST_DATABASE_URL=postgres://postgres:pg@localhost:55510/postgres \
//!   cargo test -p brocanth-orgs --test postgres
//! ```
//!
//! Without a URL, each test says `!! SKIPPED` on stderr and passes.
#![allow(missing_docs)]

use std::sync::atomic::{AtomicU32, Ordering};

use brocanth_db::sqlx::{self, AssertSqlSafe};
use brocanth_db::{Db, DbConfig};
use brocanth_orgs::{Level, Member, OrgError, OrgStore};
use brocanth_policy::{Column, Dialect, Entity, Ident, Pred};

fn url() -> Option<String> {
    std::env::var("BROCANTH_TEST_DATABASE_URL")
        .ok()
        .filter(|u| !u.trim().is_empty())
}

fn skipped() {
    use std::io::Write as _;
    let name = std::thread::current().name().unwrap_or("a test").to_owned();
    let _ = std::io::stderr()
        .write_all(format!("!! SKIPPED {name}: set BROCANTH_TEST_DATABASE_URL\n").as_bytes());
}

async fn exec(db: &Db, sql: &str) {
    sqlx::query(AssertSqlSafe(sql.to_owned()))
        .execute(db.pool())
        .await
        .unwrap_or_else(|e| panic!("{sql}: {e}"));
}

/// A store in a schema of its own, migrated, and the admin pool that drops
/// the schema at the end.
struct Scratch {
    store: OrgStore,
    admin: Db,
    db: Db,
    schema: String,
}

impl Scratch {
    async fn new(url: &str) -> Scratch {
        static N: AtomicU32 = AtomicU32::new(0);
        let schema = format!(
            "brocanth_orgs_t{}_{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        );
        let admin = Db::connect(&DbConfig::new(url)).await.expect("connect");
        exec(&admin, &format!("CREATE SCHEMA {schema}")).await;
        let mut cfg = DbConfig::new(url);
        cfg.search_path = vec![schema.clone()];
        let db = Db::connect(&cfg).await.expect("connect");
        let store = OrgStore::new(db.clone());
        store.migrate().await.expect("the tables");
        // Twice: a second replica runs it too.
        store.migrate().await.expect("idempotent");
        Scratch {
            store,
            admin,
            db,
            schema,
        }
    }

    async fn drop(self) {
        self.db.close().await;
        exec(&self.admin, &format!("DROP SCHEMA {} CASCADE", self.schema)).await;
        self.admin.close().await;
    }

    /// `account` joins `of`'s org with `role`, through an invitation.
    async fn join(&self, of: &Member, account: &str, role: &str) -> Member {
        let email = format!("{account}@example.com");
        let issued = self.store.invite(of, &email, role).await.expect("invited");
        self.store
            .accept(&issued.token, account, &email)
            .await
            .expect("accepted")
    }
}

macro_rules! scratch {
    () => {{
        let Some(url) = url() else {
            skipped();
            return;
        };
        Scratch::new(&url).await
    }};
}

#[tokio::test]
async fn a_new_org_has_its_creator_as_owner_and_a_slug_from_its_name() {
    let s = scratch!();
    let ada = s.store.create("ada", "Acme Inc.").await.expect("made");
    assert_eq!(ada.org.slug, "acme-inc");
    assert_eq!((ada.role.as_str(), ada.level), ("owner", Level::Owner));
    // The same name again: a slug of its own.
    let bob = s.store.create("bob", "  Acme Inc.  ").await.expect("made");
    assert_eq!(bob.org.slug, "acme-inc-2");
    assert_eq!(bob.org.name, "Acme Inc.");
    for bad in ["", "!", "é", &"x".repeat(101)] {
        assert!(
            matches!(s.store.create("ada", bad).await, Err(OrgError::BadName(_))),
            "{bad}"
        );
    }
    let mine: Vec<String> = s
        .store
        .orgs_of("ada")
        .await
        .unwrap()
        .into_iter()
        .map(|m| m.org.slug)
        .collect();
    assert_eq!(mine, ["acme-inc"]);
    s.drop().await;
}

#[tokio::test]
async fn a_stranger_and_an_unknown_slug_get_the_same_none() {
    let s = scratch!();
    let ada = s.store.create("ada", "Acme").await.unwrap();
    s.store.create("eve", "Evil").await.unwrap();
    assert_eq!(
        s.store.membership("acme", "ada").await.unwrap(),
        Some(ada.clone())
    );
    assert_eq!(s.store.membership("acme", "eve").await.unwrap(), None);
    assert_eq!(s.store.membership("nowhere", "ada").await.unwrap(), None);
    assert_eq!(s.store.membership("evil", "ada").await.unwrap(), None);
    // Not a slug: no query, no row.
    assert_eq!(
        s.store.membership("acme' OR '1'='1", "ada").await.unwrap(),
        None
    );
    s.drop().await;
}

#[tokio::test]
async fn an_invitation_is_accepted_once_with_its_address() {
    let s = scratch!();
    let ada = s.store.create("ada", "Acme").await.unwrap();
    let issued = s
        .store
        .invite(&ada, " Bob@Example.com ", "admin")
        .await
        .unwrap();
    assert_eq!(issued.email, "bob@example.com");
    assert_eq!(issued.token.len(), 64);
    // The row keeps the digest, never the token.
    let stored: Vec<u8> = sqlx::query_scalar(AssertSqlSafe(format!(
        "SELECT digest FROM {}.brocanth_org_invitations",
        s.schema
    )))
    .fetch_one(s.admin.pool())
    .await
    .unwrap();
    assert_ne!(stored, issued.token.as_bytes());
    assert_eq!(stored.len(), 32);

    let view = s
        .store
        .invitation(&issued.token)
        .await
        .unwrap()
        .expect("pending");
    assert_eq!(
        (view.org.slug.as_str(), view.role.as_str()),
        ("acme", "admin")
    );
    assert_eq!(
        s.store
            .invite(&ada, "bob@example.com", "member")
            .await
            .err()
            .map(|e| e.to_string()),
        Some(OrgError::AlreadyInvited.to_string()),
        "one pending invitation per address"
    );
    assert_eq!(s.store.invitations(&ada).await.unwrap().len(), 1);

    // Another account, with another address, holds the link: refused.
    assert!(matches!(
        s.store
            .accept(&issued.token, "eve", "eve@example.com")
            .await,
        Err(OrgError::WrongAddress)
    ));
    let bob = s
        .store
        .accept(&issued.token, "bob", "BOB@example.com")
        .await
        .expect("accepted");
    assert_eq!((bob.org.id, bob.level), (ada.org.id, Level::Admin));
    assert_eq!(s.store.membership("acme", "bob").await.unwrap(), Some(bob));
    // Spent: one answer, as for a token nobody made.
    assert_eq!(s.store.invitation(&issued.token).await.unwrap(), None);
    assert!(matches!(
        s.store
            .accept(&issued.token, "bob", "bob@example.com")
            .await,
        Err(OrgError::InvitationInvalid)
    ));
    assert!(matches!(
        s.store
            .accept(&"0".repeat(64), "bob", "bob@example.com")
            .await,
        Err(OrgError::InvitationInvalid)
    ));
    assert!(matches!(
        s.store.accept("short", "bob", "bob@example.com").await,
        Err(OrgError::InvitationInvalid)
    ));
    assert!(s.store.invitations(&ada).await.unwrap().is_empty());
    s.drop().await;
}

#[tokio::test]
async fn a_revoked_or_expired_invitation_opens_nothing() {
    let s = scratch!();
    let ada = s.store.create("ada", "Acme").await.unwrap();
    let revoked = s
        .store
        .invite(&ada, "bob@example.com", "member")
        .await
        .unwrap();
    let carl = s.join(&ada, "carl", "member").await;
    assert!(matches!(
        s.store.revoke(&carl, revoked.id).await,
        Err(OrgError::Forbidden(_))
    ));
    assert!(s.store.revoke(&ada, revoked.id).await.unwrap());
    assert!(!s.store.revoke(&ada, revoked.id).await.unwrap(), "once");
    assert_eq!(s.store.invitation(&revoked.token).await.unwrap(), None);

    let expired = s
        .store
        .invite(&ada, "dan@example.com", "member")
        .await
        .unwrap();
    exec(
        &s.admin,
        &format!(
            "UPDATE {}.brocanth_org_invitations SET expires_at = now() - interval '1 second' \
             WHERE id = {}",
            s.schema, expired.id
        ),
    )
    .await;
    assert_eq!(s.store.invitation(&expired.token).await.unwrap(), None);
    assert!(matches!(
        s.store
            .accept(&expired.token, "dan", "dan@example.com")
            .await,
        Err(OrgError::InvitationInvalid)
    ));
    // A new invitation to an address whose last one expired.
    s.store
        .invite(&ada, "dan@example.com", "member")
        .await
        .expect("again");
    s.drop().await;
}

#[tokio::test]
async fn a_member_of_one_org_cannot_reach_another_org() {
    let s = scratch!();
    let ada = s.store.create("ada", "Acme").await.unwrap();
    let eve = s.store.create("eve", "Evil").await.unwrap();
    let bob = s.join(&ada, "bob", "member").await;
    // Eve owns Evil, and names Bob, a member of Acme: her org has no Bob.
    assert!(matches!(
        s.store.remove(&eve, "bob").await,
        Err(OrgError::NotFound)
    ));
    assert!(matches!(
        s.store.change_role(&eve, "bob", "owner").await,
        Err(OrgError::NotFound)
    ));
    // A forged member: Eve's account with Acme's org, as a bug might
    // build it. The store reads the role again and finds none.
    let forged = Member {
        org: ada.org.clone(),
        ..eve.clone()
    };
    for e in [
        s.store.remove(&forged, "bob").await.err(),
        s.store.change_role(&forged, "bob", "admin").await.err(),
        s.store
            .invite(&forged, "x@example.com", "member")
            .await
            .err(),
    ] {
        assert!(matches!(e, Some(OrgError::NotFound)), "{e:?}");
    }
    let accounts: Vec<String> = s
        .store
        .members(&eve, None)
        .await
        .unwrap()
        .into_iter()
        .map(|m| m.account)
        .collect();
    assert_eq!(accounts, ["eve"]);
    assert_eq!(s.store.membership("acme", "bob").await.unwrap(), Some(bob));
    s.drop().await;
}

#[tokio::test]
async fn an_admin_manages_members_and_only_an_owner_touches_an_owner() {
    let s = scratch!();
    let ada = s.store.create("ada", "Acme").await.unwrap();
    let ann = s.join(&ada, "ann", "admin").await;
    let bob = s.join(&ada, "bob", "member").await;

    // A member manages nothing.
    assert!(matches!(
        s.store.invite(&bob, "x@example.com", "member").await,
        Err(OrgError::Forbidden(_))
    ));
    assert!(matches!(
        s.store.change_role(&bob, "ann", "member").await,
        Err(OrgError::Forbidden(_))
    ));
    assert!(matches!(
        s.store.remove(&bob, "ann").await,
        Err(OrgError::Forbidden(_))
    ));
    // An admin: not an owner's role, not to owner, not an owner's removal.
    assert!(matches!(
        s.store.invite(&ann, "x@example.com", "owner").await,
        Err(OrgError::Forbidden(_))
    ));
    assert!(matches!(
        s.store.change_role(&ann, "bob", "owner").await,
        Err(OrgError::Forbidden(_))
    ));
    assert!(matches!(
        s.store.change_role(&ann, "ada", "member").await,
        Err(OrgError::Forbidden(_))
    ));
    assert!(matches!(
        s.store.remove(&ann, "ada").await,
        Err(OrgError::Forbidden(_))
    ));
    assert!(matches!(
        s.store.change_role(&ann, "bob", "boss").await,
        Err(OrgError::UnknownRole(_))
    ));
    // What an admin does.
    s.store
        .change_role(&ann, "bob", "admin")
        .await
        .expect("promoted");
    s.store
        .change_role(&ann, "bob", "member")
        .await
        .expect("demoted");
    s.store.remove(&ann, "bob").await.expect("removed");
    assert_eq!(s.store.membership("acme", "bob").await.unwrap(), None);
    // `bob` as it was: the store reads its role again, and finds none.
    assert!(matches!(
        s.store.invite(&bob, "y@example.com", "member").await,
        Err(OrgError::NotFound)
    ));

    // An owner makes an owner; an admin demoted a moment ago acts as a
    // member, whatever the value it holds says.
    s.store.change_role(&ada, "ann", "member").await.unwrap();
    assert!(matches!(
        s.store.invite(&ann, "z@example.com", "member").await,
        Err(OrgError::Forbidden(_))
    ));
    s.store.change_role(&ada, "ann", "owner").await.unwrap();
    let rows = s.store.members(&ada, None).await.unwrap();
    let levels: Vec<(&str, Level)> = rows.iter().map(|r| (r.account.as_str(), r.level)).collect();
    assert_eq!(levels, [("ada", Level::Owner), ("ann", Level::Owner)]);
    s.drop().await;
}

#[tokio::test]
async fn the_last_owner_neither_leaves_nor_is_demoted() {
    let s = scratch!();
    let ada = s.store.create("ada", "Acme").await.unwrap();
    let bob = s.join(&ada, "bob", "member").await;
    assert!(matches!(
        s.store.remove(&ada, "ada").await,
        Err(OrgError::LastOwner)
    ));
    assert!(matches!(
        s.store.change_role(&ada, "ada", "admin").await,
        Err(OrgError::LastOwner)
    ));
    let e = OrgError::LastOwner.to_string();
    assert!(e.contains("help: make another member owner first"), "{e}");
    // A member leaves, at any level.
    s.store.remove(&bob, "bob").await.expect("left");
    // With a second owner, the first one leaves.
    let ann = s.join(&ada, "ann", "owner").await;
    s.store.remove(&ada, "ada").await.expect("left");
    assert!(matches!(
        s.store.remove(&ann, "ann").await,
        Err(OrgError::LastOwner)
    ));
    s.drop().await;
}

#[tokio::test]
async fn two_owners_who_demote_each_other_at_once_leave_one_owner() {
    let s = scratch!();
    let ada = s.store.create("ada", "Acme").await.unwrap();
    let ann = s.join(&ada, "ann", "owner").await;
    for _ in 0..10 {
        let (a, b) = tokio::join!(
            s.store.change_role(&ada, "ann", "member"),
            s.store.change_role(&ann, "ada", "member"),
        );
        let refused = [&a, &b]
            .iter()
            .filter(|r| matches!(r, Err(OrgError::LastOwner) | Err(OrgError::Forbidden(_))))
            .count();
        assert_eq!(refused, 1, "{a:?} {b:?}");
        let owners = s
            .store
            .members(&ada, None)
            .await
            .unwrap()
            .into_iter()
            .filter(|r| r.level == Level::Owner)
            .count();
        assert_eq!(owners, 1);
        // Both owners again, for the next round.
        let owner = if a.is_ok() { &ada } else { &ann };
        let other = if a.is_ok() { "ann" } else { "ada" };
        s.store.change_role(owner, other, "owner").await.unwrap();
    }
    s.drop().await;
}

/// The members table as a policy entity: what the generated page's
/// `condition()` reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum MemberColumn {
    Id,
    OrgId,
    Account,
    Role,
}

impl Column for MemberColumn {
    const ALL: &'static [Self] = &[Self::Id, Self::OrgId, Self::Account, Self::Role];
    fn name(&self) -> &'static str {
        match self {
            Self::Id => "id",
            Self::OrgId => "org_id",
            Self::Account => "account",
            Self::Role => "role",
        }
    }
}

struct Members;

impl Entity for Members {
    type Column = MemberColumn;
    const TABLE: Ident = Ident::must("brocanth_org_members");
    const PRIMARY_KEY: Self::Column = MemberColumn::Id;
}

#[tokio::test]
async fn a_condition_narrows_the_members_and_never_reaches_another_org() {
    let s = scratch!();
    let ada = s.store.create("ada", "Acme").await.unwrap();
    let eve = s.store.create("eve", "Evil").await.unwrap();
    s.join(&ada, "bob", "member").await;
    s.join(&eve, "mal", "admin").await;
    let admins = Pred::<MemberColumn>::eq(MemberColumn::Role, "admin")
        .condition::<Members>(Dialect::Postgres)
        .unwrap();
    assert!(s
        .store
        .members(&ada, Some(&admins))
        .await
        .unwrap()
        .is_empty());
    // A rule that admits Evil's org is ANDed with Acme's: no Evil row.
    let evil = Pred::<MemberColumn>::eq(MemberColumn::OrgId, eve.org.id)
        .or(Pred::eq(MemberColumn::Account, "mal"))
        .condition::<Members>(Dialect::Postgres)
        .unwrap();
    assert!(s.store.members(&ada, Some(&evil)).await.unwrap().is_empty());
    let all = Pred::<MemberColumn>::Always
        .condition::<Members>(Dialect::Postgres)
        .unwrap();
    let accounts: Vec<String> = s
        .store
        .members(&ada, Some(&all))
        .await
        .unwrap()
        .into_iter()
        .map(|m| m.account)
        .collect();
    assert_eq!(accounts, ["ada", "bob"]);
    let _ = MemberColumn::Role;
    s.drop().await;
}

#[tokio::test]
async fn a_project_role_reads_as_its_level() {
    let s = scratch!();
    const ROLES: &[(&str, Level)] = &[
        ("founder", Level::Owner),
        ("billing", Level::Member),
        ("lead", Level::Admin),
    ];
    brocanth_orgs::check_roles(ROLES).expect("a good list");
    let store = s.store.with_roles(ROLES);
    let ada = store.create("ada", "Acme").await.unwrap();
    assert_eq!(ada.role, "founder", "the first owner-level role");
    let email = "bob@example.com";
    let issued = store.invite(&ada, email, "billing").await.unwrap();
    let bob = store.accept(&issued.token, "bob", email).await.unwrap();
    assert_eq!((bob.role.as_str(), bob.level), ("billing", Level::Member));
    assert!(matches!(
        store.invite(&ada, "c@example.com", "member").await,
        Err(OrgError::UnknownRole(_))
    ));
    assert!(matches!(
        store.remove(&ada, "ada").await,
        Err(OrgError::LastOwner)
    ));
    s.drop().await;
}
