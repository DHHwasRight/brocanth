//! The orgs tab of the backoffice (docs/orgs.md §11, O22), on a real
//! Postgres, in this process and over the wire.
//!
//! The wire is `remote::Loopback`: it encodes each call as the backoffice
//! wire does, and checks it with the same `remote::authorize`, so the data
//! side refuses a call the claim's grants do not cover: `orgs.read` to
//! read, `orgs.edit` to change a role or revoke, `orgs.owner` to delete.
//! The admin's own policy here is the RBAC of `superuser` and `roles`: a
//! tab needs `read`, a button `edit`.
//!
//! Each test makes its own schema. Without `BROCANTH_TEST_DATABASE_URL`,
//! the Postgres tests say `!! SKIPPED` and pass.
#![allow(missing_docs)]

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use brocanth_admin::panel::remote::{Grants, Loopback, PanelWire};
use brocanth_admin::policy::{policy_fn, Principal, Request};
use brocanth_admin::{Admin, AdminConfig, Fixture, Submission};
use brocanth_audit::{MemoryStore, Trail};
use brocanth_db::sqlx::{self, AssertSqlSafe};
use brocanth_db::{Db, DbConfig, Tx};
use brocanth_orgs::admin::{OrgView, OrgsAnswer, OrgsCall, OrgsPanel, Staffer, TAB};
use brocanth_orgs::{HookFuture, Invitation, Level as Rank, MemberRow, Org, OrgStore};

/// A member of staff: a name, and what the roles grant.
struct Who(Staffer);

fn who(name: &str, permissions: &[&str]) -> Who {
    Who(Staffer {
        name: name.to_string(),
        grants: Grants {
            superuser: false,
            permissions: permissions.iter().map(|p| (*p).to_string()).collect(),
        },
    })
}

fn staff(principal: &Principal<'_>) -> Option<Staffer> {
    principal.downcast::<Who>().map(|who| who.0.clone())
}

fn grants(principal: &Principal<'_>) -> Grants {
    staff(principal).map(|s| s.grants).unwrap_or_default()
}

/// The RBAC of the generated admin: the level the action needs, on the tab.
fn config() -> AdminConfig {
    AdminConfig::new().with_policy(policy_fn(|p: &Principal<'_>, r: Request<'_>| {
        r.action
            .level()
            .is_some_and(|level| grants(p).holds(r.model, level))
    }))
}

#[test]
fn a_call_and_an_answer_survive_json() {
    let view = OrgsAnswer::Org(Some(OrgView {
        org: Org {
            id: 7,
            slug: "acme".into(),
            name: "Acme".into(),
        },
        members: vec![MemberRow {
            account: "ada".into(),
            role: "owner".into(),
            level: Rank::Owner,
            joined_at: 1_700_000_000,
        }],
        invitations: vec![Invitation {
            id: 3,
            email: "bob@example.com".into(),
            role: "member".into(),
            invited_by: "ada".into(),
            expires_at: 1_700_600_000,
        }],
        roles: vec!["owner".into(), "admin".into(), "member".into()],
    }));
    let text = serde_json::to_string(&view).unwrap();
    assert_eq!(serde_json::from_str::<OrgsAnswer>(&text).unwrap(), view);
    let call = OrgsCall::Delete {
        org: 7,
        confirm: "acme".into(),
    };
    let text = serde_json::to_string(&call).unwrap();
    assert_eq!(serde_json::from_str::<OrgsCall>(&text).unwrap(), call);
}

fn url() -> Option<String> {
    std::env::var("BROCANTH_TEST_DATABASE_URL")
        .ok()
        .filter(|u| !u.trim().is_empty())
}

async fn exec(db: &Db, sql: &str) {
    sqlx::raw_sql(AssertSqlSafe(sql.to_owned()))
        .execute(db.pool())
        .await
        .unwrap_or_else(|e| panic!("{sql}: {e}"));
}

/// The application's rows of an org go with it.
fn drop_projects<'t>(tx: &'t mut Tx<'static>, org: &'t Org) -> HookFuture<'t> {
    Box::pin(async move {
        sqlx::query("DELETE FROM projects WHERE org_id = $1")
            .bind(org.id)
            .execute(tx.connection())
            .await
            .map(drop)
            .map_err(|e| e.to_string())
    })
}

/// The application's admin, whose tab serves itself, and the backoffice's,
/// whose tab reads through the loopback.
struct Halves {
    local: Admin,
    remote: Admin,
    wire: Arc<dyn PanelWire>,
}

fn halves(store: &OrgStore) -> Halves {
    let application = config().panel(OrgsPanel::new(store.clone()).staff(staff));
    let wire = application
        .panel_serves()
        .into_iter()
        .fold(Loopback::new(grants), |wire, (tab, serve)| {
            wire.panel(tab, serve)
        })
        .shared();
    let local = Admin::new(Arc::new(Fixture::blog()), application);
    let remote = Admin::new(
        Arc::new(Fixture::blog()),
        config()
            .panel(OrgsPanel::late(Default::default()).staff(staff))
            .panels_through(Arc::clone(&wire)),
    );
    Halves {
        local,
        remote,
        wire,
    }
}

async fn send(
    admin: &Admin,
    who: &Who,
    method: &str,
    path: &str,
    form: &[(&str, &str)],
) -> (u16, String) {
    let submission = form
        .iter()
        .fold(Submission::new(), |s, (k, v)| s.with(*k, *v));
    let page = admin
        .dispatch(Principal::new(who), method, path, "", &submission)
        .await
        .unwrap_or_else(|e| panic!("{method} {path}: {e}"));
    let body = page
        .html()
        .or(page.location())
        .unwrap_or_default()
        .to_string();
    (page.status(), body)
}

#[tokio::test]
async fn the_tab_reads_alike_here_and_over_the_wire_and_each_level_holds_its_buttons() {
    let Some(url) = url() else {
        eprintln!("!! SKIPPED: set BROCANTH_TEST_DATABASE_URL");
        return;
    };
    static N: AtomicU32 = AtomicU32::new(0);
    let schema = format!(
        "brocanth_orgs_panel{}_{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    );
    let admin_db = Db::connect(&DbConfig::new(&url)).await.expect("connect");
    exec(&admin_db, &format!("CREATE SCHEMA {schema}")).await;
    let mut cfg = DbConfig::new(&url);
    cfg.search_path = vec![schema.clone()];
    let db = Db::connect(&cfg).await.expect("connect");
    let trail = Trail::with_store(Arc::new(MemoryStore::new()), 0);
    let store = OrgStore::new(db.clone())
        .with_journal(Arc::new(trail.clone()))
        .on_delete(Arc::new(drop_projects));
    store.migrate().await.unwrap();
    exec(
        &db,
        "CREATE TABLE projects (id bigserial PRIMARY KEY, org_id bigint NOT NULL, name text NOT NULL)",
    )
    .await;
    let ada = store.create("ada", "Acme").await.unwrap();
    let issued = store
        .invite(&ada, "bob@example.com", "member")
        .await
        .unwrap();
    store
        .accept(&issued.token, "bob", "bob@example.com")
        .await
        .unwrap();
    let carl = store
        .invite(&ada, "carl@example.com", "admin")
        .await
        .unwrap();
    let a = ada.org.id;
    exec(
        &db,
        &format!("INSERT INTO projects (org_id, name) VALUES ({a}, 'acme one')"),
    )
    .await;
    let h = halves(&store);
    let org = format!("/admin/orgs/{a}");

    // ---- Read: the list and the org, the same on both sides, no button.
    let reader = who("rae", &["orgs.read"]);
    for path in ["/admin/orgs", org.as_str()] {
        let here = send(&h.local, &reader, "GET", path, &[]).await;
        let there = send(&h.remote, &reader, "GET", path, &[]).await;
        assert_eq!(here, there, "{path}");
        assert_eq!(here.0, 200, "{path}: {}", here.1);
    }
    let (_, page) = send(&h.remote, &reader, "GET", &org, &[]).await;
    for shown in ["ada", "bob", "carl@example.com", "acme"] {
        assert!(page.contains(shown), "{shown}: {page}");
    }
    assert!(
        !page.contains("Change the role") && !page.contains("Revoke"),
        "{page}"
    );
    assert!(!page.contains("Delete Acme"), "{page}");
    // A reader's POST: the admin refuses it before the tab runs.
    let (status, _) = send(
        &h.remote,
        &reader,
        "POST",
        &format!("{org}/role"),
        &[("account", "bob"), ("role", "admin")],
    )
    .await;
    assert_eq!(status, 403);
    // A call by hand past the admin: the data side refuses it.
    let by_hand = serde_json::to_string(&OrgsCall::ChangeRole {
        org: a,
        account: "bob".into(),
        role: "owner".into(),
    })
    .unwrap();
    let refused = h
        .wire
        .send(&Principal::new(&reader), TAB, by_hand.clone())
        .await
        .expect_err("no orgs.edit");
    assert!(refused.contains("orgs.edit"), "{refused}");
    // Nobody: nothing.
    let stranger = who("eve", &["jobs.owner"]);
    assert_eq!(
        send(&h.remote, &stranger, "GET", "/admin/orgs", &[])
            .await
            .0,
        403
    );

    // ---- Edit: change a role and revoke, over the wire, under the staff
    // member's name; the last owner stays; no delete.
    let editor = who("sam", &["orgs.edit"]);
    let (_, page) = send(&h.remote, &editor, "GET", &org, &[]).await;
    assert!(
        page.contains("Change the role") && page.contains("Revoke"),
        "{page}"
    );
    assert!(
        !page.contains("Delete Acme"),
        "an editor sees no delete: {page}"
    );
    let (status, to) = send(
        &h.remote,
        &editor,
        "POST",
        &format!("{org}/role"),
        &[("account", "bob"), ("role", "admin")],
    )
    .await;
    assert_eq!((status, to.as_str()), (303, org.as_str()));
    let (_, page) = send(
        &h.remote,
        &editor,
        "POST",
        &format!("{org}/role"),
        &[("account", "ada"), ("role", "member")],
    )
    .await;
    assert!(
        page.contains("the organization would have no owner"),
        "{page}"
    );
    let id = carl.id.to_string();
    let (status, _) = send(
        &h.remote,
        &editor,
        "POST",
        &format!("{org}/revoke"),
        &[("invitation", id.as_str())],
    )
    .await;
    assert_eq!(status, 303);
    assert_eq!(store.invitations_of(a).await.unwrap(), []);
    let roles: Vec<(String, String)> = store
        .members_of(a)
        .await
        .unwrap()
        .into_iter()
        .map(|m| (m.account, m.role))
        .collect();
    assert_eq!(
        roles,
        [
            ("ada".to_string(), "owner".to_string()),
            ("bob".to_string(), "admin".to_string())
        ]
    );
    // An editor's delete, by hand through the admin: refused on the data
    // side, here and over the wire.
    for admin in [&h.local, &h.remote] {
        let (_, page) = send(
            admin,
            &editor,
            "POST",
            &format!("{org}/delete"),
            &[("confirm", "acme")],
        )
        .await;
        assert!(page.contains("orgs.owner"), "{page}");
    }
    let delete = serde_json::to_string(&OrgsCall::Delete {
        org: a,
        confirm: "acme".into(),
    })
    .unwrap();
    let refused = h
        .wire
        .send(&Principal::new(&editor), TAB, delete)
        .await
        .expect_err("no orgs.owner");
    assert!(refused.contains("orgs.owner"), "{refused}");
    assert!(store.org(a).await.unwrap().is_some());

    // ---- Owner: the delete, with the slug typed.
    let owner = who("olga", &["orgs.owner"]);
    let (_, page) = send(&h.remote, &owner, "GET", &org, &[]).await;
    assert!(page.contains("Delete Acme"), "{page}");
    let (_, page) = send(
        &h.remote,
        &owner,
        "POST",
        &format!("{org}/delete"),
        &[("confirm", "Acme")],
    )
    .await;
    assert!(page.contains("does not match"), "{page}");
    assert!(store.org(a).await.unwrap().is_some());
    let (status, to) = send(
        &h.remote,
        &owner,
        "POST",
        &format!("{org}/delete"),
        &[("confirm", "acme")],
    )
    .await;
    assert_eq!((status, to.as_str()), (303, "/admin/orgs"));
    assert_eq!(store.org(a).await.unwrap(), None);
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM projects")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(left, 0, "the hook ran");
    assert_eq!(send(&h.remote, &owner, "GET", &org, &[]).await.0, 404);

    // ---- The history: each staff change under the staff member's name.
    trail.flush().await.unwrap();
    let mut entries = trail
        .history("brocanth_orgs", &a.to_string())
        .await
        .unwrap();
    entries.sort_by_key(|e| e.id);
    let staff: Vec<(&str, &str)> = entries
        .iter()
        .filter(|e| e.source == "backoffice")
        .map(|e| (e.actor.as_deref().unwrap_or(""), e.label.as_str()))
        .collect();
    assert_eq!(
        staff,
        [
            ("sam", "Acme: role of bob from member to admin"),
            ("sam", "Acme: revoked the invitation of carl@example.com"),
            ("olga", "Acme: deleted acme"),
        ]
    );

    db.close().await;
    exec(&admin_db, &format!("DROP SCHEMA {schema} CASCADE")).await;
    admin_db.close().await;
}
