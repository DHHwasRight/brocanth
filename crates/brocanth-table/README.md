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
is kept in its links. `cols=` that names an unknown or masked column drops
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

- **`load` is the only way to rows, and it takes the rule.** There is no
  constructor from rows loaded elsewhere: a list filtered after it was read
  lies about its total (PLAN.md §9).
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
