//! The realtime tab's data contract (docs/backoffice.md §8.4, S9): the call
//! and its answer survive JSON, the screen is the same in this process and
//! over the wire, and the data side checks the grant.
//!
//! The wire is `remote::Loopback`: it encodes each call as the backoffice
//! wire does, and checks it with the same `remote::authorize`.

#![cfg(feature = "admin")]

use std::sync::Arc;

use brocanth_admin::panel::remote::{Grants, Loopback};
use brocanth_admin::policy::{policy_fn, Principal, Request};
use brocanth_admin::{Admin, AdminConfig, Fixture, Submission};
use brocanth_realtime::admin::{FallbackView, RealtimeCall, RealtimePanel, RealtimeView};
use brocanth_realtime::Broker;

struct Who(Grants);

fn who(permissions: &[&str]) -> Who {
    Who(Grants {
        superuser: false,
        permissions: permissions.iter().map(|p| p.to_string()).collect(),
    })
}

fn grants(principal: &Principal<'_>) -> Grants {
    principal
        .downcast::<Who>()
        .map(|who| who.0.clone())
        .unwrap_or_default()
}

fn both() -> (Admin, Admin) {
    let allow = || policy_fn(|_: &Principal<'_>, _: Request<'_>| true);
    let application = AdminConfig::new().panel(RealtimePanel::new(Broker::new()));
    let wire = application
        .panel_serves()
        .into_iter()
        .fold(Loopback::new(grants), |wire, (tab, serve)| {
            wire.panel(tab, serve)
        })
        .shared();
    let local = Admin::new(Arc::new(Fixture::blog()), application.with_policy(allow()));
    let remote = Admin::new(
        Arc::new(Fixture::blog()),
        AdminConfig::new()
            .panel(RealtimePanel::new(Broker::new()))
            .panels_through(wire)
            .with_policy(allow()),
    );
    (local, remote)
}

async fn page(admin: &Admin, who: &Who) -> String {
    admin
        .dispatch(
            Principal::new(who),
            "GET",
            "/admin/realtime",
            "",
            &Submission::new(),
        )
        .await
        .expect("a page")
        .html()
        .unwrap_or_default()
        .to_string()
}

#[test]
fn the_call_and_its_answer_survive_json() {
    let text = serde_json::to_string(&RealtimeCall::Read).unwrap();
    assert_eq!(
        serde_json::from_str::<RealtimeCall>(&text).unwrap(),
        RealtimeCall::Read
    );
    let view = RealtimeView {
        replica: "web-1".into(),
        clients: 2,
        subscriptions: 3,
        topics: 1,
        indexed: 2,
        scanned: 1,
        never: 0,
        fallbacks: vec![FallbackView {
            topic: "post".into(),
            reason: "a disjunction".into(),
            subscribers: 1,
        }],
        more: 0,
    };
    let text = serde_json::to_string(&view).unwrap();
    assert_eq!(serde_json::from_str::<RealtimeView>(&text).unwrap(), view);
}

#[tokio::test]
async fn the_screen_is_the_same_over_the_wire_and_the_grant_is_checked() {
    let (local, remote) = both();
    let reader = who(&["realtime.read"]);
    let here = page(&local, &reader).await;
    let there = page(&remote, &reader).await;
    assert!(here.contains("Nothing is subscribed"), "{here}");
    assert_eq!(here, there);

    // No grant: the data side refuses, and the screen says it could not
    // read the broker.
    let nobody = page(&remote, &who(&[])).await;
    assert!(nobody.contains("could not be read"), "{nobody}");
    assert!(nobody.contains("realtime.read"), "{nobody}");
}
