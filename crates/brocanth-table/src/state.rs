//! What one request asked a table for, read from the URL, and every link
//! written back from it.

use brocanth_filters::{Applied, Direction, Lookup, Sort, SORT};
use brocanth_pagination::{query, Cursor, Keyset, Params, AFTER, BEFORE, PAGE, PER_PAGE};
use brocanth_policy::{Entity, Pred};

use crate::error::TableError;
use crate::table::{Col, Paging, Table};

/// Which way a keyset page was read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Way {
    /// `after=`: the rows after the cursor.
    After,
    /// `before=`: the rows before it, read the other way round.
    Before,
}

/// The cursor a "load more" request carried, and the predicate it is.
pub(crate) struct Read<C: brocanth_policy::Column> {
    pub(crate) way: Way,
    pub(crate) cursor: Cursor,
    pub(crate) pred: Pred<C>,
}

/// The search term's query key.
pub const Q: &str = "q";

/// The visible columns' query key: `cols=title,status`, in order.
pub const COLS: &str = "cols";

/// The columns form's move key: `move=up:status` or `move=down:status`
/// moves that shown column one place in `cols` (§4.7). The move buttons
/// send it with the ticked boxes; the links the table writes never hold it.
pub const MOVE: &str = "move";

/// What one request asked for: the filters and the sort, the page, `q`
/// and the visible columns.
///
/// Read from the URL with [`Table::state`], so a link shares it (T5).
/// Every link it writes keeps the rest of the state, in one canonical
/// order: the filters, `q`, `sort`, `cols`, `per_page`, `page`, then any key
/// the table does not read, as it came. A value equal to the default is left
/// out, so one state has one address.
pub struct TableState<'t, E: Entity, R> {
    pub(crate) table: &'t Table<E, R>,
    pub(crate) path: String,
    pub(crate) applied: Applied<E::Column>,
    pub(crate) page: u64,
    pub(crate) per_page: Option<u64>,
    pub(crate) q: String,
    pub(crate) cols: Option<Vec<usize>>,
    pub(crate) extra: Vec<(String, String)>,
    /// The keyset order of a "load more" table: the sort, then the key.
    pub(crate) keyset: Option<Keyset<E::Column>>,
    /// The cursor it was asked with, when it was.
    pub(crate) cursor: Option<Read<E::Column>>,
}

impl<E: Entity, R: 'static> Table<E, R> {
    /// Reads what the request at `path` with `query_string` asks of this
    /// table.
    ///
    /// A key the table does not read is kept in its links and otherwise left
    /// alone, because a campaign tag or another part of the page shares the
    /// query string. `cols=` that names no column (or one the mask removed)
    /// drops that name, not the request: a 400 would tell a prober the
    /// column exists (T23).
    ///
    /// # Errors
    ///
    /// [`TableError`], a 400 with a `help:` line, for a value the table
    /// refuses: a filter of the wrong kind, a sort on a column that is not
    /// sortable, a page that is not a number, or a keyset cursor, which a
    /// numbered table does not read. On a "load more" table ([`Table::more`]),
    /// a page past the first, or a cursor that does not fit the sort; on a
    /// window ([`Table::window`]), a page that starts past the deepest
    /// offset.
    pub fn state(
        &self,
        path: &str,
        query_string: &str,
    ) -> Result<TableState<'_, E, R>, TableError> {
        let applied = self.filters().parse(query_string)?;
        let params = Params::parse(query_string)?;
        let (keyset, cursor) = match &self.paging {
            Paging::More(fns) => {
                if params.page > 1 {
                    return Err(TableError::Paged);
                }
                let keyset = applied.keyset(E::PRIMARY_KEY);
                let cursor = match (&params.after, &params.before) {
                    (Some(cursor), _) => Some(Read {
                        way: Way::After,
                        pred: (fns.after)(&keyset, Some(cursor))?,
                        cursor: cursor.clone(),
                    }),
                    (None, Some(cursor)) => Some(Read {
                        way: Way::Before,
                        pred: (fns.before)(&keyset, cursor)?,
                        cursor: cursor.clone(),
                    }),
                    (None, None) => {
                        // A sort no cursor can carry is refused on the first
                        // page too, so the mistake shows at once.
                        (fns.after)(&keyset, None)?;
                        None
                    }
                };
                (Some(keyset), cursor)
            }
            Paging::Numbered | Paging::Window(_) => {
                if params.after.is_some() || params.before.is_some() {
                    return Err(TableError::Keyset);
                }
                (None, None)
            }
        };
        if let Paging::Window(window) = &self.paging {
            let offset = params
                .page
                .saturating_sub(1)
                .saturating_mul(self.limits.per_page(params.per_page));
            if offset >= window.max_offset {
                return Err(TableError::Deep {
                    max_offset: window.max_offset,
                });
            }
        }
        let searchable = self.searchable();
        let mut q = String::new();
        let mut cols: Vec<usize> = Vec::new();
        let mut named_cols = false;
        let mut moved: Option<String> = None;
        let mut extra = Vec::new();
        for (key, value) in query::pairs(query_string) {
            let name = key.split_once("__").map_or(key.as_str(), |(n, _)| n);
            let read = key == SORT
                || key == PAGE
                || key == PER_PAGE
                || key == AFTER
                || key == BEFORE
                || self
                    .columns
                    .iter()
                    .any(|c| c.id == name && c.filter.is_some());
            if read {
                continue;
            }
            if key == Q && searchable {
                if q.is_empty() {
                    q = value.trim().to_string();
                }
                continue;
            }
            if key == COLS {
                named_cols = true;
                for id in value.split(',').map(str::trim) {
                    if let Some(index) = self.index_of(id) {
                        if !cols.contains(&index) {
                            cols.push(index);
                        }
                    }
                }
                continue;
            }
            if key == MOVE {
                if moved.is_none() {
                    moved = Some(value);
                }
                continue;
            }
            extra.push((key, value));
        }
        let mut shown = if named_cols && !cols.is_empty() {
            self.grouped(cols)
        } else {
            self.default_cols()
        };
        if let Some(moved) = moved {
            self.move_col(&mut shown, &moved);
        }
        let cols = (shown != self.default_cols()).then_some(shown);
        Ok(TableState {
            table: self,
            path: path.to_string(),
            applied,
            page: params.page,
            per_page: params.per_page,
            q,
            cols,
            extra,
            keyset,
            cursor,
        })
    }
}

impl<E: Entity, R: 'static> Table<E, R> {
    /// Applies `move=up:<id>` or `move=down:<id>` to `shown`, in drawn
    /// order: the column swaps with its neighbour of the same pin group. A
    /// value that names no shown column, or a move past the end of its
    /// group, changes nothing: `cols` is presentation, as an unknown name in
    /// it is (T23).
    fn move_col(&self, shown: &mut [usize], moved: &str) {
        let Some((way, id)) = moved.split_once(':') else {
            return;
        };
        let Some(at) = self
            .index_of(id.trim())
            .and_then(|index| shown.iter().position(|i| *i == index))
        else {
            return;
        };
        let other = match way {
            "up" => at.checked_sub(1),
            "down" => Some(at + 1).filter(|next| *next < shown.len()),
            _ => None,
        };
        if let Some(other) = other {
            if self.group(shown[at]) == self.group(shown[other]) {
                shown.swap(at, other);
            }
        }
    }
}

/// The value of a move button: `up:status` or `down:status`.
pub(crate) fn move_value(up: bool, id: &str) -> String {
    format!("{}:{id}", if up { "up" } else { "down" })
}

/// What a link changes in the state it is written from. A new page, a new
/// sort or new columns start from the first rows: no page, no cursor.
#[derive(Default)]
struct Change {
    sort: Option<Option<String>>,
    page: Option<u64>,
    cols: Option<Option<Vec<usize>>>,
    cursor: Option<(&'static str, String)>,
}

impl<'t, E: Entity, R: 'static> TableState<'t, E, R> {
    /// The table this state is about.
    pub fn table(&self) -> &'t Table<E, R> {
        self.table
    }

    /// The path the links point at.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// The filters and the sort, as `brocanth-filters` read them.
    pub fn applied(&self) -> &Applied<E::Column> {
        &self.applied
    }

    /// The sort in force: the one asked for, or the declared default.
    pub fn sort(&self) -> Option<Sort<E::Column>> {
        self.applied.sort()
    }

    /// The page asked for, from one. The load clamps it to the last page.
    pub fn page(&self) -> u64 {
        self.page
    }

    /// The page size: the asked one, or the default, under the ceiling.
    pub fn per_page(&self) -> u64 {
        self.table.limits.per_page(self.per_page)
    }

    /// The search term, trimmed. Empty when there is none, or when the table
    /// has no search.
    pub fn q(&self) -> &str {
        &self.q
    }

    /// The columns shown, in order.
    pub fn visible(&self) -> Vec<&'t Col<E, R>> {
        self.visible_indexes()
            .into_iter()
            .map(|i| &self.table.columns[i])
            .collect()
    }

    pub(crate) fn visible_indexes(&self) -> Vec<usize> {
        self.cols
            .clone()
            .unwrap_or_else(|| self.table.default_cols())
    }

    /// This state's own address.
    pub fn href(&self) -> String {
        self.write(Change::default())
    }

    /// The link of a header: sorted on `column`, the other way round when it
    /// is already sorted on it, ascending when it is not. It keeps the
    /// filters, `q` and the columns, and goes back to the first page.
    pub fn sort_href(&self, column: &str) -> String {
        let way = match self.sort() {
            Some(sort) if sort.name == column && sort.direction == Direction::Ascending => {
                Direction::Descending
            }
            _ => Direction::Ascending,
        };
        let default = self
            .table
            .default_sort
            .as_ref()
            .is_some_and(|(name, _, d)| name == column && *d == way);
        let param = (!default).then(|| match way {
            Direction::Ascending => column.to_string(),
            Direction::Descending => format!("-{column}"),
        });
        self.write(Change {
            sort: Some(param),
            page: Some(1),
            ..Change::default()
        })
    }

    /// Page `number`, every other key kept. Page one has no `page` key.
    pub fn page_href(&self, number: u64) -> String {
        self.write(Change {
            page: Some(number),
            ..Change::default()
        })
    }

    /// The keyset page after `cursor`, every other key kept: a "load more"
    /// table's next link.
    pub fn after_href(&self, cursor: &Cursor) -> String {
        self.write(Change {
            page: Some(1),
            cursor: Some((AFTER, cursor.token())),
            ..Change::default()
        })
    }

    /// The keyset page before `cursor`, every other key kept: a "load more"
    /// table's previous link.
    pub fn before_href(&self, cursor: &Cursor) -> String {
        self.write(Change {
            page: Some(1),
            cursor: Some((BEFORE, cursor.token())),
            ..Change::default()
        })
    }

    /// The columns form's target: these columns, in this order, from the
    /// first page. A pinned column is drawn in its group (§4.7), so the
    /// link writes it there.
    pub fn cols_href(&self, ids: &[&str]) -> String {
        let mut cols: Vec<usize> = Vec::new();
        for index in ids.iter().filter_map(|id| self.table.index_of(id)) {
            if !cols.contains(&index) {
                cols.push(index);
            }
        }
        let cols = self.table.grouped(cols);
        let cols = (!cols.is_empty() && cols != self.table.default_cols()).then_some(cols);
        self.write(Change {
            cols: Some(cols),
            page: Some(1),
            ..Change::default()
        })
    }

    /// The filters and `q` alone, as a query string: what "all matching
    /// rows" posts, so the write can read them again (T9).
    pub fn filter_query(&self) -> String {
        let mut pairs = self.filter_pairs();
        if !self.q.is_empty() {
            pairs.push((Q.to_string(), self.q.clone()));
        }
        join(&pairs)
    }

    /// The filters without those of column `id`: what a facet of `id`
    /// counts under (§4.8).
    pub(crate) fn applied_without(&self, id: &str) -> Result<Applied<E::Column>, TableError> {
        let pairs: Vec<(String, String)> = self
            .filter_pairs()
            .into_iter()
            .filter(|(key, _)| key.split_once("__").map_or(key.as_str(), |(n, _)| n) != id)
            .collect();
        Ok(self.table.filters().parse(&join(&pairs))?)
    }

    fn filter_pairs(&self) -> Vec<(String, String)> {
        self.applied
            .active()
            .iter()
            .map(|active| {
                let key = match active.lookup {
                    Lookup::Eq => active.name.to_string(),
                    other => format!("{}__{}", active.name, other.suffix()),
                };
                (key, active.value.clone())
            })
            .collect()
    }

    /// The state that is not a filter and not `q`, as name and value: what a
    /// filter form carries in hidden fields so it keeps the sort, the columns
    /// and the page size. A filter with a lookup the form has no field for
    /// (`score__ge`, `created__lt`) is carried too; a date range's `__ge`
    /// and `__le` have their fields, so emptying one drops it. Last, each
    /// key the table does not read (`cluster=`), as the links keep it
    /// (T34, T145): a GET form sends only its fields.
    pub(crate) fn kept_by_filter_form(&self) -> Vec<(String, String)> {
        let drawn = |key: &str| {
            key.split_once("__").is_some_and(|(name, lookup)| {
                (lookup == "ge" || lookup == "le")
                    && self.table.columns.iter().any(|c| {
                        c.id == name && c.filter.as_ref().is_some_and(|(_, kind)| kind.is_time())
                    })
            })
        };
        let mut pairs: Vec<(String, String)> = self
            .filter_pairs()
            .into_iter()
            .filter(|(key, _)| key.contains("__") && !drawn(key))
            .collect();
        if let Some(sort) = self.applied.sort_param() {
            pairs.push((SORT.to_string(), sort));
        }
        if let Some(cols) = &self.cols {
            pairs.push((COLS.to_string(), self.cols_value(cols)));
        }
        if let Some(per_page) = self.per_page_param() {
            pairs.push((PER_PAGE.to_string(), per_page));
        }
        pairs.extend(self.extra.iter().cloned());
        pairs
    }

    /// What a columns form carries in hidden fields: everything but `cols`
    /// and the page, with the keys the table does not read last.
    pub(crate) fn kept_by_columns_form(&self) -> Vec<(String, String)> {
        let mut pairs = self.filter_pairs();
        if !self.q.is_empty() {
            pairs.push((Q.to_string(), self.q.clone()));
        }
        if let Some(sort) = self.applied.sort_param() {
            pairs.push((SORT.to_string(), sort));
        }
        if let Some(per_page) = self.per_page_param() {
            pairs.push((PER_PAGE.to_string(), per_page));
        }
        pairs.extend(self.extra.iter().cloned());
        pairs
    }

    /// `per_page` as a link writes it: clamped under the ceiling, and left
    /// out when it is the default.
    fn per_page_param(&self) -> Option<String> {
        self.per_page?;
        let per_page = self.per_page();
        (per_page != self.table.limits.default).then(|| per_page.to_string())
    }

    fn cols_value(&self, cols: &[usize]) -> String {
        cols.iter()
            .map(|i| self.table.columns[*i].id.as_ref())
            .collect::<Vec<_>>()
            .join(",")
    }

    fn write(&self, change: Change) -> String {
        let mut pairs = self.filter_pairs();
        if !self.q.is_empty() {
            pairs.push((Q.to_string(), self.q.clone()));
        }
        let sort = change.sort.unwrap_or_else(|| self.applied.sort_param());
        if let Some(sort) = sort {
            pairs.push((SORT.to_string(), sort));
        }
        let cols = change.cols.unwrap_or_else(|| self.cols.clone());
        if let Some(cols) = cols {
            pairs.push((COLS.to_string(), self.cols_value(&cols)));
        }
        if let Some(per_page) = self.per_page_param() {
            pairs.push((PER_PAGE.to_string(), per_page));
        }
        let page = change.page.unwrap_or(self.page);
        if page > 1 {
            pairs.push((PAGE.to_string(), page.to_string()));
        }
        let cursor = match change.cursor {
            Some(cursor) => Some(cursor),
            None if change.page.is_none() => self.cursor.as_ref().map(|read| match read.way {
                Way::After => (AFTER, read.cursor.token()),
                Way::Before => (BEFORE, read.cursor.token()),
            }),
            None => None,
        };
        if let Some((key, token)) = cursor {
            pairs.push((key.to_string(), token));
        }
        pairs.extend(self.extra.iter().cloned());
        let query = join(&pairs);
        if query.is_empty() {
            self.path.clone()
        } else {
            format!("{}?{query}", self.path)
        }
    }
}

/// Pairs as a query string. A `,` stays as it is, so `cols=title,status` and
/// `id__in=1,2` read as they were written.
fn join(pairs: &[(String, String)]) -> String {
    pairs
        .iter()
        .map(|(key, value)| {
            format!(
                "{}={}",
                query::encode(key),
                query::encode(value).replace("%2C", ",")
            )
        })
        .collect::<Vec<_>>()
        .join("&")
}
