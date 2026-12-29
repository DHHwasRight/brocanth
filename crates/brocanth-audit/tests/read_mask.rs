//! The history under the read mask (docs/tanstack.md T131): a column
//! `Policy::readable` hides from a viewer leaves no trace on that viewer's
//! history tab, in this process or in the answer of the tab's data
//! contract, and an update that changed only such a column is not shown.
//!
//! The rules admit every row (`Pred::Always`), so a source that trusts an
//! always-true condition stands in for SQL, as in brocanth-admin's
//! `tests/read_mask.rs`.

use std::sync::Arc;

use async_trait::async_trait;
use brocanth_admin::data::{
    AdminData, AdminTransaction, DataError, ListRequest, Scope, Search, SharedData,
};
use brocanth_admin::panel::remote::{Grants, Loopback};
use brocanth_admin::policy::AllowAllUnsafeForDevelopment;
use brocanth_admin::row_policy::{Column, Entity, EntityPred, FieldMask, Ident, Policy, Pred};
use brocanth_admin::rt::block_on;
use brocanth_admin::{
    Admin, AdminConfig, AdminResource, Discovery, Fixture, ModelDescriptor, PrimaryKey, Principal,
    RegistryEntry, Row, Submission, Value,
};
use brocanth_audit::admin::AuditPanel;
use brocanth_audit::{Entry, Field, Kind, MemoryStore, Query, Trail};

/// Who asks: a member of staff who reads every column, or one who does not
/// read `views`.
pub struct Staff {
    all: bool,
}

const MASKED: Staff = Staff { all: false };
const READER: Staff = Staff { all: true };

/// The columns of the fixture's `post` table.
#[allow(missing_docs)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Col {
    Id,
    Title,
    Body,
    AuthorId,
    Published,
    Views,
    PublishedAt,
}

impl Column for Col {
    const ALL: &'static [Self] = &[
        Col::Id,
        Col::Title,
        Col::Body,
        Col::AuthorId,
        Col::Published,
        Col::Views,
        Col::PublishedAt,
    ];
    fn name(&self) -> &'static str {
        match self {
            Col::Id => "id",
            Col::Title => "title",
            Col::Body => "body",
            Col::AuthorId => "author_id",
            Col::Published => "published",
            Col::Views => "views",
            Col::PublishedAt => "published_at",
        }
    }
}

/// The fixture's `post` table.
pub struct PostTable;

impl Entity for PostTable {
    type Column = Col;
    const TABLE: Ident = Ident::must("post");
    const PRIMARY_KEY: Col = Col::Id;
}

/// Every row, every write but the key; `views` is read by `all` only.
pub struct Masked {
    hide_key: bool,
}

impl Policy for Masked {
    type Entity = PostTable;
    type Subject = Staff;
    fn list(&self, _: &Staff) -> EntityPred<PostTable> {
        Pred::Always
    }
    fn update(&self, _: &Staff) -> EntityPred<PostTable> {
        Pred::Always
    }
    fn writable(&self, _: &Staff) -> FieldMask<Col> {
        FieldMask::except([Col::Id])
    }
    fn readable(&self, who: &Staff) -> FieldMask<Col> {
        if self.hide_key {
            return FieldMask::except([Col::Id]);
        }
        match who.all {
            true => FieldMask::all(),
            false => FieldMask::except([Col::Views]),
        }
    }
}

/// The `post` model, under [`Masked`].
pub struct Posts {
    policy: Masked,
}

impl AdminResource for Posts {
    type Entity = PostTable;
    type Subject = Staff;
    type Policy = Masked;
    const MODEL: &'static str = "post";
    fn policy(&self) -> &Masked {
        &self.policy
    }
}

/// The fixture, running each condition as "every row".
struct Trusting(Arc<Fixture>);

fn trust(_: Scope<'_>) -> Scope<'static> {
    Scope::Unscoped
}

#[async_trait]
impl AdminData for Trusting {
    fn registry(&self) -> Vec<RegistryEntry> {
        self.0.registry()
    }
    async fn count(
        &self,
        model: &ModelDescriptor,
        search: Search<'_>,
        scope: Scope<'_>,
    ) -> Result<usize, DataError> {
        self.0.count(model, search, trust(scope)).await
    }
    async fn list(&self, request: ListRequest<'_>) -> Result<Vec<Row>, DataError> {
        self.0
            .list(ListRequest {
                scope: trust(request.scope),
                ..request
            })
            .await
    }
    async fn fetch(
        &self,
        model: &ModelDescriptor,
        key: &PrimaryKey,
        scope: Scope<'_>,
    ) -> Result<Option<Row>, DataError> {
        self.0.fetch(model, key, trust(scope)).await
    }
    async fn insert(
        &self,
        model: &ModelDescriptor,
        values: &[(String, Value)],
    ) -> Result<PrimaryKey, DataError> {
        self.0.insert(model, values).await
    }
    async fn update(
        &self,
        model: &ModelDescriptor,
        key: &PrimaryKey,
        values: &[(String, Value)],
        scope: Scope<'_>,
    ) -> Result<u64, DataError> {
        self.0.update(model, key, values, trust(scope)).await
    }
    async fn delete(
        &self,
        model: &ModelDescriptor,
        key: &PrimaryKey,
        scope: Scope<'_>,
    ) -> Result<u64, DataError> {
        self.0.delete(model, key, trust(scope)).await
    }
    async fn begin(&self) -> Result<Box<dyn AdminTransaction + '_>, DataError> {
        self.0.begin().await
    }
}

fn config(hide_key: bool) -> AdminConfig {
    AdminConfig::new()
        .at("/admin")
        .discovering(Discovery::new().under("blog::models"))
        .with_policy(AllowAllUnsafeForDevelopment)
        .resource(Posts {
            policy: Masked { hide_key },
        })
}

fn admin_over(trail: &Trail, hide_key: bool) -> Admin {
    let source: SharedData = Arc::new(Trusting(Arc::new(Fixture::blog())));
    Admin::new(
        source,
        brocanth_audit::admin::install_with(config(hide_key), trail.clone()).action(
            brocanth_admin::actions::BulkAction::set("reset", "Reset views", [("views", 0_i64)]),
        ),
    )
}

fn trail() -> Trail {
    Trail::with_store(Arc::new(MemoryStore::new()), 0)
}

/// The history page for `who`, without its `<style>` and `<script>`
/// elements, which are the same for every viewer.
fn history(admin: &Admin, who: &'static Staff, query: &str) -> String {
    let response = block_on(admin.dispatch(
        Principal::new(who),
        "GET",
        "/admin/history",
        query,
        &Submission::new(),
    ))
    .unwrap();
    assert_eq!(response.status(), 200, "{query}");
    let mut html = response.html().unwrap_or_default().to_string();
    for tag in ["style", "script"] {
        let open = format!("<{tag}");
        let close = format!("</{tag}>");
        while let Some(start) = html.find(&open) {
            let end = html[start..]
                .find(&close)
                .map_or(html.len(), |at| start + at + close.len());
            html.replace_range(start..end, "");
        }
    }
    html
}

fn update(row: &str, label: &str, fields: Vec<Field>) -> Entry {
    Entry {
        id: 0,
        at: 0,
        actor: Some("ada".into()),
        source: "admin".into(),
        table: "post".into(),
        row: row.into(),
        label: label.into(),
        kind: Kind::Updated,
        fields,
    }
}

fn changed(name: &str, before: &str, after: &str) -> Field {
    Field {
        name: name.into(),
        before: Some(before.into()),
        after: Some(after.into()),
    }
}

/// Post 1: a title and `views` changed, under a label built from `views`.
/// Post 2: only `views` changed.
fn record(trail: &Trail) {
    trail.record(update(
        "1",
        "Seen 731904 times",
        vec![
            changed("title", "Engine", "Analytical Engine"),
            changed("views", "731903", "731904"),
        ],
    ));
    trail.record(update("2", "", vec![changed("views", "55501", "55502")]));
}

/// What a viewer without read on `views` must not find: its name, its
/// values, the label built from it, and the entry that changed it alone.
fn assert_no_trace(html: &str) {
    for trace in [
        "views", "731903", "731904", "55501", "55502", "Seen ", "row=2",
    ] {
        assert!(!html.contains(trace), "`{trace}` leaked:\n{html}");
    }
}

#[test]
fn a_masked_column_leaves_no_trace_on_the_history_tab() {
    let trail = trail();
    let admin = admin_over(&trail, false);
    record(&trail);

    for query in ["", "table=post", "table=post&row=1", "table=post&row=2"] {
        assert_no_trace(&history(&admin, &MASKED, query));
    }
    // The visible part of post 1's change still shows.
    let masked = history(&admin, &MASKED, "");
    assert!(masked.contains("Analytical Engine"), "{masked}");
    let alone = history(&admin, &MASKED, "table=post&row=2");
    assert!(alone.contains("No changes recorded."), "{alone}");

    // A viewer with read sees each name, each value and the label.
    let reader = history(&admin, &READER, "");
    for trace in ["views", "731903", "731904", "55502", "Seen 731904 times"] {
        assert!(reader.contains(trace), "`{trace}` is missing:\n{reader}");
    }
}

#[test]
fn a_page_thinned_by_the_mask_is_filled_from_older_changes() {
    let trail = trail();
    let admin = admin_over(&trail, false);
    trail.record(update(
        "1",
        "",
        vec![changed("title", "Old", "Oldest title")],
    ));
    for n in 0..60 {
        trail.record(update("2", "", vec![changed("views", "1", &n.to_string())]));
    }
    // Sixty hidden updates, then one visible: the first page shows the
    // visible one, and no link says more pages exist.
    let page = history(&admin, &MASKED, "");
    assert!(page.contains("Oldest title"), "{page}");
    assert!(!page.contains("Older changes"), "{page}");
    assert!(!page.contains("views"), "{page}");
}

#[test]
fn a_model_whose_key_the_mask_hides_shows_no_entry() {
    let trail = trail();
    let admin = admin_over(&trail, true);
    record(&trail);
    let page = history(&admin, &READER, "");
    assert!(page.contains("No changes recorded."), "{page}");
    assert!(!page.contains("Analytical"), "{page}");
}

#[tokio::test]
async fn the_data_contract_answers_without_a_masked_column() {
    let trail = trail();
    record(&trail);
    let application = config(false).panel(AuditPanel::new(trail.clone()));
    let grants = |_: &Principal<'_>| Grants {
        superuser: true,
        permissions: Vec::new(),
    };
    let wire = application
        .panel_serves()
        .into_iter()
        .fold(Loopback::new(grants), |wire, (tab, serve)| {
            wire.panel(tab, serve)
        })
        .rows(config(false).into_row_check())
        .shared();
    let call = serde_json::to_string(&Query::recent()).unwrap();

    // The bytes of the answer the application sends.
    let masked = wire
        .send(&Principal::new(&MASKED), "history", call.clone())
        .await
        .expect("an answer");
    assert_no_trace(&masked);
    assert!(masked.contains("Analytical Engine"), "{masked}");
    let reader = wire
        .send(&Principal::new(&READER), "history", call)
        .await
        .expect("an answer");
    for trace in ["views", "731904", "55502", "Seen 731904 times"] {
        assert!(reader.contains(trace), "`{trace}` is missing: {reader}");
    }
}

#[test]
fn a_column_its_author_may_write_but_not_read_is_journaled_with_no_value_before() {
    let trail = trail();
    let admin = admin_over(&trail, false);
    let done = block_on(admin.dispatch(
        Principal::new(&MASKED),
        "POST",
        "/admin/post/actions",
        "",
        &Submission::from_urlencoded("action=reset&confirm=yes&pk=1"),
    ))
    .unwrap();
    assert_eq!(done.status(), 303, "{:?}", done.html());
    let entries = block_on(trail.find(&Query::recent())).unwrap();
    assert_eq!(entries.len(), 1, "{entries:?}");
    // The author's read mask took `views` out of the row before the write:
    // its value before is not known, and none is recorded.
    assert_eq!(
        entries[0].fields,
        [Field {
            name: "views".into(),
            before: None,
            after: Some("0".into()),
        }]
    );
    // The history claims no "empty" before it.
    let reader = history(&admin, &READER, "");
    assert!(reader.contains("views: set to"), "{reader}");
    assert!(!reader.contains("empty"), "{reader}");
    // And its author, who may not read `views`, sees no trace of it.
    assert_no_trace(&history(&admin, &MASKED, ""));
}
