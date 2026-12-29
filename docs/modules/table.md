# `table`

Server-rendered tables: sort, filters, pages and columns in the URL, rows under the policy's rule.

The wizard calls it: *Tables with sort, filters, pages and columns in the URL*.

| | |
|---|---|
| Categories | **Routes**, Renderer |
| Wizard question | Pages |
| Default | off |
| Presets | none |
| Part of | nothing |
| Conflicts | [`static`](static.md): this module needs a running server |
| Outside the runtime | no |
| Crates | `brocanth-table` |
| Without it | no table; a list draws its own rows, sort links and pager |

<!-- generated: capabilities -->
## Capabilities

Generated from the manifest; do not edit. `docs_check` compares it. After a manifest change, run `BROCANTH_BLESS=1 cargo test -p brocanth-cli --bin brocanth -- docs_check`.
An option is set at build time in `src/modules/table.rs`. A setting is read at run time from these layers, lowest first: the default, the module file, the config file (with a `ConfigSource`), the environment, the flags.

| | |
|---|---|
| Needs | [`policy`](policy.md): a table loads its rows under a policy's list rule, and the example lists the policy's `Post`; [`rsx`](rsx.md): the shipped components and the example page are rsx templates |
| After | [`policy`](policy.md), [`rsx`](rsx.md) |
| Provides | none |
| Requires | `PgPool` (a Postgres pool): the rows load from Postgres through the `db` pool; providers: [`db`](db.md) |
| Uses | none |
| Adapts to | [`model`](model.md): the posts migration is a SeaORM file that `migrate sync` lists, not a SQL file; [`i18n`](i18n.md): the example's words come from the catalogs' `[table]` keys, in the request's locale; [`i18n-routing`](i18n-routing.md): `ctx.table` writes the links under the page's locale segment; [`rsx-htmx`](rsx-htmx.md): the AGENTS section says the filter form is live and swaps the table's wrapper, and that a windowed table's script comes with `public/dpswap.min.js` |
| Contributes | `AgentsSection` `table`: how a list of rows is drawn as a table |
| Collects | none |
| Exports | none |
| Hooks | none |
| Options (build time) | none |
| Settings (run time) | none |
<!-- end generated: capabilities -->

## What it writes

Files:

- `src/pages/tables/posts.rs`: `GET /tables/posts`, the example. It
  declares a `brocanth_table::Table` over the policy module's `Post`, reads
  its state with `ctx.table`, loads the rows under `PostPolicy`'s list rule
  for an anonymous visitor, and draws the view. Its tests walk the page
  against `[db] url`: a sort link, a page link, the page's own filter form
  and column toggle, and a 400 for a refused value. Without a database,
  they print `!! SKIPPED` and pass.
- `src/pages/tables/posts.rsx`: the page, which calls the crate's
  `DataTable` component.
- `migrations/20260101_000001_posts.sql`: the `posts` table the example
  lists. With `model`, `migrations/m20260101_000001_posts.rs` instead: run
  `migrate sync` once so `migrations/mod.rs` lists it.

Slots:

- src/pages/mod.rs: `ctx.table(&declared)`, which reads the state from the
  query string and answers a refused value with a 400 and a `help:` line.
  With `i18n-routing`, its links keep the locale segment.
- src/pages/mod.rs (the route table test): `/tables/posts`
- AGENTS.md: a `## Tables` section

With `i18n`, the `i18n` module writes the table's words and the example's
column names into `locales/en.toml` and `locales/fr.toml` (`[table]`), and
the example builds its `Labels` from them.

## The URL

| Key | Means |
|---|---|
| `{column}`, `{column}__{lookup}` | a filter (`brocanth-filters`) |
| `sort=column`, `sort=-column` | the one sort column; the primary key breaks ties |
| `page`, `per_page` | the page, and its size under the ceiling |
| `q` | the search term, when the table has a `brocanth_search::Index` |
| `cols=body,author` | the visible columns, in order |
| `move=up:author` | the columns form's move buttons; the links never hold it |

Every link the table writes keeps the rest of the state, in one order: the
filters, `q`, `sort`, `cols`, `per_page`, `page`, then any key the table
does not read. A value equal to the default is left out.

## Settings

None.

## Module file

`src/modules/table.rs` has no field.

<!-- generated: upgrading -->
## Upgrading

Generated from the manifest's `Upgrade` declarations; do not edit. `brocanth upgrade` prints these steps for a project at an older revision, and records them in `brocanth.lock` until `brocanth upgrade --done table@<revision>`. This module writes revision 8; revision 1 covers a project from before revisions.

- **Revision 8**: a column filters a SQL `date` by a range of days with `Col::filter_sql_date`, bound as a `date` so no time zone plays a part, and AGENTS.md's date bullet says so: copy that bullet from a new project.
- **Revision 7**: a table with an action draws a select-all box in its header, hidden with no script; `Labels` has one more word, `select_page`, its label.
  - **By hand** (only with [`i18n`](i18n.md)): in the `labels()` of src/pages/tables/posts.rs, fill `select_page` from the catalogs, as a new project's file does. Why: `Labels` is a struct literal there, and it does not build without the new field.
  - **By hand** (only with [`rsx-htmx`](rsx-htmx.md)): copy the select-all bullet of AGENTS.md's table section from a new project. Why: `public/dpswap.min.js` (rsx-htmx revision 9) shows the box and keeps it right, and the bullet tells an agent not to write one.
- **Revision 6**: a column filters a `timestamptz` by a range of days or moments (`Col::filter_date`, `Col::filter_datetime`), and AGENTS.md's table section says so: copy that bullet from a new project; `Labels` has two more words, `from` and `to`, the labels of the range's fields.
  - **By hand** (only with [`i18n`](i18n.md)): in the `labels()` of src/pages/tables/posts.rs, fill `from` and `to` from the catalogs, as a new project's file does. Why: `Labels` is a struct literal there, and it does not build without the new fields.
- **Revision 5**: with rsx-htmx, the window script is in `public/dpswap.min.js` (rsx-htmx revision 8), so a windowed table also works after a `dp-boost` visit; the module no longer writes `public/dpwindow.js` (the upgrade deletes it when unedited), and AGENTS.md's window bullet says the page loads nothing more: copy that bullet from a new project.
  - **By hand** (only with [`rsx-htmx`](rsx-htmx.md)): remove the `<script src={crate::assets::url("dpwindow.js")} defer></script>` line from any page you wrote that loads it. Why: the file it loads is gone, the script now comes with `public/dpswap.min.js`, and the upgrade does not edit a page you wrote.
- **Revision 4**: AGENTS.md's table section names the three tiers of a long list (pages, `.more()`, `.window(..)`); with rsx-htmx, `public/dpwindow.js` is new: copy it from a new project.
- **Revision 3**: `Labels` has four more words: `move_up` and `move_down` for the columns' move buttons, `summary_about` and `apply_all` for an estimated count.
  - **By hand** (only with [`i18n`](i18n.md)): in the `labels()` of src/pages/tables/posts.rs, fill `move_up`, `move_down`, `summary_about` and `apply_all` from the catalogs, as a new project's file does. Why: `Labels` is a struct literal there, and it does not build without the new fields.
- **Revision 2**: with `rsx-htmx`, `<TableFilters>` updates the table as the user types (brocanth-table's components, and dp-swap 0.2.1 from `rsx-htmx` revision 7); the AGENTS section says so: copy its last bullet from a new project.
<!-- end generated: upgrading -->

## Decisions

- **`load` is the only way to rows, and it takes the rule** (T4). A list
  filtered after it was read lies about its total.
- **No script.** The forms are plain GET forms and the sort and page links
  are real links with `dp-boost`, which dp-swap enhances when the project
  has `rsx-htmx`. A live filter waits for the dp-swap release (phase 2).
- **Headless, plain markup** (T6, T27). The components add no class, also
  with `rsx-tailwind`; style them by their `data-` hooks, or draw your own
  from `TableView`.
- **The example is at /tables/posts.** `/posts` belongs to `content`.
- **It needs `policy` and `rsx`.** A table loads under a policy's rule, and
  the components are rsx. A project without `rsx` can still depend on the
  crate and draw `TableView` itself.
- **Selection is form state** (T9). A bulk write runs the rule again in its
  own `WHERE`.

## Read more

- [brocanth-table](../../crates/brocanth-table/README.md)
- [`docs/tanstack.md`](../tanstack.md) §4, the design
- Source: [`crates/brocanth-table/src/scaffold.rs`](../../crates/brocanth-table/src/scaffold.rs)
