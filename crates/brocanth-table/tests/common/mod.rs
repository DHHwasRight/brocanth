//! The entity, the row and the table the tests share.
#![allow(dead_code)]

use brocanth_policy::{Column, Entity, Ident, SortKind, Sortable};
use brocanth_table::{Col, Direction, Limits, Table};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PostColumn {
    Id,
    AuthorId,
    Title,
    Status,
    Score,
}

impl Column for PostColumn {
    const ALL: &'static [Self] = &[
        Self::Id,
        Self::AuthorId,
        Self::Title,
        Self::Status,
        Self::Score,
    ];
    fn name(&self) -> &'static str {
        match self {
            Self::Id => "id",
            Self::AuthorId => "author_id",
            Self::Title => "title",
            Self::Status => "status",
            Self::Score => "score",
        }
    }
}

impl Sortable for PostColumn {
    fn sort_kind(&self) -> Option<SortKind> {
        match self {
            Self::Title | Self::Status => Some(SortKind::Text),
            _ => Some(SortKind::Int),
        }
    }
}

pub struct Post;

impl Entity for Post {
    type Column = PostColumn;
    const TABLE: Ident = Ident::must("posts");
    const PRIMARY_KEY: PostColumn = PostColumn::Id;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PostRow {
    pub id: i64,
    pub author_id: i64,
    pub title: String,
    pub status: String,
    pub score: i64,
}

impl<'r> brocanth_db::sqlx::FromRow<'r, brocanth_db::sqlx::postgres::PgRow> for PostRow {
    fn from_row(
        row: &'r brocanth_db::sqlx::postgres::PgRow,
    ) -> Result<Self, brocanth_db::sqlx::Error> {
        use brocanth_db::sqlx::Row as _;
        Ok(PostRow {
            id: row.try_get("id")?,
            author_id: row.try_get("author_id")?,
            title: row.try_get("title")?,
            status: row.try_get("status")?,
            score: row.try_get("score")?,
        })
    }
}

/// The row as the rule, the filters and the sort read it in memory
/// (`TableState::load_from`).
impl brocanth_policy::RowView<PostColumn> for PostRow {
    fn get(&self, column: PostColumn) -> brocanth_policy::Value {
        use brocanth_policy::Value;
        match column {
            PostColumn::Id => Value::Int(self.id),
            PostColumn::AuthorId => Value::Int(self.author_id),
            PostColumn::Title => Value::Text(self.title.clone()),
            PostColumn::Status => Value::Text(self.status.clone()),
            PostColumn::Score => Value::Int(self.score),
        }
    }
}

/// The ten posts every test reads, in Postgres or in memory. Authors 1 and
/// 2 take turns (author 1 wrote the even ids); rows 1, 4, 7 and 10 are
/// drafts; scores repeat (`id % 3`), so a sort on the score needs the key
/// to break ties.
pub fn rows() -> Vec<PostRow> {
    (1..=10_i64)
        .map(|id| PostRow {
            id,
            author_id: 1 + id % 2,
            title: format!("Post {id:02}"),
            status: if id % 3 == 1 { "draft" } else { "published" }.to_string(),
            score: id % 3,
        })
        .collect()
}

/// Title (sorts, links), status (a choice filter), score (sorts, filters,
/// hidden), author (filters), newest first by default, 3 rows a page.
pub fn posts() -> Table<Post, PostRow> {
    Table::new("posts", "Posts")
        .key(|row: &PostRow| row.id)
        .column(
            Col::new("title", "Title")
                .text(|row: &PostRow| row.title.clone())
                .link(|row| format!("/posts/{}", row.id))
                .sort(PostColumn::Title),
        )
        .column(
            Col::new("status", "Status")
                .text(|row: &PostRow| row.status.clone())
                .filter_choice(PostColumn::Status, &["draft", "published"]),
        )
        .column(
            Col::new("score", "Score")
                .number(|row: &PostRow| row.score)
                .sort(PostColumn::Score)
                .filter_int(PostColumn::Score)
                .hidden(),
        )
        .column(
            Col::new("author", "Author")
                .number(|row: &PostRow| row.author_id)
                .filter_int(PostColumn::AuthorId),
        )
        .default_sort("id", PostColumn::Id, Direction::Descending)
        .per_page(Limits::new(3, 10))
        .action("publish", "Publish")
}

/// The posts table with a count on each status: "draft (3)".
#[allow(dead_code)]
pub fn faceted() -> Table<Post, PostRow> {
    Table::new("posts", "Posts")
        .key(|row: &PostRow| row.id)
        .column(Col::new("title", "Title").text(|row: &PostRow| row.title.clone()))
        .column(
            Col::new("status", "Status")
                .text(|row: &PostRow| row.status.clone())
                .filter_choice(PostColumn::Status, &["draft", "published"])
                .facet(),
        )
        .column(
            Col::new("author", "Author")
                .number(|row: &PostRow| row.author_id)
                .filter_int(PostColumn::AuthorId),
        )
        .default_sort("id", PostColumn::Id, Direction::Descending)
        .per_page(Limits::new(3, 10))
}

/// The same columns, with width hints, title and status pinned to the
/// start and author pinned to the end (§4.7). Score is shown.
#[allow(dead_code)]
pub fn pinned() -> Table<Post, PostRow> {
    Table::new("posts", "Posts")
        .key(|row: &PostRow| row.id)
        .column(
            Col::new("title", "Title")
                .text(|row: &PostRow| row.title.clone())
                .sort(PostColumn::Title)
                .width(12),
        )
        .column(
            Col::new("status", "Status")
                .text(|row: &PostRow| row.status.clone())
                .filter_choice(PostColumn::Status, &["draft", "published"])
                .width(8),
        )
        .column(
            Col::new("score", "Score")
                .number(|row: &PostRow| row.score)
                .sort(PostColumn::Score)
                .width(5),
        )
        .column(
            Col::new("author", "Author")
                .number(|row: &PostRow| row.author_id)
                .filter_int(PostColumn::AuthorId)
                .width(6),
        )
        .pin_start("title")
        .pin_start("status")
        .pin_end("author")
        .default_sort("id", PostColumn::Id, Direction::Ascending)
        .per_page(Limits::new(3, 10))
}
