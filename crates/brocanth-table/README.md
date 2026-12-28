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
| `q` | the search term, when the table has a `brocanth_search::Index` |
| `cols=title,status` | the visible columns, in order |

A refused value is a 400 with a `help:` line. A key the table does not read
is kept in its links. `cols=` that names an unknown or masked column drops
that name. `after` and `before` are a 400: a numbered table has no cursor.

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
