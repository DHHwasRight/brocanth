//! The declaration: a table's columns, its filters and sorts, its limits and
//! its words.

use std::fmt::Display;
use std::sync::Arc;

use brocanth_filters::{Filters, Kind};
use brocanth_pagination::{Direction, Limits};
use brocanth_policy::{Entity, FieldMask};

use crate::select::Action;

/// The query keys a table reads for itself (T5). A column whose id is one of
/// them is refused when the table is built: its filter would never be read.
pub const RESERVED: &[&str] = &[
    "q", "cols", "move", "sort", "page", "per_page", "after", "before",
];

type Text<R> = Arc<dyn Fn(&R) -> String + Send + Sync>;

/// How a cell's text sits in its column.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Align {
    /// Text: at the start of the line.
    #[default]
    Start,
    /// Numbers: at the end, so the digits line up.
    End,
}

impl Align {
    /// The value of the `data-align` hook: `start` or `end`.
    pub fn as_str(self) -> &'static str {
        match self {
            Align::Start => "start",
            Align::End => "end",
        }
    }
}

/// The side a column is pinned to (§4.7): it stays in view while the rest
/// of the table scrolls under it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pin {
    /// The start of the line: the left in a left-to-right page.
    Start,
    /// The end of the line.
    End,
}

impl Pin {
    /// The value of the `data-pin` hook: `start` or `end`.
    pub fn as_str(self) -> &'static str {
        match self {
            Pin::Start => "start",
            Pin::End => "end",
        }
    }
}

pub(crate) enum Render<R> {
    /// Text, escaped when it is drawn.
    Text(Text<R>),
    /// Markup a template rendered, already escaped by it.
    Markup(Text<R>),
}

impl<R> Clone for Render<R> {
    fn clone(&self) -> Self {
        match self {
            Render::Text(f) => Render::Text(Arc::clone(f)),
            Render::Markup(f) => Render::Markup(Arc::clone(f)),
        }
    }
}

/// One column: an id, a label, a cell, and what it may be sorted and filtered
/// by.
///
/// The id is the column's name in the URL: in `sort=-score`, in a filter
/// `score__ge=3`, and in `cols=title,score`.
pub struct Col<E: Entity, R> {
    pub(crate) id: &'static str,
    pub(crate) label: String,
    pub(crate) render: Render<R>,
    pub(crate) link: Option<Text<R>>,
    pub(crate) sort: Option<E::Column>,
    pub(crate) filter: Option<(E::Column, Kind)>,
    pub(crate) reads: Vec<E::Column>,
    pub(crate) hidden: bool,
    pub(crate) align: Align,
    pub(crate) facet: bool,
    pub(crate) width: Option<u16>,
    pub(crate) pin: Option<Pin>,
}

impl<E: Entity, R> Clone for Col<E, R> {
    fn clone(&self) -> Self {
        Col {
            id: self.id,
            label: self.label.clone(),
            render: self.render.clone(),
            link: self.link.clone(),
            sort: self.sort,
            filter: self.filter,
            reads: self.reads.clone(),
            hidden: self.hidden,
            align: self.align,
            facet: self.facet,
            width: self.width,
            pin: self.pin,
        }
    }
}

impl<E: Entity, R: 'static> Col<E, R> {
    /// A column called `id` in the URL and `label` on the page. Its cell is
    /// empty until [`Col::text`], [`Col::number`] or `Col::cell` says what
    /// it shows.
    ///
    /// # Panics
    ///
    /// When `id` is not lower-case letters, digits and single `_`: it goes
    /// into a query key, a `cols` list and an element id.
    pub fn new(id: &'static str, label: impl Into<String>) -> Self {
        let plain = !id.is_empty()
            && id.starts_with(|c: char| c.is_ascii_lowercase())
            && id
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
            && !id.contains("__");
        assert!(
            plain,
            "the column id `{id}` is not lower-case letters, digits and single `_`\n\
             help: name the column like a Rust field: `created_at`, `score`"
        );
        Col {
            id,
            label: label.into(),
            render: Render::Text(Arc::new(|_| String::new())),
            link: None,
            sort: None,
            filter: None,
            reads: Vec::new(),
            hidden: false,
            align: Align::Start,
            facet: false,
            width: None,
            pin: None,
        }
    }

    /// The cell is this text. It is escaped when it is drawn.
    pub fn text<T: Display>(mut self, cell: impl Fn(&R) -> T + Send + Sync + 'static) -> Self {
        self.render = Render::Text(Arc::new(move |row| cell(row).to_string()));
        self
    }

    /// The cell is this number, at the end of the line.
    pub fn number<T: Display>(self, cell: impl Fn(&R) -> T + Send + Sync + 'static) -> Self {
        let mut col = self.text(cell);
        col.align = Align::End;
        col
    }

    /// The cell is this component: a badge, a date with `humanize`. The
    /// template escapes its own values.
    #[cfg(feature = "rsx")]
    pub fn cell<T: rsx::Template>(
        mut self,
        cell: impl Fn(&R) -> T + Send + Sync + 'static,
    ) -> Self {
        self.render = Render::Markup(Arc::new(move |row| {
            // A template writes into a `String`, which cannot fail; an error
            // here is a `Display` impl that refused, and the cell stays empty.
            cell(row).render_to_string().unwrap_or_default()
        }));
        self
    }

    /// The cell links to this path: the row's own page. Build it with the
    /// route helper, never by hand.
    pub fn link(mut self, href: impl Fn(&R) -> String + Send + Sync + 'static) -> Self {
        self.link = Some(Arc::new(href));
        self
    }

    /// The header sorts the rows on `column`: `sort=id` and `sort=-id`.
    ///
    /// **The column must be `NOT NULL`**: see `brocanth_filters::Filters::sort`.
    /// The primary key breaks ties, so two pages never share a row (T8).
    pub fn sort(mut self, column: E::Column) -> Self {
        self.sort = Some(column);
        self.reads(column)
    }

    /// The rows may be filtered on `column` by exact text: `id=value`.
    pub fn filter_text(self, column: E::Column) -> Self {
        self.filter(column, Kind::Text)
    }

    /// The rows may be filtered on `column` by a whole number: `id=3`,
    /// `id__ge=3`.
    pub fn filter_int(self, column: E::Column) -> Self {
        self.filter(column, Kind::Int)
    }

    /// The rows may be filtered on `column` by one of `choices`, which the
    /// filter form offers as a select.
    pub fn filter_choice(self, column: E::Column, choices: &'static [&'static str]) -> Self {
        self.filter(column, Kind::Choice(choices))
    }

    /// The rows may be filtered on `column` by yes or no.
    pub fn filter_bool(self, column: E::Column) -> Self {
        self.filter(column, Kind::Bool)
    }

    fn filter(mut self, column: E::Column, kind: Kind) -> Self {
        self.filter = Some((column, kind));
        self.reads(column)
    }

    /// The cell shows `column`: a mask that hides it hides this column (T23).
    /// A sort and a filter name their column already.
    pub fn reads(mut self, column: E::Column) -> Self {
        if !self.reads.contains(&column) {
            self.reads.push(column);
        }
        self
    }

    /// The filter form counts the rows of each choice: "draft (3)".
    ///
    /// The count runs under the rule, the other filters and `q`, without
    /// this column's own filter, so it says what choosing the value would
    /// show. One `GROUP BY` per faceted column, in the load. A count outside
    /// the rule would tell the size of rows the viewer cannot see, so there
    /// is no count without it.
    ///
    /// # Panics
    ///
    /// When the column has no choice or yes-or-no filter yet: a facet counts
    /// the values the filter offers.
    pub fn facet(mut self) -> Self {
        assert!(
            matches!(self.filter, Some((_, Kind::Choice(_) | Kind::Bool))),
            "the column `{}` has no choice to count\n\
             help: call `.facet()` after `.filter_choice(..)` or `.filter_bool(..)`",
            self.id
        );
        self.facet = true;
        self
    }

    /// Off unless `cols=` names it.
    pub fn hidden(mut self) -> Self {
        self.hidden = true;
        self
    }

    /// Where the cell's text sits.
    pub fn align(mut self, align: Align) -> Self {
        self.align = align;
        self
    }

    /// The width hint, in `rem`: the header and the cells start this wide.
    /// A pinned column needs one, because the next pinned column sits at
    /// the sum of the widths before it (§4.7).
    ///
    /// # Panics
    ///
    /// When `rem` is zero.
    pub fn width(mut self, rem: u16) -> Self {
        assert!(
            rem > 0,
            "the column `{}` has a width of 0 rem\n\
             help: give it the width its content needs: `.width(12)`",
            self.id
        );
        self.width = Some(rem);
        self
    }

    /// The id: the column's name in the URL.
    pub fn id(&self) -> &'static str {
        self.id
    }

    /// The label on the page.
    pub fn label(&self) -> &str {
        &self.label
    }

    /// The width hint, in `rem`, when the column declares one.
    pub fn width_hint(&self) -> Option<u16> {
        self.width
    }

    /// The side the column is pinned to, when it is pinned.
    pub fn pinned(&self) -> Option<Pin> {
        self.pin
    }

    pub(crate) fn text_of(&self, row: &R) -> (String, Option<String>) {
        match &self.render {
            Render::Text(f) => (f(row), None),
            Render::Markup(f) => (String::new(), Some(f(row))),
        }
    }
}

/// The words a table writes. English by default; a project with `i18n`
/// fills them from its catalogs.
#[derive(Clone)]
pub struct Labels {
    /// The filter form's legend.
    pub filters: String,
    /// The filter form's button.
    pub apply: String,
    /// The label of the search field.
    pub search: String,
    /// The first option of a choice filter: no filter.
    pub any: String,
    /// The yes option of a yes-or-no filter.
    pub yes: String,
    /// The no option of a yes-or-no filter.
    pub no: String,
    /// The columns menu's summary and legend.
    pub columns: String,
    /// The columns form's button.
    pub show: String,
    /// What an empty list says.
    pub empty: String,
    /// The pager's `aria-label`.
    pub pages: String,
    /// The previous page's link.
    pub previous: String,
    /// The next page's link.
    pub next: String,
    /// The action select's label.
    pub action: String,
    /// The button that applies the action to the ticked rows.
    pub apply_selected: String,
    /// A row checkbox's label, from the row's first cell: `Select "Hello"`.
    pub select: Arc<dyn Fn(&str) -> String + Send + Sync>,
    /// The line under the table: `Showing 21–40 of 312 rows`. `first`,
    /// `last`, `total`.
    pub summary: Arc<dyn Fn(u64, u64, u64) -> String + Send + Sync>,
    /// The button that applies the action to every matching row: `Apply to
    /// all 312 matching rows`.
    pub apply_matching: Arc<dyn Fn(u64) -> String + Send + Sync>,
    /// The columns form's button that moves a column one place up, from
    /// its label: `Move “Status” up`.
    pub move_up: Arc<dyn Fn(&str) -> String + Send + Sync>,
    /// The button that moves a column one place down: `Move “Status”
    /// down`.
    pub move_down: Arc<dyn Fn(&str) -> String + Send + Sync>,
    /// The line under the table when the total is the planner's estimate
    /// ([`Table::estimate_count`]): `Showing 1–20 of about 1200000 rows`.
    /// `first`, `last`, `total`.
    pub summary_about: Arc<dyn Fn(u64, u64, u64) -> String + Send + Sync>,
    /// The "every matching row" button when the total is an estimate. It
    /// names no number: the number is a guess.
    pub apply_all: String,
}

impl Default for Labels {
    fn default() -> Self {
        Labels {
            filters: "Filters".into(),
            apply: "Apply".into(),
            search: "Search".into(),
            any: "Any".into(),
            yes: "Yes".into(),
            no: "No".into(),
            columns: "Columns".into(),
            show: "Show".into(),
            empty: "Nothing to show.".into(),
            pages: "Pages".into(),
            previous: "Previous".into(),
            next: "Next".into(),
            action: "Action".into(),
            apply_selected: "Apply to the selected rows".into(),
            select: Arc::new(|row| format!("Select “{row}”")),
            summary: Arc::new(|first, last, total| {
                let rows = if total == 1 { "row" } else { "rows" };
                if first == last {
                    format!("Showing {first} of {total} {rows}")
                } else {
                    format!("Showing {first}–{last} of {total} {rows}")
                }
            }),
            apply_matching: Arc::new(|total| {
                if total == 1 {
                    "Apply to the 1 matching row".to_string()
                } else {
                    format!("Apply to all {total} matching rows")
                }
            }),
            move_up: Arc::new(|column| format!("Move “{column}” up")),
            move_down: Arc::new(|column| format!("Move “{column}” down")),
            summary_about: Arc::new(|first, last, total| {
                format!("Showing {first}–{last} of about {total} rows")
            }),
            apply_all: "Apply to all matching rows".into(),
        }
    }
}

impl std::fmt::Debug for Labels {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Labels").finish_non_exhaustive()
    }
}

/// A table: its columns, over the policy entity `E`, showing rows of type
/// `R`.
///
/// Built once per request, or held in a `LazyLock` when no label needs the
/// request's locale. A mistake in it (a reserved or repeated column id) is
/// a panic with a `help:` line, so it shows on the first request.
///
/// ```
/// # use brocanth_policy::{Column, Entity, Ident};
/// # #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
/// # pub enum PostColumn { Id, Title, Status, Score }
/// # impl Column for PostColumn {
/// #     const ALL: &'static [Self] = &[Self::Id, Self::Title, Self::Status, Self::Score];
/// #     fn name(&self) -> &'static str {
/// #         match self { Self::Id => "id", Self::Title => "title", Self::Status => "status", Self::Score => "score" }
/// #     }
/// # }
/// # pub struct Post;
/// # impl Entity for Post { type Column = PostColumn; const TABLE: Ident = Ident::must("posts"); const PRIMARY_KEY: PostColumn = PostColumn::Id; }
/// # pub struct PostRow { id: i64, title: String, status: String, score: i64 }
/// use brocanth_table::{Col, Direction, Limits, Table};
///
/// let posts: Table<Post, PostRow> = Table::new("posts", "Posts")
///     .key(|row: &PostRow| row.id)
///     .column(
///         Col::new("title", "Title")
///             .text(|row: &PostRow| row.title.clone())
///             .link(|row| format!("/posts/{}", row.id))
///             .sort(PostColumn::Title),
///     )
///     .column(
///         Col::new("status", "Status")
///             .text(|row: &PostRow| row.status.clone())
///             .filter_choice(PostColumn::Status, &["draft", "published"]),
///     )
///     .column(
///         Col::new("score", "Score")
///             .number(|row: &PostRow| row.score)
///             .sort(PostColumn::Score)
///             .filter_int(PostColumn::Score)
///             .hidden(),
///     )
///     .default_sort("title", PostColumn::Title, Direction::Ascending)
///     .per_page(Limits::new(25, 100));
///
/// let state = posts.state("/posts", "status=published&sort=-score").unwrap();
/// assert_eq!(state.href(), "/posts?status=published&sort=-score");
/// assert_eq!(state.sort_href("score"), "/posts?status=published&sort=score");
/// ```
pub struct Table<E: Entity, R> {
    pub(crate) id: &'static str,
    pub(crate) caption: String,
    pub(crate) columns: Vec<Col<E, R>>,
    pub(crate) default_sort: Option<(&'static str, E::Column, Direction)>,
    pub(crate) limits: Limits,
    pub(crate) key: Text<R>,
    pub(crate) labels: Labels,
    pub(crate) actions: Vec<Action>,
    pub(crate) estimate: Option<u64>,
    #[cfg(feature = "search")]
    pub(crate) search: Option<brocanth_search::Index<E>>,
}

impl<E: Entity, R: 'static> Table<E, R> {
    /// A table with no column. `id` names it in the page: its element ids
    /// (`posts-row-7`, `posts-filters`) start with it. `caption` is the
    /// `<caption>` that names it to a screen reader.
    ///
    /// # Panics
    ///
    /// When `id` is not lower-case letters, digits, `_` and `-`.
    pub fn new(id: &'static str, caption: impl Into<String>) -> Self {
        let plain = !id.is_empty()
            && id
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-');
        assert!(
            plain,
            "the table id `{id}` is not lower-case letters, digits, `_` and `-`\n\
             help: name the table after what it lists: `posts`"
        );
        Table {
            id,
            caption: caption.into(),
            columns: Vec::new(),
            default_sort: None,
            limits: Limits::default(),
            key: Arc::new(|_| String::new()),
            labels: Labels::default(),
            actions: Vec::new(),
            estimate: None,
            #[cfg(feature = "search")]
            search: None,
        }
    }

    /// The row's primary key, as the page writes it: in the row's id
    /// (`posts-row-7`, T22) and in its checkbox's value.
    pub fn key<T: Display>(mut self, key: impl Fn(&R) -> T + Send + Sync + 'static) -> Self {
        self.key = Arc::new(move |row| key(row).to_string());
        self
    }

    /// One more column, after the others.
    ///
    /// # Panics
    ///
    /// When its id is a reserved query key ([`RESERVED`]) or the id of a
    /// column already declared.
    pub fn column(mut self, column: Col<E, R>) -> Self {
        let id = column.id;
        assert!(
            !RESERVED.contains(&id),
            "the column id `{id}` is a query key the table reads for itself ({})\n\
             help: name the column otherwise: `{id}_value`",
            RESERVED.join(", ")
        );
        assert!(
            !self.columns.iter().any(|c| c.id == id),
            "the column id `{id}` is declared twice\n\
             help: give each column its own id"
        );
        self.columns.push(column);
        self
    }

    /// The sort when the request names none. The column need not be shown.
    pub fn default_sort(mut self, name: &'static str, column: E::Column, way: Direction) -> Self {
        self.default_sort = Some((name, column, way));
        self
    }

    /// The page size: a default and a ceiling for `per_page`.
    pub fn per_page(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }

    /// The words the table writes.
    pub fn labels(mut self, labels: Labels) -> Self {
        self.labels = labels;
        self
    }

    /// An action the selection form offers: `key` is what it posts, `label`
    /// what the select shows. With one action or more, each row has a
    /// checkbox (T9).
    pub fn action(mut self, key: &'static str, label: impl Into<String>) -> Self {
        self.actions.push(Action {
            key,
            label: label.into(),
        });
        self
    }

    /// `q` narrows the rows through this search, in the same `WHERE` as the
    /// rule and the filters. The sort stays the table's: a table is not a
    /// ranked list.
    #[cfg(feature = "search")]
    pub fn search(mut self, index: brocanth_search::Index<E>) -> Self {
        self.search = Some(index);
        self
    }

    /// Pins the column `id` to the start of the line (§4.7). It is drawn
    /// before the columns that are not pinned, whatever the order in
    /// `cols=`, and stays in view while the table scrolls sideways. Pinning
    /// is in the declaration, not in the URL.
    ///
    /// # Panics
    ///
    /// When no column `id` is declared yet, or it has no [`Col::width`]:
    /// the next pinned column sits at the sum of the widths before it.
    pub fn pin_start(self, id: &str) -> Self {
        self.pin(id, Pin::Start)
    }

    /// Pins the column `id` to the end of the line: it is drawn after the
    /// columns that are not pinned, and stays in view while the table
    /// scrolls sideways.
    ///
    /// # Panics
    ///
    /// As [`Table::pin_start`].
    pub fn pin_end(self, id: &str) -> Self {
        self.pin(id, Pin::End)
    }

    fn pin(mut self, id: &str, side: Pin) -> Self {
        let Some(col) = self.columns.iter_mut().find(|c| c.id == id) else {
            panic!(
                "the pinned column `{id}` is not declared\n\
                 help: declare it with `.column(..)` before `.pin_{}(\"{id}\")`",
                side.as_str()
            );
        };
        assert!(
            col.width.is_some(),
            "the pinned column `{id}` has no width\n\
             help: give it one: `Col::new(\"{id}\", ..).width(12)`"
        );
        col.pin = Some(side);
        self
    }

    /// The count is the planner's estimate when that estimate is `above`
    /// rows or more, and an exact `count(*)` below (§15). An exact count of
    /// a big table reads all of it at each page; the estimate reads none.
    ///
    /// The estimate is Postgres' guess for the same `WHERE` (the rule, the
    /// filters and `q`), from `EXPLAIN`, so it never counts a row the rule
    /// refuses. The summary then says "about", and the "every matching
    /// row" button names no number ([`Labels::summary_about`],
    /// [`Labels::apply_all`]). A page past the real end is empty.
    ///
    /// # Panics
    ///
    /// When `above` is zero: an empty list would be "about 0 rows".
    pub fn estimate_count(mut self, above: u64) -> Self {
        assert!(
            above > 0,
            "`estimate_count(0)` estimates every count, an empty one too\n\
             help: estimate only big counts: `.estimate_count(100_000)`"
        );
        self.estimate = Some(above);
        self
    }

    /// The table without each column that reads a column the mask does not
    /// permit (T23). What the viewer may not read is not drawn, not sorted
    /// on and not filtered on, and `cols=` cannot name it back.
    pub fn mask(mut self, readable: &FieldMask<E::Column>) -> Self {
        self.columns
            .retain(|col| col.reads.iter().all(|c| readable.permits(*c)));
        self
    }

    /// The id the page knows the table by.
    pub fn id(&self) -> &'static str {
        self.id
    }

    /// The columns, in declaration order.
    pub fn columns(&self) -> &[Col<E, R>] {
        &self.columns
    }

    pub(crate) fn searchable(&self) -> bool {
        #[cfg(feature = "search")]
        {
            self.search.is_some()
        }
        #[cfg(not(feature = "search"))]
        {
            false
        }
    }

    /// The filters and sorts of the columns there are, in declaration order.
    pub(crate) fn filters(&self) -> Filters<E::Column> {
        let mut filters = Filters::new();
        for col in &self.columns {
            if let Some((column, kind)) = col.filter {
                filters = filters.field(col.id, column, kind);
            }
            if let Some(column) = col.sort {
                filters = filters.sort(col.id, column);
            }
        }
        if let Some((name, column, way)) = self.default_sort {
            filters = filters.default_sort(name, column, way);
        }
        filters
    }

    pub(crate) fn index_of(&self, id: &str) -> Option<usize> {
        self.columns.iter().position(|c| c.id == id)
    }

    /// The columns shown when `cols=` is absent, in drawn order.
    pub(crate) fn default_cols(&self) -> Vec<usize> {
        self.grouped(
            (0..self.columns.len())
                .filter(|i| !self.columns[*i].hidden)
                .collect(),
        )
    }

    /// `cols` in drawn order: the columns pinned to the start, then the
    /// others, then the columns pinned to the end. Each group keeps the
    /// order it had in `cols`.
    pub(crate) fn grouped(&self, mut cols: Vec<usize>) -> Vec<usize> {
        cols.sort_by_key(|i| self.group(*i));
        cols
    }

    /// 0 for a column pinned to the start, 1 for one not pinned, 2 for one
    /// pinned to the end. A move swaps two columns of one group only.
    pub(crate) fn group(&self, index: usize) -> u8 {
        match self.columns[index].pin {
            Some(Pin::Start) => 0,
            None => 1,
            Some(Pin::End) => 2,
        }
    }
}
