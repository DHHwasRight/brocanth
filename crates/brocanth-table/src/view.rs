//! The headless view: what a template needs to draw a table, and nothing it
//! has to compute (T6).

use brocanth_filters::{Direction, Kind, Lookup};
use brocanth_pagination::{Cursor, Page, Pager};
use brocanth_policy::Entity;

use crate::state::{move_value, TableState, MOVE, Q};
use crate::table::{Col, Labels, Pin};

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
    /// Whether the total is the planner's estimate (`Table::estimate_count`):
    /// the summary then says "about".
    pub estimated: bool,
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
    /// The "load more" row, on a table that pages by cursor
    /// ([`Table::more`](crate::Table::more)).
    pub more: Option<MoreView>,
    /// The window, on a table that is one
    /// ([`Table::window`](crate::Table::window)).
    pub window: Option<WindowView>,
}

/// The last row of a "load more" table (T19): the range this page shows,
/// and the next page's link. With dp-swap the row fetches the next page
/// when it scrolls into view, and puts that page's rows, and its own last
/// row, in its place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MoreView {
    /// The row's id: `{table}-more`.
    pub id: String,
    /// What the fetch takes from the next page: its rows,
    /// `#{table}-rows > tr`.
    pub select: String,
    /// The next page: `after=` the last row's cursor. `None` on the last
    /// page.
    pub next: Option<String>,
    /// The previous page: `before=` the first row's cursor. `None` on the
    /// first page.
    pub previous: Option<String>,
    /// `Showing 21–40 of 312 rows`: the rows this page added.
    pub range: String,
    /// The cells the row spans: the visible columns, and the checkbox
    /// column when the table has actions.
    pub colspan: usize,
}

impl MoreView {
    /// The attributes that make the row fetch the next page with dp-swap
    /// when it is revealed, and replace itself with that page's rows:
    /// `dp-get`, `dp-trigger="revealed"`, `dp-target="this"`,
    /// `dp-swap="outerHTML"`, `dp-select` and `dp-push-url="false"`. Empty
    /// on the last page.
    pub fn attrs(&self) -> Vec<(&'static str, String)> {
        let Some(next) = &self.next else {
            return Vec::new();
        };
        vec![
            ("dp-get", next.clone()),
            ("dp-trigger", "revealed".to_string()),
            ("dp-target", "this".to_string()),
            ("dp-swap", "outerHTML".to_string()),
            ("dp-select", self.select.clone()),
            ("dp-push-url", "false".to_string()),
        ]
    }
}

/// A window over the whole count (T20): what `dpwindow.js` reads from the
/// `<table>` to size the spacers and fetch the windows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowView {
    /// Rows a window holds: the page size.
    pub rows: u64,
    /// The height of one row, in CSS pixels.
    pub row_height: u32,
    /// Every matching row: `aria-rowcount` counts them, and the header row.
    pub count: u64,
    /// The rows a window can reach: those on the pages before the deepest
    /// offset. The scrollable height is this many rows.
    pub reachable: u64,
    /// The first page's link: a window is the same link with `page` set.
    pub href: String,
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
    /// `start` or `end` on a pinned column: the `data-pin` hook.
    pub pin: Option<&'static str>,
    /// The declared width hint, in `rem`.
    pub width: Option<u16>,
    /// The inline `style` of the width hint and, on a pinned column, of
    /// `position: sticky` at its offset (§4.7).
    pub style: Option<String>,
}

impl HeaderView {
    /// The attributes of the width and the pin, for a spread:
    /// `<th { ...header.layout() }>`. Each one that is `None` is left out.
    pub fn layout(&self) -> [(&'static str, Option<&str>); 2] {
        [("data-pin", self.pin), ("style", self.style.as_deref())]
    }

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
    /// The row's place in the whole list, counting the header row as one:
    /// `aria-rowindex`. Set in a window, where the rows on the page are a
    /// slice of the list.
    pub index: Option<u64>,
}

impl RowView {
    /// The row's attributes: its `id` (T22), and `aria-rowindex` in a
    /// window. Spread them on a `<tr>` drawn by hand, so a morph and the
    /// window find the row.
    pub fn attrs(&self) -> Vec<(&'static str, String)> {
        let mut attrs = vec![("id", self.id.clone())];
        if let Some(index) = self.index {
            attrs.push(("aria-rowindex", index.to_string()));
        }
        attrs
    }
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
    /// `start` or `end` in a pinned column: the `data-pin` hook.
    pub pin: Option<&'static str>,
    /// The inline `style` of `position: sticky` at the column's offset, in a
    /// pinned column.
    pub style: Option<String>,
    /// The full text, as a `title`, where the cell may be cut: in a
    /// window, whose rows have a fixed height.
    pub title: Option<String>,
}

impl CellView {
    /// The attributes of the pin, for a spread: `<td { ...cell.layout() }>`.
    pub fn layout(&self) -> [(&'static str, Option<&str>); 2] {
        [("data-pin", self.pin), ("style", self.style.as_deref())]
    }

    /// Every attribute of the cell, for a spread: `data-align`, the pin's
    /// (`data-pin`, `style`) in a pinned column, and `title` where it is
    /// set.
    pub fn attrs(&self) -> Vec<(&'static str, String)> {
        let mut attrs = vec![("data-align", self.align.to_string())];
        for (name, value) in self.layout() {
            if let Some(value) = value {
                attrs.push((name, value.to_string()));
            }
        }
        if let Some(title) = &self.title {
            attrs.push(("title", title.clone()));
        }
        attrs
    }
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
    /// A `<fieldset>` with the field's label as its legend, and two
    /// inputs, from and to. The field's own `id` is the fieldset's, and
    /// its `value` is empty.
    Range(RangeView),
}

/// A date or date-time filter: two inputs, from (`{name}__ge`) and to
/// (`{name}__le`). Both ends are kept (T105).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RangeView {
    /// The inputs' type: `date` or `datetime-local`.
    pub input: &'static str,
    /// The first end: `{name}__ge`.
    pub from: RangeEnd,
    /// The last end: `{name}__le`.
    pub to: RangeEnd,
}

/// One end of a [`FieldKind::Range`]: an input with its own label.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RangeEnd {
    /// The query key: `created__ge` or `created__le`.
    pub name: String,
    /// The input's id: `{table}-filter-{column}-from` or `-to`.
    pub id: String,
    /// Its label: [`Labels::from`] or [`Labels::to`].
    pub label: String,
    /// The value the request set, as it was written, or empty.
    pub value: String,
}

fn kind_is_datetime(kind: &FieldKind) -> bool {
    matches!(kind, FieldKind::Range(range) if range.input == "datetime-local")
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
    /// The move buttons' name: `move`.
    pub move_name: &'static str,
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
    /// The button that moves it one place up, on a shown column with a
    /// shown neighbour above it in its pin group.
    pub up: Option<MoveButton>,
    /// The button that moves it one place down.
    pub down: Option<MoveButton>,
}

/// A submit button of the columns form that moves one column (§4.7). The
/// form sends the ticked boxes and `move=<value>`; the state applies the
/// move to them. No script.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MoveButton {
    /// `up:status` or `down:status`.
    pub value: String,
    /// The button's name to a screen reader: `Move “Status” up`. Its
    /// visible text is an arrow, `aria-hidden`.
    pub label: String,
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

    /// The id of the header's select-all box: `{table}-select-all`. The box
    /// joins the actions form by `form=` and has no `name`, so a submit
    /// never sends it; it stays `hidden` until dp-window's script shows it
    /// (`docs/tanstack.md` §27).
    pub fn select_all_id(&self) -> String {
        format!("{}-select-all", self.id)
    }

    /// The `<tbody>`'s id: `{table}-rows`. "Load more" and the window take
    /// the next rows from the same element of the next page.
    pub fn rows_id(&self) -> String {
        format!("{}-rows", self.id)
    }

    /// The `<table>`'s attributes in a window: `aria-rowcount` (every
    /// matching row, and the header row), `data-table-window`, and what
    /// `dpwindow.js` reads: `data-window-rows`, `data-window-height`,
    /// `data-window-reachable`, `data-window-href`. Empty otherwise.
    pub fn grid_attrs(&self) -> Vec<(&'static str, String)> {
        let Some(window) = &self.window else {
            return Vec::new();
        };
        vec![
            ("aria-rowcount", (window.count + 1).to_string()),
            ("data-table-window", String::new()),
            ("data-window-rows", window.rows.to_string()),
            ("data-window-height", window.row_height.to_string()),
            ("data-window-reachable", window.reachable.to_string()),
            ("data-window-href", window.href.clone()),
        ]
    }

    /// The header row's attributes: `aria-rowindex="1"` in a window, where
    /// the rows count from it. Empty otherwise.
    pub fn header_attrs(&self) -> Vec<(&'static str, String)> {
        if self.window.is_some() {
            vec![("aria-rowindex", "1".to_string())]
        } else {
            Vec::new()
        }
    }
}

/// Where a "load more" page sits: the position of its first row in the
/// whole list, from one, and the cursors of the pages on either side.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct More {
    pub(crate) first: u64,
    pub(crate) next: Option<Cursor>,
    pub(crate) previous: Option<Cursor>,
}

impl<E: Entity, R: 'static> TableState<'_, E, R> {
    /// The view of `rows` on `page`: what [`Loaded::view`](crate::Loaded)
    /// gives. Private, so a view is only ever drawn from loaded rows (T4).
    pub(crate) fn view_of(
        &self,
        rows: &[R],
        page: Page,
        facets: &[(&'static str, Vec<(String, u64)>)],
        estimated: bool,
        more: Option<&More>,
    ) -> TableView {
        let table = self.table;
        let id = table.id.to_string();
        let labels = table.labels.clone();
        let visible = self.visible();
        let sort = self.sort();
        let layout = layout(&visible);
        let window = table.windowed();

        let headers = visible
            .iter()
            .zip(&layout)
            .map(|(col, place)| {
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
                    pin: col.pin.map(Pin::as_str),
                    width: col.width,
                    style: place.header.clone(),
                }
            })
            .collect();

        let drawn = rows.len() as u64;
        let rows = rows
            .iter()
            .zip(0_u64..)
            .map(|(row, at)| {
                let key = (table.key)(row);
                let cells: Vec<CellView> = visible
                    .iter()
                    .zip(&layout)
                    .map(|(col, place)| {
                        let (text, markup) = col.text_of(row);
                        CellView {
                            title: (window.is_some() && !text.is_empty()).then(|| text.clone()),
                            text,
                            markup,
                            href: col.link.as_ref().map(|href| href(row)),
                            align: col.align.as_str(),
                            pin: col.pin.map(Pin::as_str),
                            style: place.cell.clone(),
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
                    // The header row is 1, the first data row 2.
                    index: window.map(|_| page.offset() + at + 2),
                }
            })
            .collect();

        // A window's pager stops before the deepest offset, as the script
        // does; its summary still counts every row.
        let pager_page = match window {
            Some(window) => Page::new(
                page.number(),
                page.per_page(),
                window.reachable(page.total()),
            ),
            None => page,
        };
        let pager = Pager::with(pager_page, Pager::SPAN, |n| self.page_href(n));
        let summary = match more {
            Some(more) if drawn > 0 => {
                (labels.summary)(more.first, more.first + drawn - 1, page.total())
            }
            Some(_) => labels.empty.clone(),
            None => match page.range() {
                Some((first, last)) if estimated => {
                    (labels.summary_about)(first, last, page.total())
                }
                Some((first, last)) => (labels.summary)(first, last, page.total()),
                None => labels.empty.clone(),
            },
        };
        let more = more.map(|more| MoreView {
            id: format!("{id}-more"),
            select: format!("#{id}-rows > tr"),
            next: more.next.as_ref().map(|c| self.after_href(c)),
            previous: more.previous.as_ref().map(|c| self.before_href(c)),
            range: summary.clone(),
            colspan: visible.len() + usize::from(!table.actions.is_empty()),
        });
        let window = window.map(|window| WindowView {
            rows: page.per_page(),
            row_height: window.row_height,
            count: page.total(),
            reachable: window.reachable(page.total()),
            href: self.page_href(1),
        });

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
                    Kind::Date | Kind::DateTime | Kind::SqlDate => {
                        let end = |lookup: Lookup, which: &str, label: &str| RangeEnd {
                            name: format!("{}__{}", col.id, lookup.suffix()),
                            id: format!("{id}-filter-{}-{which}", col.id),
                            label: label.to_string(),
                            value: self
                                .applied
                                .value(col.id, lookup)
                                .unwrap_or_default()
                                .to_string(),
                        };
                        FieldKind::Range(RangeView {
                            input: if kind == Kind::DateTime {
                                "datetime-local"
                            } else {
                                "date"
                            },
                            from: end(Lookup::Ge, "from", &labels.from),
                            to: end(Lookup::Le, "to", &labels.to),
                        })
                    }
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
                    // A moment is read in UTC (T104): the legend says so.
                    label: if kind_is_datetime(&kind) {
                        format!("{} (UTC)", col.label)
                    } else {
                        col.label.clone()
                    },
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
        // A shown column moves within its pin group only: a pinned column is
        // drawn in its group whatever `cols=` says.
        let neighbour = |at: usize, other: Option<usize>| {
            other
                .and_then(|o| shown.get(o))
                .is_some_and(|o| table.group(*o) == table.group(shown[at]))
        };
        let options = shown
            .iter()
            .copied()
            .chain(others)
            .map(|i| {
                let col = &table.columns[i];
                let at = shown.iter().position(|s| *s == i);
                let button = |up: bool, label: &dyn Fn(&str) -> String| MoveButton {
                    value: move_value(up, col.id),
                    label: label(&col.label),
                };
                ColumnOption {
                    value: col.id.to_string(),
                    id: format!("{id}-col-{}", col.id),
                    label: col.label.clone(),
                    checked: at.is_some(),
                    up: at
                        .filter(|at| neighbour(*at, at.checked_sub(1)))
                        .map(|_| button(true, &*labels.move_up)),
                    down: at
                        .filter(|at| neighbour(*at, Some(at + 1)))
                        .map(|_| button(false, &*labels.move_down)),
                }
            })
            .collect();
        let columns = ColumnsView {
            id: format!("{id}-columns"),
            action: self.path.clone(),
            name: crate::state::COLS,
            move_name: MOVE,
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
            matching_label: if estimated {
                labels.apply_all.clone()
            } else {
                (labels.apply_matching)(page.total())
            },
            hidden: Vec::new(),
        });

        TableView {
            id,
            caption: table.caption.clone(),
            headers,
            rows,
            pager,
            summary,
            estimated,
            empty: drawn == 0,
            filters,
            columns,
            actions,
            labels,
            more,
            window,
        }
    }
}

#[cfg(feature = "postgres")]
impl<E: Entity, R: 'static> crate::Loaded<'_, E, R> {
    /// The view of this page, for a template.
    pub fn view(&self) -> TableView {
        self.state.view_of(
            &self.rows,
            self.page,
            &self.facets,
            self.estimated,
            self.more.as_ref(),
        )
    }
}

/// The inline styles of one visible column: its header's and its cells'.
struct Place {
    header: Option<String>,
    cell: Option<String>,
}

/// The styles of the visible columns, in drawn order (§4.7). A width hint
/// sets the header's `width`. A pinned column is `position: sticky` at the
/// sum of the widths of the pinned columns before it on its side; its
/// header keeps its width with `min-width` and `border-box`, so the sum is
/// where the next one starts.
fn layout<E: Entity, R>(visible: &[&Col<E, R>]) -> Vec<Place> {
    let mut offsets = vec![0_u32; visible.len()];
    let mut start = 0_u32;
    for (i, col) in visible.iter().enumerate() {
        if col.pin == Some(Pin::Start) {
            offsets[i] = start;
            start += u32::from(col.width.unwrap_or(0));
        }
    }
    let mut end = 0_u32;
    for (i, col) in visible.iter().enumerate().rev() {
        if col.pin == Some(Pin::End) {
            offsets[i] = end;
            end += u32::from(col.width.unwrap_or(0));
        }
    }
    visible
        .iter()
        .zip(offsets)
        .map(|(col, offset)| {
            let side = match col.pin {
                Some(Pin::Start) => "start",
                Some(Pin::End) => "end",
                None => {
                    return Place {
                        header: col.width.map(|w| format!("width:{w}rem")),
                        cell: None,
                    }
                }
            };
            let sticky = format!("position:sticky;inset-inline-{side}:{offset}rem");
            let width = col.width.unwrap_or(0);
            Place {
                header: Some(format!(
                    "{sticky};box-sizing:border-box;width:{width}rem;min-width:{width}rem"
                )),
                cell: Some(sticky),
            }
        })
        .collect()
}
