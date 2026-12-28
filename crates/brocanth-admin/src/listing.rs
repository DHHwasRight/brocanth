//! The list screen's state, read from its URL, and the `TableView` the
//! screen draws from it (docs/tanstack.md §4.9 and §21).
//!
//! The admin builds its list from a runtime [`ModelDescriptor`], not from a
//! column enum, so it cannot use `brocanth_table::TableState`, which is
//! typed over a policy entity. [`ListState`] is the second reader of the
//! same keys (T5, T51): a filter per column (`role=editor`,
//! `views__ge=10`), `q`, `sort`, `per_page` and `page`. [`view`] is the
//! second producer of the same [`TableView`] (T7).
//!
//! Two owner questions are open (docs/tanstack.md §16), and each answer
//! changes one function here:
//!
//! - Q3, the sort's URL: [`sort_pairs`] writes it. It writes today's form,
//!   `sort=x&dir=desc`; [`read_sort`] reads that form and `sort=-x`.
//! - Q4, a value the list refuses: [`ListState::read`] drops it, as the
//!   admin always did, and shows the list without it.

use brocanth_pagination::query;
use brocanth_pagination::{Page, Pager};
use brocanth_table::filters::MAX_VALUES;
use brocanth_table::{
    ActionsView, CellView, ColumnOption, ColumnsView, FieldKind, FieldView, FiltersView,
    HeaderView, Labels, RowView, TableView,
};

use crate::data::{Compare, Filter};
use crate::model::{ColumnDescriptor, ColumnKind, ModelDescriptor, Value};
use crate::query::{Direction, Sort};

/// The search term's key.
const Q: &str = "q";
/// The sort column's key.
const SORT: &str = "sort";
/// The sort direction's key, of today's sort URL (§16 Q3).
const DIR: &str = "dir";
/// The page's key.
const PAGE: &str = "page";
/// The page size's key.
const PER_PAGE: &str = "per_page";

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
}

impl FilterKind {
    /// The filter a column takes, or `None`: a long text, a date, a time,
    /// JSON, binary and an unknown kind take none (T52).
    pub(crate) fn of(column: &ColumnDescriptor) -> Option<FilterKind> {
        if !column.variants.is_empty() {
            return Some(FilterKind::Choice(column.variants.clone()));
        }
        match column.kind {
            ColumnKind::Integer => Some(FilterKind::Int),
            ColumnKind::Float | ColumnKind::Decimal => Some(FilterKind::Float),
            ColumnKind::Boolean => Some(FilterKind::Bool),
            ColumnKind::Text | ColumnKind::Uuid | ColumnKind::Enumeration => Some(FilterKind::Text),
            ColumnKind::LongText
            | ColumnKind::Date
            | ColumnKind::Time
            | ColumnKind::DateTime
            | ColumnKind::Json
            | ColumnKind::Binary
            | ColumnKind::Unknown => None,
        }
    }

    /// Whether the form shows a count beside each choice (§4.8).
    pub(crate) fn faceted(&self) -> bool {
        matches!(self, FilterKind::Bool | FilterKind::Choice(_))
    }

    /// The comparisons the URL may ask for: an order only for a number.
    fn compares(&self) -> &'static [Compare] {
        match self {
            FilterKind::Int | FilterKind::Float => Compare::ALL,
            FilterKind::Bool => &[Compare::Eq],
            FilterKind::Text | FilterKind::Choice(_) => &[Compare::Eq, Compare::Ne],
        }
    }

    fn parse(&self, raw: &str) -> Option<Value> {
        let raw_trimmed = raw.trim();
        match self {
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

/// One filter the URL set.
#[derive(Clone, Debug, PartialEq)]
struct Active {
    column: String,
    compare: Compare,
    value: Value,
}

impl Active {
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
    active: Vec<Active>,
}

impl ListState {
    /// Reads the list at `path` from `query_string`.
    ///
    /// **§16 Q4 is open: a value the list refuses is dropped, and the list
    /// shows without it**, as the admin always did. A page that is not a
    /// number is page one; a sort on a column the model does not have, or
    /// may not sort on, is no sort; a filter of the wrong kind, or with a
    /// comparison its kind does not take, is no filter. An answer of "a 400
    /// with a `help:` line" changes this function alone: it returns an
    /// error where it now `continue`s.
    ///
    /// A key the list does not read is dropped: the list owns its whole
    /// query, and `done` and `n` (the line after an action) must not follow
    /// the person from link to link.
    pub(crate) fn read(
        path: &str,
        query_string: &str,
        fields: &[Field<'_>],
        model: &ModelDescriptor,
        sortable: &[String],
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
            active,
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
            let grouped = out.iter_mut().find(|f| {
                f.compare == Compare::Eq
                    && active.compare == Compare::Eq
                    && f.column == active.column
            });
            match grouped {
                Some(filter) => filter.values.push(active.value.clone()),
                None => out.push(Filter {
                    column: active.column.clone(),
                    compare: active.compare,
                    values: vec![active.value.clone()],
                }),
            }
        }
        out
    }

    /// The first equal value on `column`, as a form field shows it.
    fn value_of(&self, column: &str) -> String {
        self.active
            .iter()
            .find(|a| a.column == column && a.compare == Compare::Eq)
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

    /// The address, in one order: the filters, `q`, the sort, `per_page`,
    /// then `page` past the first.
    fn write(&self, sort: Option<&Sort>, page: u64) -> String {
        let mut pairs = self.filter_pairs(|_| true);
        if !self.q.is_empty() {
            pairs.push((Q.to_string(), self.q.clone()));
        }
        pairs.extend(sort.map(sort_pairs).unwrap_or_default());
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
            .map(|(k, v)| format!("{}={}", query::encode(k), query::encode(v)))
            .collect::<Vec<_>>()
            .join("&");
        format!("{}?{query}", self.path)
    }

    fn filter_pairs(&self, keep: impl Fn(&Active) -> bool) -> Vec<(String, String)> {
        self.active
            .iter()
            .filter(|a| keep(a))
            .map(|a| (a.key(), a.value.as_input()))
            .collect()
    }

    /// What the filter form carries in hidden fields: a filter it has no
    /// field for (`views__ge=10`), the sort and the page size. Not the page:
    /// a new filter starts at page one.
    fn kept_by_filter_form(&self) -> Vec<(String, String)> {
        let mut pairs = self.filter_pairs(|a| a.compare != Compare::Eq);
        pairs.extend(self.sort.as_ref().map(sort_pairs).unwrap_or_default());
        if let Some(per_page) = self.per_page {
            pairs.push((PER_PAGE.to_string(), per_page.to_string()));
        }
        pairs
    }
}

/// **The one place the admin writes its sort into a URL** (§16 Q3, open).
///
/// It writes today's form, `sort=title&dir=desc`, so no admin URL changes
/// until the owner answers. A "yes" makes this `sort=-title` (T5) and adds
/// a 308 from the old form in `Admin::dispatch`; [`read_sort`] already
/// reads both.
pub(crate) fn sort_pairs(sort: &Sort) -> Vec<(String, String)> {
    vec![
        (SORT.to_string(), sort.column.clone()),
        (DIR.to_string(), sort.direction.as_str().to_string()),
    ]
}

/// The sort a URL asks for, in either form: `sort=title&dir=desc` (the
/// admin's) or `sort=-title` (every other list's, T5). A `dir` that is not
/// `desc` is ascending, as before; `dir` is read only beside a bare name.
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
    /// The columns shown.
    pub(crate) columns: Vec<Column<'a>>,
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

    let fields = parts
        .fields
        .iter()
        .map(|f| {
            let name = f.field.column.name.clone();
            let kind = match (&f.field.kind, &f.counts) {
                (FilterKind::Int | FilterKind::Float, _) => FieldKind::Number,
                (FilterKind::Text, _) => FieldKind::Text,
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
                value: state.value_of(&name),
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

    // The admin draws no columns menu: its columns are `list_columns`.
    let columns = ColumnsView {
        id: format!("{TABLE_ID}-columns"),
        action: path.clone(),
        name: brocanth_table::COLS,
        move_name: brocanth_table::MOVE,
        options: parts
            .columns
            .iter()
            .map(|c| ColumnOption {
                value: c.column.name.clone(),
                id: format!("{TABLE_ID}-col-{}", c.column.name),
                label: c.column.label(),
                checked: true,
                up: None,
                down: None,
            })
            .collect(),
        hidden: Vec::new(),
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
    fn both_sort_forms_read_and_the_old_one_is_written() {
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

        let written = sort_pairs(&Sort {
            column: "views".into(),
            direction: Descending,
        });
        assert_eq!(
            written,
            [
                ("sort".to_string(), "views".to_string()),
                ("dir".to_string(), "desc".to_string())
            ]
        );
    }
}
