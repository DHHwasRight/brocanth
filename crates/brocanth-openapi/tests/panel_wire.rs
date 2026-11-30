//! The API tab's data contract (docs/backoffice.md §8.4, S9): each call and
//! answer survives JSON, both screens are the same in this process and over
//! the wire, and the data side checks the grant.
//!
//! The wire is `remote::Loopback`: it encodes each call as the backoffice
//! wire does, and checks it with the same `remote::authorize`.

#![cfg(feature = "admin")]

use std::sync::Arc;

use brocanth::routing::{Router, RouterBuilder, Verb};
use brocanth_admin::late::Late;
use brocanth_admin::panel::remote::{Grants, Loopback};
use brocanth_admin::policy::{policy_fn, Principal, Request};
use brocanth_admin::{Admin, AdminConfig, Fixture, Submission};
use brocanth_openapi::admin::{ApiAnswer, ApiCall, ApiList, ApiPanel, ApiRow};
use brocanth_openapi::{Schema, SpecBuilder};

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

fn document() -> brocanth_openapi::Document {
    let mut routes: RouterBuilder<&'static str> = Router::builder();
    routes.route("/posts", Verb::Get, "posts_index").unwrap();
    routes
        .route("/posts/{id}", Verb::Get, "posts_show")
        .unwrap();
    let router = routes.build().unwrap();
    SpecBuilder::new("Blog", "1.0.0")
        .routes_from_router(&router)
        .describe("/posts", Verb::Get, |op| {
            op.summary("List posts")
                .query_param("page", Schema::integer().minimum(1.0))
        })
        .build()
        .expect("a valid document")
}

fn both() -> (Admin, Admin) {
    let allow = || policy_fn(|_: &Principal<'_>, _: Request<'_>| true);
    let application = AdminConfig::new().panel(ApiPanel::new(Arc::new(document())));
    let wire = application
        .panel_serves()
        .into_iter()
        .fold(Loopback::new(grants), |wire, (tab, serve)| {
            wire.panel(tab, serve)
        })
        .shared();
    let local = Admin::new(Arc::new(Fixture::blog()), application.with_policy(allow()));
    // The backoffice's own cell stays empty: what its tab shows came over
    // the wire.
    let remote = Admin::new(
        Arc::new(Fixture::blog()),
        AdminConfig::new()
            .panel(ApiPanel::late(Late::new()))
            .panels_through(wire)
            .with_policy(allow()),
    );
    (local, remote)
}

async fn page(admin: &Admin, who: &Who, path: &str) -> String {
    admin
        .dispatch(Principal::new(who), "GET", path, "", &Submission::new())
        .await
        .map(|page| page.html().unwrap_or_default().to_string())
        .unwrap_or_else(|e| e.to_string())
}

#[test]
fn each_call_and_answer_survives_json() {
    for call in [ApiCall::List, ApiCall::Operation { id: "x".into() }] {
        let text = serde_json::to_string(&call).unwrap();
        assert_eq!(serde_json::from_str::<ApiCall>(&text).unwrap(), call);
    }
    let answer = ApiAnswer::List(ApiList {
        title: "Blog".into(),
        version: "1.0.0".into(),
        counted: "1 operation over 1 path".into(),
        servers: vec![],
        rows: vec![ApiRow {
            verb: "GET".into(),
            path: "/posts".into(),
            summary: "List posts".into(),
            operation_id: "posts_index".into(),
            tags: String::new(),
            deprecated: false,
        }],
    });
    let text = serde_json::to_string(&answer).unwrap();
    assert_eq!(serde_json::from_str::<ApiAnswer>(&text).unwrap(), answer);
}

#[test]
fn both_screens_are_the_same_over_the_wire_and_the_grant_is_checked() {
    brocanth_admin::rt::block_on(screens());
}

async fn screens() {
    let (local, remote) = both();
    let reader = who(&["api.read"]);
    // Refused first, so the backoffice keeps no list yet.
    let nobody = page(&remote, &who(&[]), "/admin/api").await;
    assert!(nobody.contains("could not be read"), "{nobody}");
    assert!(nobody.contains("api.read"), "{nobody}");

    let here = page(&local, &reader, "/admin/api").await;
    assert!(here.contains("List posts"), "{here}");
    assert_eq!(here, page(&remote, &reader, "/admin/api").await);
    let doc = document();
    let posts = doc
        .paths
        .iter()
        .find(|(path, _)| path == "/posts")
        .expect("/posts");
    let id = posts.1.operations[0].1.operation_id.clone();
    let path = format!("/admin/api/op/{id}");
    let one = page(&local, &reader, &path).await;
    assert!(one.contains("page"), "{one}");
    assert_eq!(one, page(&remote, &reader, &path).await);
}
