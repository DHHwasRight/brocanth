//! The list screen's state, read from its URL, and the `TableView` the
//! screen draws from it (docs/tanstack.md §4.9 and §21).
//!
//! The admin builds its list from a runtime [`ModelDescriptor`], not from a
//! column enum, so it cannot use `brocanth_table::TableState`, which is
//! typed over a policy entity. [`ListState`] is the second reader of the
//! same keys (T5, T51): a filter per column (`role=editor`,
//! `views__ge=10`), `q`, `sort`, `cols`, `per_page` and `page`. [`view`]
//! is the second producer of the same [`TableView`] (T7).
//!
//! Two owner answers live here (docs/tanstack.md §16):
//!
//! - Q3, the sort's URL (T135): [`sort_pairs`] writes `sort=x` or
//!   `sort=-x`; [`read_sort`] reads that form and the old
//!   `sort=x&dir=desc`, for good, with no redirect.
//! - Q4, a value the list refuses (T56, T136): [`ListState::read`] drops
//!   it, as the admin always did, and shows the list without it.

use brocanth_pagination::query;
use brocanth_pagination::{Page, Pager};
use brocanth_table::filters::MAX_VALUES;
use brocanth_table::{
    ActionsView, CellView, ColumnOption, ColumnsView, FieldKind, FieldView, FiltersView,
    HeaderView, Labels, MoveButton, RangeEnd, RangeView, RowView, TableView,
};

use crate::data::{Compare, Filter};
use crate::model::{ColumnDescriptor, ColumnKind, ModelDescriptor, Value};
use crate::query::{Direction, Sort};

/// The search term's key.
const Q: &str = "q";
/// The sort column's key.
const SORT: &str = "sort";
/// The sort direction's key of the old sort URL, `sort=x&dir=desc`: read,
/// never written (T135).
const DIR: &str = "dir";
/// The page's key.
const PAGE: &str = "page";
/// The page size's key.
const PER_PAGE: &str = "per_page";
/// The visible columns' key: `cols=title,views`, in order (T5, T34).
const COLS: &str = brocanth_table::COLS;
/// The columns form's move key: `move=up:views` (T90). No link holds it.
const MOVE: &str = brocanth_table::MOVE;

/// The id of the table: the start of its element ids. `admin-actions` is
/// the form every row's checkbox names, as before the table.
pub(crate) const TABLE_ID: &str = "admin";

/// What a filter's value is parsed into, from its column (T52).
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum FilterKind {
    /// An integer column.
    Int,
    /// A float or a decimal column.
    Float,
    /// A boolean column.
    Bool,
    /// A short text or a `uuid` column, compared as text.
    Text,
    /// A column with variants: one of them.
    Choice(Vec<String>),
    /// A date-time column: a range of days, in UTC, read as
    /// `brocanth-filters` reads `Kind::Date` (T103–T107, T119).
    Date,
    /// A SQL `date` column: a range of days, compared day with day, with no
    /// time zone, as `brocanth-filters` reads `Kind::SqlDate` (T125, T139).
    SqlDate,
}

impl FilterKind {
    /// The filter a column takes, or `None`: a long text, a time, JSON,
    /// binary and an unknown kind take none (T52, T103).
    pub(crate) fn of(column: &ColumnDescriptor) -> Option<FilterKind> {
        if !column.variants.is_empty() {
            return Some(FilterKind::Choice(column.variants.clone()));
        }
        match column.kind {
            ColumnKind::Integer => Some(FilterKind::Int),
            ColumnKind::Float | ColumnKind::Decimal => Some(FilterKind::Float),
            ColumnKind::Boolean => Some(FilterKind::Bool),
            ColumnKind::Text | ColumnKind::Uuid | ColumnKind::Enumeration => Some(FilterKind::Text),
            ColumnKind::DateTime => Some(FilterKind::Date),
            ColumnKind::Date => Some(FilterKind::SqlDate),
            ColumnKind::LongText
            | ColumnKind::Time
            | ColumnKind::Json
            | ColumnKind::Binary
            | ColumnKind::Unknown => None,
        }
    }

    /// Whether the form shows a count beside each choice (§4.8).
    pub(crate) fn faceted(&self) -> bool {
        matches!(self, FilterKind::Bool | FilterKind::Choice(_))
    }

    /// The comparisons the URL may ask for: an order only for a number and
    /// a date; no `=` or `ne` for a date, which names a range (T106).
    fn compares(&self) -> &'static [Compare] {
        match self {
            FilterKind::Int | FilterKind::Float => Compare::ALL,
            FilterKind::Bool => &[Compare::Eq],
            FilterKind::Text | FilterKind::Choice(_) => &[Compare::Eq, Compare::Ne],
            FilterKind::Date | FilterKind::SqlDate => {
                &[Compare::Lt, Compare::Le, Compare::Gt, Compare::Ge]
            }
        }
    }

    /// The day a date value names, read with `brocanth-filters`' calendar
    /// (T119): for a date-time column, its span in microseconds since
    /// 1970-01-01 UTC, its first instant and the next day's (T105); for a
    /// SQL `date` column, the day itself.
    fn day(&self, raw: &str) -> Option<Day> {
        use brocanth_table::filters::Kind;
        match self {
            FilterKind::Date => Kind::Date
                .span(raw)
                .map(|(start, end)| Day::Span(start, end)),
            FilterKind::SqlDate => Kind::SqlDate
                .span(raw)
                .and_then(|(start, _)| i32::try_from(start.div_euclid(DAY)).ok())
                .map(Day::Date),
            _ => None,
        }
    }

    fn parse(&self, raw: &str) -> Option<Value> {
        let raw_trimmed = raw.trim();
        match self {
            // The day as it was written, for the links and the form; the
            // filter reads its day (`ListState::filters`).
            FilterKind::Date | FilterKind::SqlDate => {
                self.day(raw).map(|_| Value::Text(raw_trimmed.to_string()))
            }
            FilterKind::Int => raw_trimmed.parse().ok().map(Value::Int),
            FilterKind::Float => raw_trimmed
                .parse::<f64>()
                .ok()
                .filter(|f| f.is_finite())
                .map(Value::Float),
            FilterKind::Bool => match raw_trimmed.to_ascii_lowercase().as_str() {
                "true" | "1" | "on" | "yes" => Some(Value::Bool(true)),
                "false" | "0" | "off" | "no" => Some(Value::Bool(false)),
                _ => None,
            },
            // PostgreSQL refuses a NUL byte in text: a refused value, not
            // a failed list.
            FilterKind::Text => Some(raw)
                .filter(|raw| !raw.contains('\0'))
                .map(|raw| Value::Text(raw.to_string())),
            FilterKind::Choice(words) => words
                .iter()
                .find(|word| *word == raw)
                .map(|word| Value::Text(word.clone())),
        }
    }

    /// The values a faceted field offers, with the text each one shows.
    pub(crate) fn choices(&self) -> Vec<(Value, String)> {
        match self {
            FilterKind::Bool => vec![
                (Value::Bool(true), "Yes".to_string()),
                (Value::Bool(false), "No".to_string()),
            ],
            FilterKind::Choice(words) => words
                .iter()
                .map(|w| (Value::Text(w.clone()), w.clone()))
                .collect(),
            _ => Vec::new(),
        }
    }
}

/// One filterable column of a model.
#[derive(Clone, Debug)]
pub(crate) struct Field<'a> {
    /// The column, checked against the schema.
    pub(crate) column: &'a ColumnDescriptor,
    /// What its value parses into.
    pub(crate) kind: FilterKind,
}

/// A day, in microseconds.
const DAY: i64 = 86_400_000_000;

/// The day a date filter names, as its data source compares with it.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Day {
    /// For a date-time column: the day's first instant and the next day's,
    /// in microseconds since 1970-01-01 UTC (T105, T120).
    Span(i64, i64),
    /// For a SQL `date` column: the day, as days since 1970-01-01 (T139).
    Date(i32),
}

/// One filter the URL set.
#[derive(Clone, Debug, PartialEq)]
struct Active {
    column: String,
    compare: Compare,
    value: Value,
    /// The day a date value names: the filter compares with it.
    day: Option<Day>,
}

impl Active {
    /// What the data source compares with: the value; for a date-time
    /// column the instant that keeps or leaves out its day (T105), `__le`
    /// `<` the next day and `__gt` `>=` it; for a SQL `date` column the day
    /// itself, with the comparison asked for (T125, T139).
    fn compared(&self) -> (Compare, Value) {
        match self.day {
            None => (self.compare, self.value.clone()),
            Some(Day::Date(day)) => (self.compare, Value::Date(day)),
            Some(Day::Span(start, end)) => match self.compare {
                Compare::Lt => (Compare::Lt, Value::Instant(start)),
                Compare::Le => (Compare::Lt, Value::Instant(end)),
                Compare::Gt => (Compare::Ge, Value::Instant(end)),
                _ => (Compare::Ge, Value::Instant(start)),
            },
        }
    }

    /// Whether the filter form draws this one in a field of its own: an
    /// equal value, or an end of a date range.
    fn drawn(&self) -> bool {
        match self.day {
            None => self.compare == Compare::Eq,
            Some(_) => matches!(self.compare, Compare::Ge | Compare::Le),
        }
    }

    /// The query key: `role`, `views__ge`.
    fn key(&self) -> String {
        match self.compare {
            Compare::Eq => self.column.clone(),
            other => format!("{}__{}", self.column, other.suffix()),
        }
    }
}

/// What one request asked of a list, read from its URL.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ListState {
    path: String,
    /// The search term, trimmed. Empty is no search.
    pub(crate) q: String,
    /// The sort, checked against the model and its sortable columns.
    pub(crate) sort: Option<Sort>,
    /// The page, from one. The page arithmetic clamps it to the last one.
    pub(crate) page: u64,
    /// The page size asked for. The model's limits clamp it.
    pub(crate) per_page: Option<u64>,
    /// The columns shown, in order, when they are not the list's columns
    /// in their declared order (T109).
    cols: Option<Vec<String>>,
    active: Vec<Active>,
}

impl ListState {
    /// Reads the list at `path` from `query_string`.
    ///
    /// **A value the list refuses is dropped, and the list shows without
    /// it**, as the admin always did (T56). A page that is not a number is
    /// page one; a sort on a column the model does not have, or may not
    /// sort on, is no sort; a filter of the wrong kind, or with a
    /// comparison its kind does not take, is no filter. The owner kept the
    /// 400 for typed search params (§16 Q4, T136); the admin keeps its
    /// drop, as a 400 on a column the read mask hides would say the column
    /// exists (T128).
    ///
    /// A key the list does not read is dropped: the list owns its whole
    /// query, and `done` and `n` (the line after an action) must not follow
    /// the person from link to link.
    ///
    /// `cols` names the columns shown, in order, out of `columns` (the
    /// list's columns); `move` moves one of them one place ([`read_cols`]).
    pub(crate) fn read(
        path: &str,
        query_string: &str,
        fields: &[Field<'_>],
        model: &ModelDescriptor,
        sortable: &[String],
        columns: &[&ColumnDescriptor],
    ) -> ListState {
        let pairs = query::pairs(query_string);
        let first = |key: &str| {
            pairs
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.as_str())
        };
        let page = first(PAGE)
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(1)
            .max(1);
        let per_page = first(PER_PAGE).and_then(|v| v.trim().parse().ok());
        let q = first(Q).map(|v| v.trim().to_string()).unwrap_or_default();
        let sort = read_sort(first(SORT), first(DIR)).filter(|sort| {
            model.column(&sort.column).is_some()
                && (sortable.is_empty() || sortable.contains(&sort.column))
        });
        let cols = read_cols(&pairs, columns, first(MOVE));

        let mut active: Vec<Active> = Vec::new();
        for (key, raw) in &pairs {
            let (name, suffix) = key.split_once("__").unwrap_or((key.as_str(), ""));
            let Some(field) = fields.iter().find(|f| f.column.name == name) else {
                continue;
            };
            let compare = Compare::ALL
                .iter()
                .copied()
                .find(|c| c.suffix() == suffix || (suffix == "eq" && *c == Compare::Eq));
            let Some(compare) = compare.filter(|c| field.kind.compares().contains(c)) else {
                continue;
            };
            if raw.is_empty() {
                continue;
            }
            let Some(value) = field.kind.parse(raw) else {
                continue;
            };
            let same = active
                .iter()
                .filter(|a| a.column == name && a.compare == compare)
                .count();
            // Equal values on one column are `IN`, up to the bind cap; a
            // second order on one column replaces nothing and adds nothing.
            let room = match compare {
                Compare::Eq => same < MAX_VALUES,
                _ => same == 0,
            };
            let new = Active {
                column: name.to_string(),
                compare,
                day: field.kind.day(raw),
                value,
            };
            if room && !active.contains(&new) {
                active.push(new);
            }
        }

        ListState {
            path: path.to_string(),
            q,
            sort,
            page,
            per_page,
            cols,
            active,
        }
    }

    /// The columns shown, out of `columns` (the list's columns), in the
    /// order `cols` names them.
    pub(crate) fn shown<'a>(&self, columns: &[&'a ColumnDescriptor]) -> Vec<&'a ColumnDescriptor> {
        match &self.cols {
            None => columns.to_vec(),
            Some(cols) => cols
                .iter()
                .filter_map(|name| columns.iter().find(|c| c.name == *name).copied())
                .collect(),
        }
    }

    /// The filters, for the data source: equal values on one column as one
    /// `IN`.
    pub(crate) fn filters(&self) -> Vec<Filter> {
        self.filters_but(None)
    }

    /// The filters without those on `column`: the set a facet of that
    /// column counts under (§4.8).
    pub(crate) fn filters_without(&self, column: &str) -> Vec<Filter> {
        self.filters_but(Some(column))
    }

    fn filters_but(&self, column: Option<&str>) -> Vec<Filter> {
        let mut out: Vec<Filter> = Vec::new();
        for active in &self.active {
            if column == Some(active.column.as_str()) {
                continue;
            }
            let (compare, value) = active.compared();
            let grouped = out.iter_mut().find(|f| {
                f.compare == Compare::Eq && compare == Compare::Eq && f.column == active.column
            });
            match grouped {
                Some(filter) => filter.values.push(value),
                None => out.push(Filter {
                    column: active.column.clone(),
                    compare,
                    values: vec![value],
                }),
            }
        }
        out
    }

    /// The first value of `compare` on `column`, as a form field shows it.
    fn value_of(&self, column: &str, compare: Compare) -> String {
        self.active
            .iter()
            .find(|a| a.column == column && a.compare == compare)
            .map(|a| a.value.as_input())
            .unwrap_or_default()
    }

    /// Whether the list is narrowed: a term or a filter.
    pub(crate) fn is_narrowed(&self) -> bool {
        !self.q.is_empty() || !self.active.is_empty()
    }

    /// A header's link: sorted on `column`, the other way when the list is
    /// sorted on it, ascending when it is not; every filter and the term
    /// kept, from page one.
    pub(crate) fn sort_href(&self, column: &str) -> String {
        let direction = match &self.sort {
            Some(sort) if sort.column == column => sort.direction.flipped(),
            _ => Direction::Ascending,
        };
        let sort = Sort {
            column: column.to_string(),
            direction,
        };
        self.write(Some(&sort), 1)
    }

    /// Page `number`, every other key kept.
    pub(crate) fn page_href(&self, number: u64) -> String {
        self.write(self.sort.as_ref(), number)
    }

    /// The address, in the table's order (T5): the filters, `q`, the sort,
    /// `cols`, `per_page`, then `page` past the first.
    fn write(&self, sort: Option<&Sort>, page: u64) -> String {
        let mut pairs = self.filter_pairs(|_| true);
        if !self.q.is_empty() {
            pairs.push((Q.to_string(), self.q.clone()));
        }
        pairs.extend(sort.map(sort_pairs).unwrap_or_default());
        pairs.extend(self.cols_pair());
        if let Some(per_page) = self.per_page {
            pairs.push((PER_PAGE.to_string(), per_page.to_string()));
        }
        if page > 1 {
            pairs.push((PAGE.to_string(), page.to_string()));
        }
        if pairs.is_empty() {
            return self.path.clone();
        }
        let query = pairs
            .iter()
            .map(|(k, v)| {
                let value = query::encode(v);
                // `cols=title,views` reads as it was written, as the table
                // writes it (T34).
                let value = match k.as_str() {
                    COLS => value.replace("%2C", ","),
                    _ => value,
                };
                format!("{}={value}", query::encode(k))
            })
            .collect::<Vec<_>>()
            .join("&");
        format!("{}?{query}", self.path)
    }

    /// `cols`, when the columns are not the default.
    fn cols_pair(&self) -> Option<(String, String)> {
        self.cols
            .as_ref()
            .map(|cols| (COLS.to_string(), cols.join(",")))
    }

    fn filter_pairs(&self, keep: impl Fn(&Active) -> bool) -> Vec<(String, String)> {
        self.active
            .iter()
            .filter(|a| keep(a))
            .map(|a| (a.key(), a.value.as_input()))
            .collect()
    }

    /// What the filter form carries in hidden fields: a filter it has no
    /// field for (`views__ge=10`, `joined_at__lt=2026-12-01`), the sort and
    /// the page size. Not a value it draws, so emptying its field drops it
    /// (T108). Not the page: a new filter starts at page one.
    fn kept_by_filter_form(&self) -> Vec<(String, String)> {
        let mut pairs = self.filter_pairs(|a| !a.drawn());
        pairs.extend(self.sort.as_ref().map(sort_pairs).unwrap_or_default());
        pairs.extend(self.cols_pair());
        if let Some(per_page) = self.per_page {
            pairs.push((PER_PAGE.to_string(), per_page.to_string()));
        }
        pairs
    }

    /// What the columns form carries in hidden fields: every filter, `q`,
    /// the sort and the page size. Not `cols`, which its boxes send, and
    /// not the page: new columns start at page one.
    fn kept_by_columns_form(&self) -> Vec<(String, String)> {
        let mut pairs = self.filter_pairs(|_| true);
        if !self.q.is_empty() {
            pairs.push((Q.to_string(), self.q.clone()));
        }
        pairs.extend(self.sort.as_ref().map(sort_pairs).unwrap_or_default());
        if let Some(per_page) = self.per_page {
            pairs.push((PER_PAGE.to_string(), per_page.to_string()));
        }
        pairs
    }
}

/// The columns `cols` shows, out of `columns` (the list's columns), after
/// the move `moved`. `None` when they are `columns` in their order, so one
/// state has one address.
///
/// Every `cols` key counts, as a form of checkboxes sends one per box, and
/// each value is split at its commas. A name that is not one of `columns`
/// is dropped, and a repeated one counts once (T34); `cols` with no known
/// name is the default. `cols` is presentation, so it is never a 400 (T23).
/// A move that names no shown column, or goes past an end, changes nothing
/// (T90).
fn read_cols(
    pairs: &[(String, String)],
    columns: &[&ColumnDescriptor],
    moved: Option<&str>,
) -> Option<Vec<String>> {
    let default: Vec<String> = columns.iter().map(|c| c.name.clone()).collect();
    let mut shown: Vec<String> = Vec::new();
    for (_, value) in pairs.iter().filter(|(key, _)| key == COLS) {
        for name in value.split(',').map(str::trim) {
            if default.iter().any(|d| d == name) && !shown.iter().any(|s| s == name) {
                shown.push(name.to_string());
            }
        }
    }
    if shown.is_empty() {
        shown = default.clone();
    }
    if let Some((way, name)) = moved.and_then(|m| m.split_once(':')) {
        if let Some(at) = shown.iter().position(|s| s == name.trim()) {
            let other = match way {
                "up" => at.checked_sub(1),
                "down" => Some(at + 1).filter(|next| *next < shown.len()),
                _ => None,
            };
            if let Some(other) = other {
                shown.swap(at, other);
            }
        }
    }
    (shown != default).then_some(shown)
}

/// **The one place the admin writes its sort into a URL** (§16 Q3, T135).
///
/// It writes the one key every list writes (T5): `sort=title` ascending,
/// `sort=-title` descending. No `dir`. [`read_sort`] still reads the old
/// form, so an old bookmark sorts as it did, with no redirect.
pub(crate) fn sort_pairs(sort: &Sort) -> Vec<(String, String)> {
    let value = match sort.direction {
        Direction::Ascending => sort.column.clone(),
        Direction::Descending => format!("-{}", sort.column),
    };
    vec![(SORT.to_string(), value)]
}

/// The sort a URL asks for, in either form: `sort=-title` (the one the
/// admin writes, as every list does, T5) or `sort=title&dir=desc` (the one
/// it wrote before T135). A `dir` that is not `desc` is ascending, as
/// before; `dir` is read only beside a bare name. The old form stays
/// readable for good: without `dir`, an old `dir=desc` bookmark would sort
/// ascending in silence.
pub(crate) fn read_sort(sort: Option<&str>, dir: Option<&str>) -> Option<Sort> {
    let raw = sort?;
    let (direction, name) = query::sort(raw);
    if name.is_empty() {
        return None;
    }
    let direction = match (raw.starts_with('-'), dir) {
        (false, Some(dir)) => Direction::parse(dir),
        (false, None) => Direction::Ascending,
        (true, _) => match direction {
            brocanth_pagination::Direction::Descending => Direction::Descending,
            brocanth_pagination::Direction::Ascending => Direction::Ascending,
        },
    };
    Some(Sort {
        column: name.to_string(),
        direction,
    })
}

/// One column of the grid.
pub(crate) struct Column<'a> {
    /// The column.
    pub(crate) column: &'a ColumnDescriptor,
    /// Whether its header sorts.
    pub(crate) sortable: bool,
    /// Whether its cells are numbers, at the end of the line.
    pub(crate) numeric: bool,
}

/// One filter field, and its facet counts when it has them.
pub(crate) struct Faceted<'a> {
    /// The field.
    pub(crate) field: Field<'a>,
    /// The count beside each choice, under the rule and the other filters,
    /// in the order of [`FilterKind::choices`].
    pub(crate) counts: Option<Vec<usize>>,
}

/// One row of the grid, as the admin computed it.
pub(crate) struct Line {
    /// The key, in its URL form.
    pub(crate) key: String,
    /// What the record is called.
    pub(crate) label: String,
    /// The cells, in column order: text, and a link for a foreign key.
    pub(crate) cells: Vec<(String, Option<String>)>,
}

/// Everything [`view`] draws a list from.
pub(crate) struct Parts<'a> {
    /// The `<caption>`: the model's plural.
    pub(crate) caption: String,
    /// The columns shown, in their order.
    pub(crate) columns: Vec<Column<'a>>,
    /// Every column the list may show, in declared order: the boxes of the
    /// columns form.
    pub(crate) offered: Vec<&'a ColumnDescriptor>,
    /// The rows of the page.
    pub(crate) lines: Vec<Line>,
    /// The page.
    pub(crate) page: Page,
    /// The filter fields.
    pub(crate) fields: Vec<Faceted<'a>>,
    /// Whether the model has a column to search.
    pub(crate) searchable: bool,
    /// The actions this person may run, as key and label.
    pub(crate) actions: Vec<(String, String)>,
    /// Where the actions form posts.
    pub(crate) actions_href: String,
    /// What an empty list says.
    pub(crate) empty: String,
}

/// The list as a [`TableView`]: the second producer of the view (T7).
pub(crate) fn view(state: &ListState, parts: Parts<'_>) -> TableView {
    let headers = parts
        .columns
        .iter()
        .map(|c| {
            let sorted = state.sort.as_ref().filter(|s| s.column == c.column.name);
            HeaderView {
                id: c.column.name.clone(),
                label: c.column.label(),
                aria_sort: sorted.map(|s| match s.direction {
                    Direction::Ascending => "ascending",
                    Direction::Descending => "descending",
                }),
                sort_href: c.sortable.then(|| state.sort_href(&c.column.name)),
                align: align(c.numeric),
                // The admin pins no column and declares no width (§21).
                pin: None,
                width: None,
                style: None,
            }
        })
        .collect();

    let rows = parts
        .lines
        .into_iter()
        .map(|line| RowView {
            id: format!("{TABLE_ID}-row-{}", line.key),
            select_label: format!("Select {}", line.label),
            cells: line
                .cells
                .into_iter()
                .zip(&parts.columns)
                .map(|((text, href), c)| CellView {
                    text,
                    markup: None,
                    href,
                    align: align(c.numeric),
                    pin: None,
                    style: None,
                    title: None,
                })
                .collect(),
            key: line.key,
            // The admin pages by number, never in a window (§23).
            index: None,
        })
        .collect();

    let page = parts.page;
    let pager = Pager::with(page, Pager::SPAN, |n| state.page_href(n));
    let summary = match page.range() {
        Some((first, last)) => format!(
            "{first}–{last} of {total} · page {number} of {pages}",
            total = page.total(),
            number = page.number(),
            pages = page.total_pages()
        ),
        None => "Nothing to show".to_string(),
    };

    let words = Labels::default();
    let fields = parts
        .fields
        .iter()
        .map(|f| {
            let name = f.field.column.name.clone();
            let end = |compare: Compare, which: &str, label: &str| RangeEnd {
                name: format!("{name}__{}", compare.suffix()),
                id: format!("{TABLE_ID}-filter-{name}-{which}"),
                label: label.to_string(),
                value: state.value_of(&name, compare),
            };
            let kind = match (&f.field.kind, &f.counts) {
                (FilterKind::Int | FilterKind::Float, _) => FieldKind::Number,
                (FilterKind::Text, _) => FieldKind::Text,
                // Days, as the table draws `Kind::Date` and `Kind::SqlDate`
                // (T108, T125): from is `__ge`, to is `__le`, and both days
                // are kept.
                (FilterKind::Date | FilterKind::SqlDate, _) => FieldKind::Range(RangeView {
                    input: "date",
                    from: end(Compare::Ge, "from", &words.from),
                    to: end(Compare::Le, "to", &words.to),
                }),
                (kind, counts) => FieldKind::Choice(
                    kind.choices()
                        .into_iter()
                        .enumerate()
                        .map(|(i, (value, text))| {
                            let label = match counts.as_ref().and_then(|c| c.get(i)) {
                                Some(n) => format!("{text} ({n})"),
                                None => text,
                            };
                            (value.as_input(), label)
                        })
                        .collect(),
                ),
            };
            FieldView {
                id: format!("{TABLE_ID}-filter-{name}"),
                label: f.field.column.label(),
                value: state.value_of(&name, Compare::Eq),
                name,
                kind,
                // As `Col::facet` fills it (T84): the numbers, in the order
                // of the choices, which the labels already end with.
                counts: f.counts.iter().flatten().map(|n| *n as u64).collect(),
            }
        })
        .collect();
    let path = state.path.clone();
    let filters = FiltersView {
        id: format!("{TABLE_ID}-filters"),
        action: path.clone(),
        fields,
        search: parts.searchable.then(|| state.q.clone()),
        search_name: Q,
        hidden: state.kept_by_filter_form(),
    };

    // The columns form (§4.7, T109): a box per column of the list, the
    // shown ones first in their order, each with its move buttons, as the
    // table draws them. The admin pins no column, so a shown column moves
    // past any shown neighbour.
    let shown = parts.columns.len();
    let hidden = parts
        .offered
        .iter()
        .copied()
        .filter(|o| !parts.columns.iter().any(|c| c.column.name == o.name));
    let options = parts
        .columns
        .iter()
        .map(|c| c.column)
        .chain(hidden)
        .enumerate()
        .map(|(at, column)| {
            let label = column.label();
            let checked = at < shown;
            let button = |up: bool| MoveButton {
                value: format!("{}:{}", if up { "up" } else { "down" }, column.name),
                label: if up {
                    (words.move_up)(&label)
                } else {
                    (words.move_down)(&label)
                },
            };
            ColumnOption {
                value: column.name.clone(),
                id: format!("{TABLE_ID}-col-{}", column.name),
                up: (checked && at > 0).then(|| button(true)),
                down: (checked && at + 1 < shown).then(|| button(false)),
                label,
                checked,
            }
        })
        .collect();
    let columns = ColumnsView {
        id: format!("{TABLE_ID}-columns"),
        action: path.clone(),
        name: COLS,
        move_name: MOVE,
        options,
        hidden: state.kept_by_columns_form(),
    };

    let mut query = state.filter_pairs(|_| true);
    if !state.q.is_empty() {
        query.push((Q.to_string(), state.q.clone()));
    }
    let actions = (!parts.actions.is_empty()).then(|| ActionsView {
        id: format!("{TABLE_ID}-actions"),
        action: parts.actions_href.clone(),
        actions: parts.actions.clone(),
        query: query
            .iter()
            .map(|(k, v)| format!("{}={}", query::encode(k), query::encode(v)))
            .collect::<Vec<_>>()
            .join("&"),
        total: page.total(),
        matching_label: String::new(),
        hidden: Vec::new(),
    });

    let labels = Labels {
        empty: parts.empty,
        ..Labels::default()
    };
    TableView {
        id: TABLE_ID.to_string(),
        caption: parts.caption,
        headers,
        rows,
        pager,
        summary,
        // The data source counts every row: no planner's estimate.
        estimated: false,
        empty: page.is_empty(),
        filters,
        columns,
        actions,
        labels,
        // No "load more" and no window: the admin pages by number.
        more: None,
        window: None,
    }
}

fn align(numeric: bool) -> &'static str {
    if numeric {
        "end"
    } else {
        "start"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sort(column: &str, direction: Direction) -> Option<Sort> {
        Some(Sort {
            column: column.into(),
            direction,
        })
    }

    #[test]
    fn both_sort_forms_read_and_the_shared_one_is_written() {
        use Direction::{Ascending, Descending};
        assert_eq!(
            read_sort(Some("views"), Some("desc")),
            sort("views", Descending)
        );
        assert_eq!(
            read_sort(Some("views"), Some("sideways")),
            sort("views", Ascending)
        );
        assert_eq!(read_sort(Some("views"), None), sort("views", Ascending));
        assert_eq!(read_sort(Some("-views"), None), sort("views", Descending));
        // `dir` reads only beside a bare name: the `-` says it all.
        assert_eq!(
            read_sort(Some("-views"), Some("asc")),
            sort("views", Descending)
        );
        assert_eq!(read_sort(Some(" views"), None), sort("views", Ascending));
        assert_eq!(read_sort(Some(""), Some("desc")), None);
        assert_eq!(read_sort(None, Some("desc")), None);

        let written = |direction| {
            sort_pairs(&Sort {
                column: "views".into(),
                direction,
            })
        };
        assert_eq!(
            written(Descending),
            [("sort".to_string(), "-views".to_string())]
        );
        assert_eq!(
            written(Ascending),
            [("sort".to_string(), "views".to_string())]
        );
    }
}
