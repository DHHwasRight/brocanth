//! The headless view: what a template needs to draw a table, and nothing it
//! has to compute (T6).

use brocanth_filters::{Direction, Kind, Lookup};
use brocanth_pagination::{Page, Pager};
use brocanth_policy::Entity;

use crate::state::{TableState, Q};
use crate::table::Labels;

/// Everything a template needs to draw one table, as plain values.
///
/// The shipped components (`views`, feature `rsx`) draw it with no class;
/// a project, or the admin, draws its own from the same value.
#[derive(Clone, Debug)]
pub struct TableView {
    /// The table's id: the wrapper's `id`, and the start of every other id.
    pub id: String,
    /// The `<caption>`.
    pub caption: String,
    /// The headers of the visible columns, in order.
    pub headers: Vec<HeaderView>,
    /// The rows of this page.
    pub rows: Vec<RowView>,
    /// The page links.
    pub pager: Pager,
    /// `Showing 21–40 of 312 rows`, or the empty text.
    pub summary: String,
    /// Whether the list is empty: draw [`Labels::empty`] instead of a body.
    pub empty: bool,
    /// The filter form.
    pub filters: FiltersView,
    /// The columns form.
    pub columns: ColumnsView,
    /// The actions form, when the table declares an action.
    pub actions: Option<ActionsView>,
    /// The words.
    pub labels: Labels,
}

/// One column header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeaderView {
    /// The column's id.
    pub id: String,
    /// What it says.
    pub label: String,
    /// `ascending` or `descending` on the sorted column, `None` on every
    /// other: the `aria-sort` attribute.
    pub aria_sort: Option<&'static str>,
    /// The sort link, when the column sorts.
    pub sort_href: Option<String>,
    /// `start` or `end`: the `data-align` hook.
    pub align: &'static str,
}

impl HeaderView {
    /// The arrow after the label, `aria-hidden`: `▲`, `▼`, or nothing.
    pub fn arrow(&self) -> &'static str {
        match self.aria_sort {
            Some("ascending") => "▲",
            Some("descending") => "▼",
            _ => "",
        }
    }
}

/// One row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowView {
    /// `{table}-row-{key}`: a morph matches rows by it after a sort (T22).
    pub id: String,
    /// The primary key, as the checkbox posts it.
    pub key: String,
    /// The cells of the visible columns, in order.
    pub cells: Vec<CellView>,
    /// The checkbox's label: `Select "Hello world"`.
    pub select_label: String,
}

/// One cell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CellView {
    /// The text, to escape.
    pub text: String,
    /// Markup a template rendered and escaped, drawn as it is. Set for a
    /// column declared with `Col::cell`; `text` is then empty.
    pub markup: Option<String>,
    /// The link around the cell's content.
    pub href: Option<String>,
    /// `start` or `end`: the `data-align` hook.
    pub align: &'static str,
}

/// The filter form: a GET form to the list's own path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FiltersView {
    /// The form's id: `{table}-filters`.
    pub id: String,
    /// Where it submits: the list's path.
    pub action: String,
    /// One field per filterable column, in declaration order.
    pub fields: Vec<FieldView>,
    /// The search field's value, when the table has a search.
    pub search: Option<String>,
    /// The search field's name: `q`.
    pub search_name: &'static str,
    /// The rest of the state, as hidden fields: the sort, the columns, the
    /// page size. The page is left out: a new filter starts at page one.
    pub hidden: Vec<(String, String)>,
}

impl FiltersView {
    /// Whether the form has anything to show.
    pub fn is_empty(&self) -> bool {
        self.fields.is_empty() && self.search.is_none()
    }
}

/// One filter field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldView {
    /// The query key: the column's id.
    pub name: String,
    /// The field's id: `{table}-filter-{column}`, for its `<label for>`.
    pub id: String,
    /// The label: the column's.
    pub label: String,
    /// What to draw.
    pub kind: FieldKind,
    /// The value the request set, or empty.
    pub value: String,
    /// With `Col::facet`, the rows of each choice, in the order of the
    /// choices; the choice's label already ends with it: "draft (3)".
    /// Empty without a facet.
    pub counts: Vec<u64>,
}

/// How a filter field is drawn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FieldKind {
    /// `<input type="text">`.
    Text,
    /// `<input type="number">`.
    Number,
    /// A `<select>` with "any" first, then these values, each with its
    /// label.
    Choice(Vec<(String, String)>),
}

/// The columns form: a GET form of checkboxes in a `<details>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColumnsView {
    /// The form's id: `{table}-columns`.
    pub id: String,
    /// Where it submits: the list's path.
    pub action: String,
    /// The field name: `cols`.
    pub name: &'static str,
    /// Every column, shown ones first in their order, then the others.
    pub options: Vec<ColumnOption>,
    /// The rest of the state, as hidden fields.
    pub hidden: Vec<(String, String)>,
}

/// One column in the columns form.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColumnOption {
    /// The column's id: the checkbox's value.
    pub value: String,
    /// The checkbox's id: `{table}-col-{column}`.
    pub id: String,
    /// The label.
    pub label: String,
    /// Whether it is shown now: the box is ticked.
    pub checked: bool,
}

/// The actions form: a POST form the rows' checkboxes join by `form=`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionsView {
    /// The form's id: `{table}-actions`, which each checkbox names.
    pub id: String,
    /// Where it posts: the list's path.
    pub action: String,
    /// The actions, as value and label.
    pub actions: Vec<(String, String)>,
    /// The filters and `q`, posted with `scope=matching` (T9).
    pub query: String,
    /// The rows the filters match.
    pub total: u64,
    /// The second button's text.
    pub matching_label: String,
    /// Hidden fields the page adds: a CSRF token.
    pub hidden: Vec<(String, String)>,
}

impl TableView {
    /// Adds a hidden field to the actions form: the CSRF token of a project
    /// with `middleware-csrf`.
    pub fn with_action_field(mut self, name: &str, value: &str) -> Self {
        if let Some(actions) = &mut self.actions {
            actions.hidden.push((name.to_string(), value.to_string()));
        }
        self
    }

    /// The `id` of the form the rows' checkboxes join.
    pub fn actions_form(&self) -> &str {
        self.actions.as_ref().map_or("", |a| a.id.as_str())
    }
}

impl<E: Entity, R: 'static> TableState<'_, E, R> {
    /// The view of `rows` on `page`: what [`Loaded::view`](crate::Loaded)
    /// gives. Private, so a view is only ever drawn from loaded rows (T4).
    pub(crate) fn view_of(
        &self,
        rows: &[R],
        page: Page,
        facets: &[(&'static str, Vec<(String, u64)>)],
    ) -> TableView {
        let table = self.table;
        let id = table.id.to_string();
        let labels = table.labels.clone();
        let visible = self.visible();
        let sort = self.sort();

        let headers = visible
            .iter()
            .map(|col| {
                let sorted = sort.filter(|s| col.sort.is_some() && s.name == col.id);
                HeaderView {
                    id: col.id.to_string(),
                    label: col.label.clone(),
                    aria_sort: sorted.map(|s| match s.direction {
                        Direction::Ascending => "ascending",
                        Direction::Descending => "descending",
                    }),
                    sort_href: col.sort.map(|_| self.sort_href(col.id)),
                    align: col.align.as_str(),
                }
            })
            .collect();

        let rows = rows
            .iter()
            .map(|row| {
                let key = (table.key)(row);
                let cells: Vec<CellView> = visible
                    .iter()
                    .map(|col| {
                        let (text, markup) = col.text_of(row);
                        CellView {
                            text,
                            markup,
                            href: col.link.as_ref().map(|href| href(row)),
                            align: col.align.as_str(),
                        }
                    })
                    .collect();
                let name = cells
                    .first()
                    .map(|c| c.text.clone())
                    .filter(|t| !t.is_empty())
                    .unwrap_or_else(|| key.clone());
                RowView {
                    id: format!("{id}-row-{key}"),
                    select_label: (labels.select)(&name),
                    key,
                    cells,
                }
            })
            .collect();

        let pager = Pager::with(page, Pager::SPAN, |n| self.page_href(n));
        let summary = match page.range() {
            Some((first, last)) => (labels.summary)(first, last, page.total()),
            None => labels.empty.clone(),
        };

        // Every filterable column, shown or not: a hidden column still
        // filters.
        let fields = table
            .columns
            .iter()
            .filter_map(|col| {
                let (_, kind) = col.filter?;
                let mut kind = match kind {
                    Kind::Int | Kind::Float => FieldKind::Number,
                    Kind::Text => FieldKind::Text,
                    Kind::Choice(words) => FieldKind::Choice(
                        words
                            .iter()
                            .map(|w| ((*w).to_string(), (*w).to_string()))
                            .collect(),
                    ),
                    Kind::Bool => FieldKind::Choice(vec![
                        ("true".into(), labels.yes.clone()),
                        ("false".into(), labels.no.clone()),
                    ]),
                };
                let mut counts = Vec::new();
                if let (FieldKind::Choice(options), Some((_, found))) =
                    (&mut kind, facets.iter().find(|(c, _)| *c == col.id))
                {
                    for (value, label) in options.iter_mut() {
                        let n = found
                            .iter()
                            .find(|(v, _)| v == value)
                            .map_or(0, |(_, n)| *n);
                        label.push_str(&format!(" ({n})"));
                        counts.push(n);
                    }
                }
                Some(FieldView {
                    name: col.id.to_string(),
                    id: format!("{id}-filter-{}", col.id),
                    label: col.label.clone(),
                    kind,
                    counts,
                    value: self
                        .applied
                        .value(col.id, Lookup::Eq)
                        .unwrap_or_default()
                        .to_string(),
                })
            })
            .collect();
        let filters = FiltersView {
            id: format!("{id}-filters"),
            action: self.path.clone(),
            fields,
            search: table.searchable().then(|| self.q.clone()),
            search_name: Q,
            hidden: self.kept_by_filter_form(),
        };

        let shown = self.visible_indexes();
        let others = (0..table.columns.len()).filter(|i| !shown.contains(i));
        let options = shown
            .iter()
            .copied()
            .chain(others)
            .map(|i| {
                let col = &table.columns[i];
                ColumnOption {
                    value: col.id.to_string(),
                    id: format!("{id}-col-{}", col.id),
                    label: col.label.clone(),
                    checked: shown.contains(&i),
                }
            })
            .collect();
        let columns = ColumnsView {
            id: format!("{id}-columns"),
            action: self.path.clone(),
            name: crate::state::COLS,
            options,
            hidden: self.kept_by_columns_form(),
        };

        let actions = (!table.actions.is_empty()).then(|| ActionsView {
            id: format!("{id}-actions"),
            action: self.path.clone(),
            actions: table
                .actions
                .iter()
                .map(|a| (a.key.to_string(), a.label.clone()))
                .collect(),
            query: self.filter_query(),
            total: page.total(),
            matching_label: (labels.apply_matching)(page.total()),
            hidden: Vec::new(),
        });

        TableView {
            id,
            caption: table.caption.clone(),
            headers,
            rows,
            pager,
            summary,
            empty: page.is_empty(),
            filters,
            columns,
            actions,
            labels,
        }
    }
}

#[cfg(feature = "postgres")]
impl<E: Entity, R: 'static> crate::Loaded<'_, E, R> {
    /// The view of this page, for a template.
    pub fn view(&self) -> TableView {
        self.state.view_of(&self.rows, self.page, &self.facets)
    }
}
