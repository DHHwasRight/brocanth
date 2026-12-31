//! A model form over a real table, under a policy (docs/form-builder.md
//! §4.9 and §4.10; FB11, FB22, FB32).
//!
//! The write is the one a page makes: the admission under the policy's
//! `update` rule, the witness spent on the write, the write mask checked
//! against the columns that change, and the model's own rules on the save.
//!
//! Each database test runs in a Postgres schema of its own
//! (`Harness::isolated`) and skips, saying so, when neither
//! `BROCANTH_MODEL_TEST_POSTGRES` nor `BROCANTH_TEST_DATABASE_URL` names a
//! server. `mise run database brocanth-forms` runs them.

#![allow(missing_docs)]

use brocanth_forms::model::pairs;
use brocanth_forms::views::AutoForm;
use brocanth_forms::{read, read_locked, Form, Lock};
use brocanth_model::testing::Harness;
use brocanth_model::{Tracked, Write as _};
use brocanth_policy::{
    Column, Dialect, Entity, EntityPred, FieldMask, Ident, MaskViolation, Policy, Pred,
};
use brocanth_test::{Form as PageForm, Html};
use rsx::Template as _;
use sea_orm::{
    ColumnTrait, ConnectionTrait, DatabaseConnection, DbErr, EntityTrait, QueryFilter, QuerySelect,
    Set, TransactionTrait,
};
use zod::{Entry, Input};

pub mod post {
    use brocanth_model::prelude::*;

    #[brocanth_model::validates(
        title(presence, length(min = 3, max = 120)),
        slug(presence, uniqueness)
    )]
    #[sea_orm::model]
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "post")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i32,
        pub author_id: i32,
        pub title: String,
        #[sea_orm(unique)]
        pub slug: String,
        pub body: String,
        pub published: bool,
        pub notes: String,
    }
}

/// The form: the columns a person may edit on this screen, and no other.
/// `id` and `author_id` are columns of the model and not fields here, so
/// no body can set them through this form.
#[derive(Entry, Form, Clone, Debug, PartialEq)]
#[form(model = post::Entity, submit = "Save the post")]
pub struct PostForm {
    #[text(min = 3, max = 120)]
    #[label("Title")]
    pub title: String,
    #[text(min = 1, max = 60, slug)]
    #[label("Slug")]
    pub slug: String,
    #[text(min = 1)]
    #[form(widget = "textarea")]
    pub body: String,
    #[label("Published")]
    pub published: bool,
    #[label("Notes")]
    pub notes: String,
}

// -- the policy -------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PostColumn {
    Id,
    AuthorId,
    Title,
    Slug,
    Body,
    Published,
    Notes,
}

impl Column for PostColumn {
    const ALL: &'static [Self] = &[
        Self::Id,
        Self::AuthorId,
        Self::Title,
        Self::Slug,
        Self::Body,
        Self::Published,
        Self::Notes,
    ];

    fn name(&self) -> &'static str {
        match self {
            Self::Id => "id",
            Self::AuthorId => "author_id",
            Self::Title => "title",
            Self::Slug => "slug",
            Self::Body => "body",
            Self::Published => "published",
            Self::Notes => "notes",
        }
    }
}

pub struct PostTable;

impl Entity for PostTable {
    type Column = PostColumn;
    const TABLE: Ident = Ident::must("post");
    const PRIMARY_KEY: Self::Column = PostColumn::Id;
}

#[derive(Clone, Copy, Debug)]
pub enum Role {
    /// Writes the words of their own posts; does not publish; does not
    /// read the editors' notes.
    Author,
    /// Fixes the body of any post, and nothing else.
    Proofreader,
    /// Everything but the key and the owner.
    Admin,
}

pub struct Who {
    id: i64,
    role: Role,
}

const AUTHOR: Who = Who {
    id: 1,
    role: Role::Author,
};
const PROOFREADER: Who = Who {
    id: 5,
    role: Role::Proofreader,
};
const ADMIN: Who = Who {
    id: 9,
    role: Role::Admin,
};

pub struct PostPolicy;

impl Policy for PostPolicy {
    type Entity = PostTable;
    type Subject = Who;

    fn list(&self, who: &Who) -> EntityPred<PostTable> {
        match who.role {
            Role::Author => Pred::eq(PostColumn::AuthorId, who.id),
            Role::Proofreader | Role::Admin => Pred::Always,
        }
    }

    fn update(&self, who: &Who) -> EntityPred<PostTable> {
        self.list(who)
    }

    fn writable(&self, who: &Who) -> FieldMask<PostColumn> {
        match who.role {
            Role::Author => {
                FieldMask::only([PostColumn::Title, PostColumn::Slug, PostColumn::Body])
            }
            Role::Proofreader => FieldMask::only([PostColumn::Body]),
            Role::Admin => FieldMask::except([PostColumn::Id, PostColumn::AuthorId]),
        }
    }

    fn readable(&self, who: &Who) -> FieldMask<PostColumn> {
        match who.role {
            Role::Admin => FieldMask::all(),
            Role::Author | Role::Proofreader => FieldMask::except([PostColumn::Notes]),
        }
    }
}

/// The lock a page builds for `who` on `row`: the write mask for an
/// update, and the read mask.
fn lock_for(who: &Who, row: &post::Model) -> Lock<PostForm> {
    Lock::new(&PostPolicy.writable(who), &PostForm::from_model(row))
        .readable(&PostPolicy.readable(who))
}

// -- the write --------------------------------------------------------------

#[derive(Debug)]
enum Failed {
    /// The policy admits no such row for this subject.
    Denied,
    /// The write mask refused a column the write changes.
    Mask(MaskViolation),
    /// The model's rules refused the row.
    Model(brocanth_model::Error),
    /// Read only by `Debug`, in the message of a test that fails.
    #[allow(dead_code)]
    Db(DbErr),
}

impl From<DbErr> for Failed {
    fn from(e: DbErr) -> Self {
        Failed::Db(e)
    }
}

/// What a page does after the read: admit the row under the policy, spend
/// the witness, apply the form's columns, check the mask against what
/// changes, and save through the model's hooks.
async fn save(
    db: &DatabaseConnection,
    who: &Who,
    id: i32,
    form: PostForm,
    lock: &Lock<PostForm>,
) -> Result<post::Model, Failed> {
    let admission = PostPolicy
        .update(who)
        .admission::<PostTable>(Dialect::Postgres, i64::from(id))
        .expect("the rule compiles");
    let txn = db.begin().await?;
    let row = post::Entity::find()
        .filter(post::Column::Id.eq(id))
        .filter(brocanth_model::policy::condition(admission.condition()))
        .lock_exclusive()
        .one(&txn)
        .await?;
    let verified = admission
        .resolve(usize::from(row.is_some()))
        .map_err(|_| Failed::Denied)?;
    // The write is the model's own, so its hooks and rules run: the
    // witness gives up its condition here, and the row lock taken under
    // that condition guards the write until the commit.
    let (_id, _condition) = verified.release();
    let mut tracked = Tracked::load(row.expect("admitted"));
    form.apply(&mut tracked, lock);
    // The enforcement: the lock only hides a control.
    PostPolicy
        .writable(who)
        .check(tracked.changed())
        .map_err(Failed::Mask)?;
    let saved = tracked.save(&txn).await.map_err(Failed::Model)?;
    txn.commit().await?;
    Ok(saved)
}

// -- the table --------------------------------------------------------------

macro_rules! or_skip {
    ($made:expr) => {
        match $made {
            Some(harness) => harness,
            None => {
                brocanth_model::testing::skipped(
                    "no Postgres server; set BROCANTH_MODEL_TEST_POSTGRES or \
                     BROCANTH_TEST_DATABASE_URL to run this",
                );
                return;
            }
        }
    };
}

/// A schema of its own, with the `post` table.
async fn table() -> Option<Harness> {
    let harness = Harness::isolated().await.expect("a schema")?;
    harness
        .conn()
        .execute_unprepared(
            "CREATE TABLE post (
                id serial PRIMARY KEY,
                author_id integer NOT NULL,
                title text NOT NULL,
                slug text NOT NULL UNIQUE,
                body text NOT NULL,
                published boolean NOT NULL,
                notes text NOT NULL
            )",
        )
        .await
        .expect("the table");
    Some(harness)
}

/// A published post by the author, with the editors' notes.
async fn seed(db: &DatabaseConnection, slug: &str) -> post::Model {
    post::ActiveModel {
        author_id: Set(1),
        title: Set("A first post".into()),
        slug: Set(slug.into()),
        body: Set("Hello".into()),
        published: Set(true),
        notes: Set("internal only".into()),
        ..Default::default()
    }
    .insert_checked(db)
    .await
    .expect("seed")
}

async fn stored(db: &DatabaseConnection, id: i32) -> post::Model {
    post::Entity::find_by_id(id)
        .one(db)
        .await
        .expect("read")
        .expect("the row")
}

// -- the tests --------------------------------------------------------------

#[tokio::test]
async fn an_edit_form_shows_the_stored_values() {
    let harness = or_skip!(table().await);
    let row = seed(harness.conn(), "first").await;

    let form = PostForm::edit(&PostForm::from_model(&stored(harness.conn(), row.id).await));
    assert_eq!(form.title().value(), "A first post");
    assert_eq!(form.slug().value(), "first");
    assert_eq!(form.body().value(), "Hello");
    assert_eq!(form.published().value(), "on", "a ticked box");
    assert_eq!(form.notes().value(), "internal only");
}

#[tokio::test]
async fn a_good_post_writes_only_the_form_columns() {
    let harness = or_skip!(table().await);
    let db = harness.conn();
    let row = seed(db, "first").await;

    // `author_id` and `id` are real columns, but not fields of the form:
    // mass assignment through an extra key. The admin may write every
    // column but those two, and still the form cannot.
    let lock = lock_for(&ADMIN, &row);
    assert!(lock.locked().is_empty(), "the admin may change every field");
    let body = "title=A+new+title&slug=first&body=Changed&notes=internal+only&author_id=99&id=77";
    let form = read_locked::<PostForm>(Input::form(body), &lock).expect("every rule passes");
    let saved = save(db, &ADMIN, row.id, form, &lock).await.expect("saved");

    assert_eq!(saved.title, "A new title");
    assert_eq!(saved.body, "Changed");
    assert!(
        !saved.published,
        "an unticked box is false, and the admin may"
    );
    let again = stored(db, row.id).await;
    assert_eq!(again.author_id, 1, "an extra key never reaches a column");
    assert_eq!(again.id, row.id);
    assert_eq!(again, saved);
}

#[tokio::test]
async fn a_uniqueness_error_comes_back_beside_its_field_with_the_input_kept() {
    let harness = or_skip!(table().await);
    let db = harness.conn();
    seed(db, "first").await;
    let second = seed(db, "second").await;

    let lock = lock_for(&AUTHOR, &second);
    // Two spaces before the title: the form shows them again (FB5, FB22).
    let input = Input::form("title=++Spaced+title&slug=first&body=Hello");
    let form = read_locked::<PostForm>(input.clone(), &lock).expect("the form's rules pass");
    let Err(Failed::Model(error)) = save(db, &AUTHOR, second.id, form, &lock).await else {
        panic!("the model refuses a slug that is taken");
    };
    let errors = error.errors().expect("a rule, not the database");
    assert!(errors.has_code("slug", "taken"), "{errors:?}");

    let refused = PostForm::refused_after(&input, pairs(errors)).lock(&lock);
    assert_eq!(refused.slug().value(), "first", "the input is kept");
    assert_eq!(refused.title().value(), "  Spaced title", "as typed");
    assert!(!refused.slug().errors.is_empty(), "beside its field");
    assert!(!refused.title().is_invalid());
    let summary = refused.view().summary();
    assert_eq!(summary.len(), 1);
    assert_eq!(summary[0].href.as_deref(), Some("#f-slug"));
    assert_eq!(
        stored(db, second.id).await.slug,
        "second",
        "nothing written"
    );
}

#[test]
fn a_model_error_on_a_column_the_form_does_not_draw_goes_to_the_summary() {
    let mut errors = brocanth_model::Errors::new();
    errors.add("author_id", "invalid", "must be you");
    errors.add("title", "too_short", "is too short");
    let refused = PostForm::refused_after(&Input::form("title=Hi&slug=s&body=b"), pairs(&errors));
    assert_eq!(refused.view().errors, vec!["Author id: must be you"]);
    assert_eq!(refused.title().errors, vec!["is too short"]);
    assert_eq!(refused.title().value(), "Hi");
}

#[tokio::test]
async fn a_locked_field_in_the_body_is_refused_and_keeps_the_input() {
    let harness = or_skip!(table().await);
    let db = harness.conn();
    let row = seed(db, "first").await;

    // The author may not publish. A body that names `published` (the mask
    // changed after the page was drawn, or a forged body) is refused, not
    // forbidden: the rest of what was typed comes back.
    let lock = lock_for(&AUTHOR, &row);
    assert!(lock.locks("published"));
    let input = Input::form("title=Retitled&slug=first&body=New+body&published=");
    let refused = read_locked::<PostForm>(input, &lock).expect_err("a locked name is refused");
    assert_eq!(refused.published().errors, vec!["Can no longer be changed"]);
    assert!(refused.published().locked);
    assert_eq!(refused.published().value(), "on", "the stored value");
    assert_eq!(refused.title().value(), "Retitled", "the input is kept");
    assert_eq!(refused.body().value(), "New body");
    assert!(refused.view().title("Edit").starts_with("Error: "));

    let again = stored(db, row.id).await;
    assert!(again.published, "nothing was written");
    assert_eq!(again.title, "A first post");
}

#[tokio::test]
async fn a_form_with_no_lock_is_stopped_by_the_write_mask() {
    let harness = or_skip!(table().await);
    let db = harness.conn();
    let row = seed(db, "first").await;

    // A page that forgot the lock draws `published` as a box; unticked,
    // it reads as false. The write mask refuses the change.
    let form = read::<PostForm>(Input::form(
        "title=Retitled&slug=first&body=x&notes=internal+only",
    ))
    .expect("every rule passes");
    let Err(Failed::Mask(MaskViolation::Forbidden { fields })) =
        save(db, &AUTHOR, row.id, form, &Lock::none()).await
    else {
        panic!("the write mask refuses `published`");
    };
    assert_eq!(fields, vec!["published"]);
    assert!(stored(db, row.id).await.published);
}

#[tokio::test]
async fn a_locked_required_field_and_a_locked_bool_read_from_the_row() {
    let harness = or_skip!(table().await);
    let db = harness.conn();
    let row = seed(db, "first").await;

    // The proofreader may change the body only. The page draws no control
    // for the rest, so the body holds the body alone: a required title
    // does not fail, and a ticked `published` does not read as false.
    let lock = lock_for(&PROOFREADER, &row);
    let form = read_locked::<PostForm>(Input::form("body=Fixed+a+typo"), &lock)
        .expect("the locked fields read from the row");
    assert_eq!(form.title, "A first post");
    assert!(form.published);
    let saved = save(db, &PROOFREADER, row.id, form, &lock)
        .await
        .expect("saved");
    assert_eq!(saved.body, "Fixed a typo");
    assert!(saved.published, "a locked bool is not overwritten");
    assert_eq!(saved.title, "A first post");
    assert_eq!(saved.notes, "internal only");
}

#[tokio::test]
async fn a_locked_field_draws_its_value_and_an_unreadable_one_draws_nothing() {
    let harness = or_skip!(table().await);
    let row = seed(harness.conn(), "first").await;

    let lock = lock_for(&AUTHOR, &row);
    let form = PostForm::edit(&PostForm::from_model(&row)).lock(&lock);
    let markup = AutoForm { form: form.view() }
        .render_to_string()
        .expect("renders");
    let page = Html::new(markup.clone());

    // `published`: locked and readable, an `<output>` with no name.
    assert!(page.field("published").is_none(), "no control: {markup}");
    let output = page.tags("output");
    assert_eq!(output.len(), 1, "{markup}");
    assert_eq!(output[0].text(), "Yes");
    assert_eq!(output[0].attr("id"), Some("f-published"));
    // `notes`: the author may not read it, so nothing at all.
    assert!(!markup.contains("internal only"), "{markup}");
    assert!(!markup.contains("Notes"), "{markup}");
    // The form posts the open fields only.
    let names: Vec<String> = PageForm::from_page(&page, "/posts/1", "Save the post")
        .values()
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    assert_eq!(names, ["title", "slug", "body"]);
}
