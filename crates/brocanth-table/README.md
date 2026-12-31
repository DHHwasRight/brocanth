# brocanth-table

`brocanth-table` draws a list of rows as a server-rendered table. The
columns are declared once over a policy entity's column enum. The state
(filters, sort, page, search, visible columns) is in the URL. The rows come
from one SQL query under the policy's rule. Plain rsx components draw it,
and the page works with no script. With dp-swap, the filter form is live:
it updates the table as the user types and pushes the URL
(`docs/tanstack.md` §22).

It is TanStack Table's idea with the data kept on the server
(`docs/tanstack.md` §4).

## Getting started

In a generated project (it needs `db`, `policy`, `filters`, `pagination`
and `rsx`):

```text
brocanth add table
```

The module adds `ctx.table(&declared)` to the context and writes an
example page at `/posts`.

## Declare, read, load, draw

```rust
use brocanth_table::{Col, Direction, Table};
# use brocanth_policy::{Column, Entity, Ident};
# #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
# pub enum PostColumn { Id, Title, Status }
# impl Column for PostColumn {
#     const ALL: &'static [Self] = &[Self::Id, Self::Title, Self::Status];
#     fn name(&self) -> &'static str {
#         match self { Self::Id => "id", Self::Title => "title", Self::Status => "status" }
#     }
# }
# pub struct Post;
# impl Entity for Post { type Column = PostColumn; const TABLE: Ident = Ident::must("posts"); const PRIMARY_KEY: PostColumn = PostColumn::Id; }
pub struct PostRow { id: i64, title: String, status: String }

let posts: Table<Post, PostRow> = Table::new("posts", "Posts")
    .key(|row: &PostRow| row.id)
    .column(
        Col::new("title", "Title")
            .text(|row: &PostRow| row.title.clone())
            .sort(PostColumn::Title),
    )
    .column(
        Col::new("status", "Status")
            .text(|row: &PostRow| row.status.clone())
            .filter_choice(PostColumn::Status, &["draft", "published"]),
    )
    .default_sort("id", PostColumn::Id, Direction::Descending);

let state = posts.state("/posts", "status=draft&sort=title&page=2").unwrap();
assert_eq!(state.sort_href("title"), "/posts?status=draft&sort=-title");
assert_eq!(state.page_href(3), "/posts?status=draft&sort=title&page=3");
```

In a page, with `postgres` and `rsx`:

```rust,ignore
let state = ctx.table(&posts)?;                          // 400 + help: on a refused value
let loaded = state.load(ctx.db(), PostPolicy.list(&who)).await?;
html!(ctx, views::posts::Index { table: &loaded.view() })
```

```text
// src/pages/posts.rsx
use brocanth_table::views::DataTable;

pub fn Index(table: &TableView) -> Element {
    <h1>Posts</h1>
    <DataTable table={table} />
}
```

## Rows that are not in Postgres

`TableState::load_from(rows, rule)` reads the page from rows the process
already holds: a CLI's output, a fixture, another service's answer. It
returns the same `Loaded`, so the view and the components are the same.
The row answers each column of the entity with `RowView::get`; the rule,
the filters, the sort and the facets read it through that, never through
its cells.

```rust,ignore
impl RowView<WorkloadColumn> for Workload {
    fn get(&self, column: WorkloadColumn) -> Value {
        match column {
            WorkloadColumn::Name => Value::Text(self.name.clone()),
            WorkloadColumn::Replicas => Value::Int(self.replicas),
        }
    }
}

let workloads = Table::new("workloads", "Workloads")
    .search_rows(|row: &Workload, q| row.name.contains(q));  // `q` in memory
let loaded = ctx.table(&workloads)?.load_from(fleet, WorkloadPolicy.list(&who))?;
```

The rule runs on every row before the count, with SQL's three-valued
logic (`Pred::admits`). Text sorts in byte order, PostgreSQL's `C`
collation (T146). A rule that needs the database (`EXISTS`), or `q` on a
table that searches with a Postgres index, is a 500 with a `help:` line.
`Selection::pick(rows, rule)` and `pick_for_update(rows, rule, mask,
columns)` give the rows an actions form names, with the same denial as a
SQL write (T147).

Column ids and choices can come from the data:

```rust,ignore
for site in &sites {   // "north-1", "south-2"
    table = table.try_column(
        Col::try_new(site.clone(), site.to_uppercase())?
            .text(..)
            .filter_choice(Column::State, states.clone()),  // a Vec<String>
    )?;
}
```

An id is lower-case letters and digits with one `_` or `-` between them,
from a letter. `try_new` and `try_column` return a 500 error with a
`help:` line that gives the id it could be; `new` and `column` panic with
it.

## The URL

| Key | Means |
|---|---|
| `{column}`, `{column}__{lookup}` | a filter (`brocanth-filters`) |
| `sort=column`, `sort=-column` | the one sort column; the primary key breaks ties |
| `page`, `per_page` | the page, and its size under the ceiling |
| `after`, `before` | a keyset page, on a "load more" table (`Table::more`) |
| `q` | the search term, when the table has a `brocanth_search::Index` |
| `cols=title,status` | the visible columns, in order |
| `move=up:status`, `move=down:status` | the columns form's move buttons: one shown column, one place |

A refused value is a 400 with a `help:` line. A key the table does not read
is kept in its links, and in its filter and columns forms as a hidden
field, so a page's own search params survive a filter (T145). `cols=` that names an unknown or masked column drops
that name, and a `move` that cannot apply changes nothing. The links the
table writes never hold `move`. `after` and `before` are a 400 on a
numbered table, and `page` past the first is a 400 on a "load more" table.

### Dates

`Col::filter_date(column)` filters a `timestamptz` column by days, and
`Col::filter_datetime(column)` by moments to the minute, both in UTC. The
filter form draws a fieldset with the column's label as its legend (a
moment's says "(UTC)") and two labelled inputs, `type="date"` or
`type="datetime-local"`: from (`created__ge`) and to (`created__le`). Both
ends are kept, so `created__ge=2026-12-01&created__le=2026-12-31` is all of
December. A link may say `created__lt=2027-01-01` for an exclusive end; the
form carries it as a hidden field. A bad date is a 400 with a `help:` line,
as any bad filter value. `Labels::from` and `Labels::to` are the fields'
words.

`Col::filter_sql_date(column)` filters a SQL `date` column by days, with
the same form, values and refusals. The value binds as a `date`, so the
session's time zone plays no part. Declare the type the column has:
`filter_date` on a `date` column makes PostgreSQL cast it in the session's
`TimeZone` (docs/tanstack.md T123).

## Widths, pins and big counts

```rust,ignore
Table::new("posts", "Posts")
    .column(Col::new("title", "Title").text(..).width(16))  // a width hint, in rem
    .column(Col::new("score", "Score").number(..).width(6))
    .pin_start("title")            // drawn first, sticky; it needs a width
    .estimate_count(100_000)       // the planner's guess from 100 000 rows on
```

A pinned column is drawn in its group (start, the others, end) whatever
`cols=` says, with `data-pin` and an inline `position: sticky` at the sum
of the widths before it. Give `[data-pin]` a background in your
stylesheet, or the rows show through it. With a CSP that refuses inline
styles, the columns are not sticky and the table still reads.

With `estimate_count(n)`, a load asks the planner (`EXPLAIN`) for the rows
of the same `WHERE`; at `n` or more that guess is the total, and the
summary says "about". Under `n` it counts. The planner never guesses fewer
than one row, so keep `n` large.

## Selection

A table with `Table::action` draws an actions form, a checkbox per row
that joins it with `form=`, and a second button for every matching row
(`scope=matching`, the filters read again in the write). The header row
starts with a select-all box (`docs/tanstack.md` §27). It is `hidden`
and has no `name`: with no script it is not there, and the matching
button acts on more than one row. The second block of `dpwindow.js`
(dp-select, in a generated project's `public/dpswap.min.js`) shows it:
it ticks or clears every row box on the page, and it is mixed when only
some are ticked, also after a swap. Its label is `Labels::select_page`.
Markup drawn by hand gives the box the same attributes:
`id={table.select_all_id()}`, `form`, `aria-label`, `hidden` and
`data-table-select-all`.

## Long lists

Three tiers (`docs/tanstack.md` §7, §23):

- **Pages**, the default: `TablePager`'s numbered links.
- **Load more**, `Table::more()`: keyset pages on the sort and the key.
  The last row (`TableMore`) fetches the next page with dp-swap when it
  scrolls into view, and is a "Next" link with no script. For a feed or a
  log.
- **A window**, `Table::window(Window::rows(50).row_height(36))`:
  `dpwindow.js` (`brocanth_middleware::dp::WINDOW`) keeps a few windows of
  rows in the DOM over the whole count, and the scrollbar means every row.
  A generated project serves it in `public/dpswap.min.js`, so it also runs
  after a `dp-boost` visit.
  Ask the person first: it breaks find-in-page and reading the list with a
  screen reader. The pager stays, so every row is reachable with no
  script.

## Decisions

- **A load is the only way to rows, and it takes the rule.** `load` runs
  it in SQL; `load_from` evaluates it on each row in memory, before the
  count (T142). There is no constructor from rows filtered elsewhere: a
  list filtered after it was paged lies about its total (PLAN.md §9).
- **One filter language.** Both sources read the same `Pred`, the rule
  AND the filters; `Pred::admits` is the policy crate's interpretation
  that agrees with SQL. Only `q` differs per source (T143).
- **Ids from data are refused at declaration.** `Col::try_new` and
  `Table::try_column` return the error a literal id panics with, so a
  column per value of the data is never a 500 per request (T144).
- **One `WHERE` for the count and the page.** The rule, the filters and the
  search; the sort ends with the primary key.
- **Selection is form state.** A list of keys writes `WHERE key = ANY(..)
  AND <rule>`, and fewer rows changed than keys sent rolls back. "All
  matching" reads the filters again.
- **Headless.** `TableView` holds the state, links and attributes; the
  components add no class.
- **A facet counts under the rule.** `.facet()` on a choice or yes-or-no
  filter makes the filter form say "draft (3)". The count is one `GROUP BY`
  in the load, under the rule, `q` and every other filter, without the
  column's own: it says what choosing the value would show. A count outside
  the rule would tell the size of rows the viewer cannot see.
  `Loaded::facet` and `FieldView::counts` hold the numbers.
