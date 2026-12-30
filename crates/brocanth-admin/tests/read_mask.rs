//! The read mask: a column `Policy::readable` refuses a viewer leaves no
//! trace on that viewer's screens, and cannot be sorted, filtered, faceted,
//! searched or named in `cols=` (docs/tanstack.md T126–T130).
//!
//! The rules here admit every row (`Pred::Always`), so a source that trusts
//! an always-true condition stands in for SQL: the in-memory fixture
//! refuses every condition, and a read mask changes no SQL. The Postgres
//! row rules are `brocanth-admin-model`'s tests.

use std::sync::Arc;

use async_trait::async_trait;
use brocanth_admin::data::{
    AdminData, AdminTransaction, DataError, ListRequest, Scope, Search, SharedData,
};
use brocanth_admin::policy::AllowAllUnsafeForDevelopment;
use brocanth_admin::row_policy::{Column, Entity, EntityPred, FieldMask, Ident, Policy, Pred};
use brocanth_admin::rt::block_on;
use brocanth_admin::{
    Admin, AdminConfig, AdminResource, Discovery, Fixture, ModelDescriptor, PrimaryKey, Principal,
    RegistryEntry, Row, Submission, Value,
};
use brocanth_test::Html;

/// Who asks: a member of staff who reads every column, or one who does not
/// read the numbers, the body and the dates.
pub struct Staff {
    all: bool,
}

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

/// Every row, every write; the read mask depends on who asks.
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
            false => FieldMask::except([Col::Body, Col::Published, Col::Views, Col::PublishedAt]),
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

/// The fixture, running each condition as "every row": every rule of
/// [`Masked`] is `Pred::Always`, and the fixture finds a row by its key
/// itself.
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

fn admin_over(fixture: Arc<Fixture>, hide_key: bool) -> Admin {
    let source: SharedData = Arc::new(Trusting(fixture));
    Admin::new(
        source,
        AdminConfig::new()
            .at("/admin")
            .discovering(Discovery::new().under("blog::models"))
            .with_policy(AllowAllUnsafeForDevelopment)
            .model("post", |m| m.filterable(["published", "views"]))
            .resource(Posts {
                policy: Masked { hide_key },
            }),
    )
}

fn admin() -> Admin {
    admin_over(Arc::new(Fixture::blog()), false)
}

const MASKED: Staff = Staff { all: false };
const READER: Staff = Staff { all: true };

/// `GET {path}?{query}` for `who`: the status and the page.
fn get(admin: &Admin, who: &'static Staff, path: &str, query: &str) -> (u16, String) {
    let response =
        block_on(admin.dispatch(Principal::new(who), "GET", path, query, &Submission::new()))
            .unwrap();
    (
        response.status(),
        response.html().unwrap_or_default().to_string(),
    )
}

/// The page for `who`, without its `<style>` and `<script>` elements: the
/// admin's own stylesheet and scripts are the same for every viewer.
fn page(admin: &Admin, who: &'static Staff, path: &str, query: &str) -> String {
    let (status, html) = get(admin, who, path, query);
    assert_eq!(status, 200, "GET {path}?{query}");
    let mut html = html;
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

/// The titles of the list's rows, in order.
fn titles(html: &str) -> Vec<String> {
    let page = Html::new(html);
    let headers: Vec<String> = page.tags("th").iter().map(|th| th.text()).collect();
    // An empty list draws no table.
    let Some(column) = headers.iter().position(|h| h.contains("Title")) else {
        return Vec::new();
    };
    page.tags("tr")
        .iter()
        .filter(|row| {
            row.attr("id")
                .is_some_and(|id| id.starts_with("admin-row-"))
        })
        .filter_map(|row| {
            row.html()
                .tags("td")
                .get(column)
                .map(|cell| cell.text().trim().to_string())
        })
        .collect()
}

/// Every trace a masked column could leave: its name in a header, a field,
/// a link or a box, and the values the fixture holds in it.
fn assert_no_trace(html: &str) {
    for trace in [
        "views",
        "Views",
        "published",
        "Published",
        "Body",
        "\"body\"",
        "body=",
        ":body",
        "1843",
        "Notes.",
        "A0 and after",
    ] {
        assert!(!html.contains(trace), "`{trace}` is on the page:\n{html}");
    }
}

#[test]
fn a_viewer_without_read_on_a_column_sees_no_trace_of_it_in_the_list() {
    let admin = admin();
    let html = page(&admin, &MASKED, "/admin/post", "");
    assert_no_trace(&html);
    assert_eq!(titles(&html), ["On the Analytical Engine", "Compilers"]);

    // A viewer with read sees each column, its facet and its values.
    let html = page(&admin, &READER, "/admin/post", "");
    for trace in ["Views", "1843", "name=\"published\"", "Notes."] {
        assert!(html.contains(trace), "`{trace}` is missing:\n{html}");
    }
}

#[test]
fn a_masked_column_cannot_be_named_in_cols_sorted_filtered_faceted_or_searched() {
    let admin = admin();
    let default = titles(&page(&admin, &MASKED, "/admin/post", ""));

    // Each query names a masked column. For the viewer without read, each
    // is dropped as an unknown name is (T56, T128): the same rows, in the
    // same order, and no trace. For the viewer with read, each one acts.
    let cases: [(&str, &[&str]); 6] = [
        ("sort=views", &["Compilers", "On the Analytical Engine"]),
        ("sort=-views", &["On the Analytical Engine", "Compilers"]),
        (
            "sort=views&dir=asc",
            &["Compilers", "On the Analytical Engine"],
        ),
        ("views__ge=100", &["On the Analytical Engine"]),
        ("published=false", &["Compilers"]),
        (
            "cols=views,title",
            &["On the Analytical Engine", "Compilers"],
        ),
    ];
    for (query, read) in cases {
        let html = page(&admin, &MASKED, "/admin/post", query);
        let shown: Vec<String> = titles(&html)
            .into_iter()
            .filter(|t| !t.is_empty())
            .collect();
        assert_eq!(shown, default, "{query}: the masked viewer's rows moved");
        // The query echoes into the links as the viewer typed it, as an
        // unknown key does; the page draws nothing of the column itself.
        let html = html.replace(query, "");
        assert_no_trace(&html);

        let html = page(&admin, &READER, "/admin/post", query);
        assert_eq!(titles(&html), read, "{query}: the reader's rows");
    }

    // The search box searches the readable text columns only: "after" is
    // in a masked body, so it matches nothing for the masked viewer.
    let html = page(&admin, &MASKED, "/admin/post", "q=after");
    assert!(titles(&html).is_empty(), "the body is not searched");
    let html = page(&admin, &READER, "/admin/post", "q=after");
    assert_eq!(titles(&html), ["Compilers"], "the reader searches the body");
}

#[test]
fn a_facet_counts_nothing_by_a_masked_column() {
    let admin = admin();
    let html = page(&admin, &READER, "/admin/post", "");
    assert!(html.contains("(1)"), "the reader's facet counts:\n{html}");
    let html = page(&admin, &MASKED, "/admin/post", "published=true");
    assert!(
        !html.contains("(1)"),
        "no count by a masked column:\n{html}"
    );
}

#[test]
fn the_detail_and_the_edit_form_leave_a_masked_column_out() {
    let admin = admin();
    for path in ["/admin/post/1", "/admin/post/1/edit"] {
        let html = page(&admin, &MASKED, path, "");
        assert!(html.contains("On the Analytical Engine"), "{path}");
        assert_no_trace(&html);
        let html = page(&admin, &READER, path, "");
        assert!(html.contains("1843"), "{path}: the reader sees the views");
    }
}

#[test]
fn a_save_by_a_masked_viewer_keeps_the_masked_column_as_it_was() {
    let fixture = Arc::new(Fixture::blog());
    let admin = admin_over(Arc::clone(&fixture), false);

    // The masked column is writable here, but it is not on the form: a
    // value sent for it is not a field of the form, and is not written.
    let sent = Submission::from_pairs([
        ("title", "Renamed"),
        ("author_id", "1"),
        ("views", "5"),
        ("body", ""),
    ]);
    let response =
        block_on(admin.dispatch(Principal::new(&MASKED), "POST", "/admin/post/1", "", &sent))
            .unwrap();
    assert_eq!(response.status(), 303, "{:?}", response.html());

    let html = page(&admin, &READER, "/admin/post/1", "");
    assert!(html.contains("Renamed"), "the title was saved");
    assert!(html.contains("1843"), "the views were kept:\n{html}");
    assert!(html.contains("Notes."), "the body was kept:\n{html}");
}

#[test]
fn a_mask_that_hides_the_key_shuts_every_screen() {
    let admin = admin_over(Arc::new(Fixture::blog()), true);
    for path in ["/admin/post", "/admin/post/1", "/admin/post/1/edit"] {
        let (status, html) = get(&admin, &READER, path, "");
        assert_eq!(status, 403, "{path}");
        assert!(!html.contains("Analytical"), "{path}");
    }
}

#[test]
fn the_index_counts_only_the_columns_a_viewer_may_read() {
    let admin = admin();
    // `post` has seven columns; the mask hides four of them from MASKED.
    // A count of every column would say how many it hides (T132).
    let masked = page(&admin, &MASKED, "/admin", "");
    assert!(masked.contains("3 columns"), "{masked}");
    assert!(!masked.contains("7 columns"), "{masked}");
    let reader = page(&admin, &READER, "/admin", "");
    assert!(reader.contains("7 columns"), "{reader}");
}

/// [`admin`], with the SQL `date` column `published_at` filterable too
/// (docs/tanstack.md T139).
fn admin_with_days() -> Admin {
    let source: SharedData = Arc::new(Trusting(Arc::new(Fixture::blog())));
    Admin::new(
        source,
        AdminConfig::new()
            .at("/admin")
            .discovering(Discovery::new().under("blog::models"))
            .with_policy(AllowAllUnsafeForDevelopment)
            .model("post", |m| {
                m.filterable(["published", "views", "published_at"])
            })
            .resource(Posts {
                policy: Masked { hide_key: false },
            }),
    )
}

#[test]
fn a_masked_sql_date_column_draws_no_range_and_filters_nothing() {
    let admin = admin_with_days();
    let default = titles(&page(&admin, &MASKED, "/admin/post", ""));
    assert_eq!(default, ["On the Analytical Engine", "Compilers"]);

    // The reader gets the two day fields, and each end acts.
    let html = page(&admin, &READER, "/admin/post", "");
    assert!(html.contains("name=\"published_at__ge\""), "{html}");
    for (query, read) in [
        (
            "published_at__ge=1843-10-01",
            &["On the Analytical Engine"][..],
        ),
        ("published_at__ge=1843-10-02", &[]),
        ("published_at__lt=1843-10-01", &[]),
    ] {
        let html = page(&admin, &READER, "/admin/post", query);
        assert_eq!(titles(&html), read, "{query}: the reader's rows");

        // The masked viewer: no field, the same rows, and no trace.
        let html = page(&admin, &MASKED, "/admin/post", query);
        assert_eq!(titles(&html), default, "{query}: the masked viewer's rows");
        let html = html.replace(query, "");
        assert_no_trace(&html);
        assert!(!html.contains("published_at"), "{query}:\n{html}");
    }
}
