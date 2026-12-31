# TanStack's ideas, rendered on the server

Status: phases 1 to 6 built (2026-12-28): `brocanth-table` and the
`table` module (§18), Query on dp-swap (§19), typed search params (§20),
the admin on `TableView` (§21), Virtual (§23) and Push (§24). The table's
live filter form, left over from phase 2, is built on dp-swap 0.2.1
(§22). Phase 7 (`dp-optimistic`) is dropped (T137). The decisions
number T1 on. §16 has the questions for the owner; the owner answered
four of them on 2026-12-28 (T25–T28) and the other four on 2026-12-30
(T135–T138). No question stays open.

Read first: `docs/middleware.md` §9 (M1–M12, dp-morph and the Chrome
harness), `crates/brocanth-middleware/src/dp.rs` (`DpRequest`,
`Directive`, `Oob`, `Style`), `crates/brocanth-middleware/assets/`
(`dpmutate.js`, `dpmorph.js`, `dpprefetch.js`),
`crates/brocanth-cli/vendor/README.md` (which dp-swap build is vendored),
`docs/cache.md` (C1–C4), `crates/brocanth-filters/README.md`,
`crates/brocanth-pagination/src/links.rs`, `docs/i18n-urls.md` (U1–U31),
`docs/input.md`, `docs/form-builder.md` (FB1–FB18),
`crates/brocanth-admin/src/{query.rs,view.rs,templates/list.rsx}`,
PLAN.md §5 and §9.

## 0. Decisions, one line each

| # | Decision |
|---|---|
| T1 | No `tanstack` crate and no `tanstack` module key. Each idea lands where its seam already is: a new crate `brocanth-table` and a `table` module; a `dp-query` script inside `rsx-htmx`; search params in the core, `brocanth-input` and `pages!`; Form is the form builder. |
| T2 | The server owns the data, the URL holds the state, rsx renders, dp-swap moves the HTML. No JSON endpoint and no client store is added for any of the four. |
| T3 | Every page works with no script. A script makes it faster or keeps state; it never makes it correct. |
| T4 | A table loads its rows only through `TableState::load`, which takes the policy's list rule and puts the rule, the filters and the sort into one `WHERE`. There is no in-memory table and no API that takes rows loaded elsewhere. (Amended by T142: `TableState::load_from` is a second source, under the same rule and filters.) |
| T5 | Table state uses the query keys `brocanth-filters` and `brocanth-pagination` already read (`name__ge=`, `sort=-name`, `page`, `per_page`, `after`, `before`), plus `q` and `cols`. One vocabulary for every list. |
| T6 | The table is headless in the FB4 sense: `TableView` holds state, links and attributes; the crate ships plain rsx components; a project or the admin draws its own from the same view. |
| T7 | The admin's list screen is built from `TableView`. Its runtime descriptor is a second producer of the view, as FB12 makes the admin a second producer of `FormView`. |
| T8 | One sort column, with the primary key as the tie-break. Multi-column sort waits for a user. |
| T9 | Row selection is form state, not URL state. "All N matching rows" posts the filter query, and the write runs the rule and the filters again in its own `WHERE`. |
| T10 | A query key is a cache tag string (`posts`, `posts:42`). The page marks a region with keys; a write names the keys it changed. The server cache and the browser invalidate the same names. |
| T11 | Refetch is a dp-swap request fired by an event. `dpquery.js` fires `dp:refetch` on focus, on reconnect, on an interval and on invalidation. dp-swap's `dp-trigger` already takes any event name, so the refetch path needs no change to dp-swap. |
| T12 | A write invalidates explicitly: `Directive::invalidate(key)` writes `DP-Invalidate`. The helper `dp::invalidate(&cache, keys)` awaits the server-side tag invalidation before it returns the directive, so the browser's refetch cannot read the old cached page. |
| T13 | Prefer an `Oob` fragment over an invalidation, and an invalidation over a refresh. The response that already holds the new HTML costs no second request. |
| T14 | A background refetch never replaces a region that holds focus or a field the user changed. It waits until focus leaves. |
| T15 | dp-swap changes go in one release of the dp-swap project: GET forms send their fields, `dp:oobSwap` (M10), the last request to a target wins, and a prefetch entry has an age. Everything else is our own script. |
| T16 | Typed search params: a struct that derives `zod::Entry` and `SearchParams` reads the query and writes it back, with defaults left out and keys in declaration order. A page names its struct with `pub type SearchParams = ..;`, and `pages!` emits a typed `with(..)` helper. |
| T17 | A search param that breaks its rule is a 400 with a `help:` line, as a refused filter is. It is not replaced by the default in silence. |
| T18 | No new router. Typed routes, loaders, route caching and intent prefetch exist; search params are the gap. |
| T19 | Long lists have three tiers: pages (the default), "load more" with keyset pages, and a windowed list for an exact large count. CSS `content-visibility` serves the first two with no script. |
| T20 | A windowed list declares a fixed row height and reads windows by offset under the same condition, up to an offset cap. |
| T21 | TanStack Form is the form builder (FB1–FB18). This design adds two items to it, field checks on blur and dependent fields, and no second form layer. |
| T22 | Every row the table draws has an `id` from its key, so a morph matches rows by identity after a sort or a refetch. |
| T23 | A column the policy's field mask hides is removed from the declaration for that viewer before anything renders. `cols=` cannot name it back. |
| T24 | Tests: `brocanth-test` for every behaviour the server owns; the Chrome harness (M12) for every behaviour a script owns. |
| T25 | (Owner, 2026-12-28.) T1 stands: no `tanstack` crate, no `tanstack` module key, and no `tanstack` group label on the menu. |
| T26 | (Owner, 2026-12-28.) Column visibility and order live in the URL only. A saved view per user is a later phase. |
| T27 | (Owner, 2026-12-28.) The components ship plain semantic markup with attributes and `data-` hooks, headless as the form builder's FB4. No Tailwind classes, also in a project with `rsx-tailwind`. |
| T28 | (Owner, 2026-12-28.) The bundled dp-swap release of phase 2 (E1, E4, E5, E7, T15) is approved. |
| T29 | (Owner, 2026-12-28.) The `table` module writes an example page, `/tables/posts`, over the policy module's `Post`, with a migration for `posts`. Supersedes §10's "no example page". |
| T30 | (Owner, 2026-12-28.) The module needs `policy` and `rsx` (and a `PgPool`). `filters` and `pagination` are the crate's dependencies, not modules it needs. |
| T31 | (Owner, 2026-12-28.) A model entity's rows read through a plain `FromRow` struct over its table. Phase 1 has no SeaORM source. |
| T32 | (Owner, 2026-12-28.) `after` and `before` on a table that pages by number are a 400 until phase 5 brings keyset pages. |
| T33 | `q` narrows the rows in the same `WHERE` (`brocanth_search::Index::matches`); the table's sort orders them, not the rank. |
| T34 | A table's links keep the keys it does not read, after its own; `cols=` drops a name it does not know or the mask removed. |
| T35 | A selection of keys writes in one transaction; fewer rows changed than keys sent rolls it back (403). The write checks the writable mask. |
| T36 | The `i18n` module writes the table's words (`[table]`) into its catalogs: a catalog is one file per locale, with one writer. |
| T37 | `dp::invalidate` is `brocanth_cache::dp::invalidate`, behind the cache's `dp` feature, and a tag becomes a key with `TryFrom`, not `From`. |
| T38 | A `Region` selects `#<id> > *` from its URL by default, not `#<id>`. |
| T39 | dp-mutate keeps calling `dpmorph.outOfBand`, although dp-swap 0.2 fires `dp:oobSwap`. |
| T40 | The background-refetch guard holds while focus is in the region **or** a field in it differs from its default. |
| T41 | A `dp-get` form's fields replace its URL's query, as the same form does with no script. |
| T42 | E5 is in dp-swap; `dpquery.js` has no interim. The `BroadcastChannel` waits for phase 6. |
| T43 | `brocanth::routing::SearchParams` has `const KEYS` and `fn write(&self, out)` (plus `query()`). A const, not `fn keys()`, so `SEARCH_KEYS` is a `const` a route cache rule names. |
| T44 | The route cache keys a page on its declared keys only, `RouteRule::search_keys(SEARCH_KEYS)`, in declared order, so the order of the request's keys makes no new entry. A name is compared decoded, in `query_params` too: an encoded name (`pa%67e`) fell out of the key while the page still read it. |
| T45 | The derive is in a new crate, `brocanth-input-macros`, re-exported as `brocanth_input::SearchParams`. Its code names `brocanth_input::search`, which a pages macro crate should not own. It writes `KEYS` (with zod's `#[name]`) and `write` through `zod::Give`, against `Default::default()`. |
| T46 | Reading is zod's `Entry`: `brocanth_input::search::read`. A missing key, or one with no value (`page=`, as an empty GET form field sends), takes the field of `Default::default()`, so reading and writing agree about defaults. An unknown key is ignored. The defaults are the struct's `Default`, not a field attribute. |
| T47 | A refused value is a 400 (T17): one line per key, then `help: open <the same page without those keys>`. §16 question 4: the owner kept the 400 (T136). |
| T48 | `TableState` stays separate and does not implement `SearchParams`. Its keys come from a declaration at run time (each filter and its lookups), and `KEYS` is a const. The table's URLs do not change. A page with a table and a struct of its own declares only its own keys; the table's links keep them (T34). |
| T49 | The core generator writes `with` and `SEARCH_KEYS` (`RouteHelper::search_params`), as it writes `path`. `pages!` reads `pub type SearchParams = ..;` in the page file (public, no generic parameters). `path` keeps its signature; `with` and `SEARCH_KEYS` are reserved names only on such a route. |
| T50 | The example is the `input` module's `/greeting` page, with `rsx` (input revision 2; `i18n-routing` revision 3, because its shapes hold `input` and the page's links take the locale). `routes!` has no `search:` form yet, and there is no trybuild case: a struct of another page is a plain `E0308` by construction. |
| T51 | The admin reads its list's URL with its own reader, `ListState` (`brocanth-admin/src/listing.rs`), and draws a `TableView` from it. `TableState` is typed over a policy entity; the admin's columns are known at run time. The keys (T5) and their order are the table's. `ListQuery` is gone: `Admin::list` takes the query string, as `Admin::dispatch` does. |
| T52 | A column's `ColumnKind` gives its filter: an integer, a float or a decimal is a number (`=`, `ne`, `lt`, `le`, `gt`, `ge`); a boolean is yes or no; a column with variants is a choice; a short text, a `uuid` or an enum without variants is text (`=`, `ne`). A long text, a date, a time, JSON, binary and an unknown kind take none. Unnamed, the list filters on its yes-or-no and variant columns; `ModelAdmin::filterable` names the set. An excluded column never filters. |
| T53 | The filters reach the data source in `Search::filters`, beside the term, so `count` and `list` take one set and `AdminData` gains no method. A `Filter` is a column, a `Compare` and typed values; a text value compares with the column as text. The backoffice's contract carries them, at wire version 3. |
| T54 | The admin's facets keep T84's view: the option reads "Yes (3)", a choice with no row "(0)", and `FieldView::counts` holds the numbers. They are counted otherwise: the admin reads through `AdminData`, not `TableState::load`, so a facet is one `count` per choice under the rule, the term and the other filters, without its own column's (§4.8). Only a yes-or-no or a variant field has one. A `GROUP BY` method on `AdminData` waits for a model whose variants make the counts slow. |
| T55 | Superseded by T135. (Was: §16 Q3 stays open; the admin writes `sort=x&dir=desc` from `listing::sort_pairs`, reads that form and `sort=-x`, and redirects nothing.) |
| T56 | §16 Q4 is answered (T136), and the admin keeps this rule. A value its list refuses is dropped, and the list shows without it: a page that is not a number, a sort it does not offer, a filter of the wrong kind or comparison. `ListState::read` is the one place that drops it. |
| T57 | The admin's links hold only the keys its list reads, unlike T34: `done` and `n`, the line after an action, must not follow from link to link. Page one has no `page` key (T5); `per_page` is written as asked. |
| T58 | `ListCtx` holds a `TableView` and the links of each row (`RowLinks`: detail, edit, delete), by key. The table's id is `admin`, so the actions form stays `admin-actions` and a row is `admin-row-{key}` (T22). The admin draws no columns menu and no "all matching" button: its columns are `list_columns`, and its actions take keys. |
| T59 | dp-swap's `delay:` is a debounce (dp-swap 0.2.1): a new event restarts the wait, and the request and `changed` are read when it ends. The fix is in dp-swap, not a second timer in dp-query. |
| T60 | The live filter form swaps the whole table, `#<id>` with `dp-select="#<id> > *"` and `dp-swap="morph"`, not only the grid: the sort links, the columns form and the actions form's filter query carry the filters too. |
| T61 | The form pushes its URL (`dp-push-url="true"`), one entry per pause. The URL is the plain form's (T41), so a reload or a back step shows the same rows. |
| T62 | `TableFilters` writes the dp-swap attributes always, as phase 1 writes `dp-boost`: inert without dp-swap, and a plain form where the table's wrapper is not on the page. A table id that starts with a digit is escaped in the selector. |
| T63 | The button and Enter keep the plain GET submit, a full load of the same URL: `dp-trigger` takes one event, and `input` already covers typing, a choice and a box. |
| T64 | No `middleware-security-headers` revision: no project file holds a hash of dp-swap. The `table` module goes to revision 2 for one AGENTS bullet under `rsx-htmx`. |
| T65 | No `content-visibility` on a table's rows. Measured in Chrome: CSS containment has no effect on a `<tr>` or a `<tbody>` (internal table boxes), so the content of an off-screen row is laid out anyway. T19's script-free tier does not exist for a `<table>`; "load more" and the window are the answers. |
| T66 | "Load more" is `Table::more()`: keyset pages on the table's one sort, the key last. Such a table reads `after` and `before` (T32 lifted for it), and a `page` past the first is a 400 (`TableError::Paged`). The cursor is checked against the sort in `state`: a key of the wrong kind or number is a 400. |
| T67 | The last row is the sentinel, `TableMore` inside the `<tbody id="{id}-rows">`: `dp-get` the next page, `dp-trigger="revealed"`, `dp-target="this"`, `dp-swap="outerHTML"`, `dp-select="#{id}-rows > tr"`, `dp-push-url="false"`. It holds the range and a plain "Next" link. dp-swap 0.2 does all of it; no dp-swap change. |
| T68 | A "load more" table counts: every matching row, and the rows from the cursor on, so the last row says an exact range ("Showing 21–40 of 312 rows") for the rows it added. The summary paragraph and the numbered pager are not drawn; the pager's place holds "Previous" (`before=`) on a page read from a cursor. |
| T69 | The load reads the cursor columns back in SQL, under aliases cast to `bigint` or `text` (`brocanth_key_0`, ..), so the row type needs no accessor for its sort column. `Sortable` is taken by `more()` as function pointers, so `load` keeps its bounds. |
| T70 | A window is a page. There is no `window=` key: `dpwindow.js` fetches the pager's own link with `page` set (`data-window-href`) and takes `#{id}-rows > tr[aria-rowindex]`. The page size is the window's rows. Supersedes §7.3's `?window=1200`. |
| T71 | A window page that starts at `max_offset` or past it is a 400 with a `help:` line (`TableError::Deep`). The reachable rows are those of the pages that start before it; the pager and the script stop there, while `aria-rowcount` and the summary count every row. |
| T72 | The script draws the spacers, not the server: with no script a window table is one page and its pager (T3). It never moves a row, only the spacers around them, so focus survives; it keeps three windows and never drops the one that holds focus. It sets `table-layout: fixed`, the row height and the ellipsis; the server writes each cell's full text in `title`. |
| T73 | `dpwindow.js` lives beside `dpquery.js` in `brocanth-middleware/assets`, as `dp::WINDOW`, with its hash in `Csp::dp_scripts` (`middleware-security-headers` revision 4). The CSP's list and the Chrome harness are there, and the middleware names no capability crate. Supersedes §3 and §9's `brocanth-table/assets`. With `rsx-htmx` the `table` module writes it to `public/dpwindow.js` (revision 4); a page with a window loads it in its own markup. |
| T74 | Tests: `brocanth-table` for the server half (state, statements, Postgres, the drawn HTML); Chrome (`brocanth-middleware/tests/window.rs`) for the script and for the "load more" row driven by the vendored dp-swap. |
| T75 | E11 is in `dpquery.js`, not in dp-swap: dp-query opens the `EventSource` and fires `dp:invalidate`, so dp-swap's release waits for nothing. |
| T76 | One stream per page, from the first element with `dp-live`. Its topics are the keys of the regions inside that element, so a region outside it is not followed. |
| T77 | A key is a topic by one rule: `posts` is `posts/*`, `posts:42` is `posts/42`. A row of a collection the page follows whole is not asked for again; a key that is no topic is skipped. |
| T78 | An event names keys, never data: a collection's event invalidates `posts` and the row its `id=` line names, a row's event invalidates `posts:42`, and `lagged` invalidates every live key. The refetch goes through the page's handler and its policy. |
| T79 | A refused stream stays closed until the topics change. A stream that replaces an open one sends `last=`, so the server says `lagged` when a frame fell between them. |
| T80 | The server keeps "one refusal refuses the request". `follow` authorises every topic before the broker sees the client, and its generated test shows a refused topic is never subscribed. |
| T81 | Other tabs hear a write on the `BroadcastChannel` `dp-query`: key names only, and only for a write of this tab. A received key fires `dp:invalidate` with `from: "tab"` (`"live"` from the stream) and is never sent again. |
| T82 | A region invalidated while the tab is hidden refetches when the tab shows, whatever its `dp-refetch`. Before, only a `focus` region woke. |
| T83 | `rsx-htmx` revision 6 and `realtime-sse` revision 2, each with its `Upgrade` line. No `security-headers` revision: the CSP hash comes from `dp::QUERY` at run time and the file it writes does not change; `connect-src 'self'` admits the stream. |
| T84 | `Col::facet` counts a choice or yes-or-no filter: one `GROUP BY` in the load under the rule, `q` and the other filters, also on an empty page. The option reads "draft (3)", a value with no row "(0)"; `FieldView::counts` holds the numbers. |
| T85 | `.estimate_count(n)` reads the planner's guess for the load's own `WHERE` (the rule, the filters, `q`) from `EXPLAIN`, not `pg_class.reltuples`. `reltuples` ignores the rule, so it would tell a viewer how many rows they cannot see (§4.10). It replaces §15's "when no filter is set". |
| T86 | The guess is the total only at `n` or more; under `n` the load runs `count(*)`. That costs one `EXPLAIN` more per load. The planner never guesses fewer than one row, so `n` must be large: `n = 1` says "about 1 row" over an empty list. |
| T87 | With a guessed total the summary says "about" (`Labels::summary_about`), and the "every matching row" button names no number (`Labels::apply_all`). The pager follows the guess: a page past the real end is empty, not an error. |
| T88 | A pin is `Table::pin_start(id)` or `pin_end(id)`, in the declaration only, not in the URL (§4.7). A pinned column needs `Col::width(rem)`; without one, or for an unknown id, the build panics with `help:`. A pinned column is drawn in its group (start, the others, end) whatever `cols=` says. |
| T89 | The width hint and the pin are inline `style` on the header and the cells: `position:sticky; inset-inline-<side>: <the widths before it>rem`, and on the header `border-box` with `width` and `min-width`, plus a `data-pin` hook. No class (T27). Under a CSP with no `'unsafe-inline'` in `style-src`, nothing sticks and the table still reads. No `resize`: a browser does not resize a table cell, and a dragged width is not kept (T26). |
| T90 | A move button is a submit button of the columns form, `name="move" value="up:<id>"`: the form sends the ticked boxes and the move, and the state applies the move to them. `move` is a reserved key, and the links never hold it. A move swaps two shown columns of one pin group; a move that cannot apply changes nothing and is not a 400, as `cols=` is presentation (T23). |
| T91 | The show button comes first in the columns form, so it is the default button: Enter and `brocanth_test::Form::submit` press it, not a move. A move button's text is an arrow with `aria-hidden`; its `aria-label` names the column and the way. The first column of a group has no up button and the last no down button. |
| T92 | The four new words are `Labels` fields: `move_up`, `move_down`, `summary_about`, `apply_all`. The `i18n` module writes their keys (revision 4), and the table example's `labels()` fills them (`table` revision 3). Both upgrades are manual: `Labels` is a struct literal in a project's `labels()`, which does not build without the new fields. |
| T93 | `routes!` takes `search: T` on a single route, any verb: the table's form of `pub type SearchParams = ..;`, through the same `RouteHelper::search_params`, so `with` and `SEARCH_KEYS` cannot differ between the two tables. `T` is a path with no generics, read from the module that calls the macro. It is refused on a resource or a group, with `help:` (the page on its own line, `except: [index]`), and one path takes one struct. |
| T94 | The trybuild case is `brocanth-routes/tests/ui/search_params_of_another_page.rs`, in the `trybuild` nextest group: `with(&TagsParams)` on the posts route is `E0308`. The structs implement `SearchParams` by hand, so the crate gains no dev-dependency on `brocanth-input` and zod. One case covers `pages!` too: the same generator writes `with`. |
| T95 | The canonical URL of a page with search params comes from the struct: `ctx.meta().search_params(&params)` stores `params.query()`, and `Head` puts it after the request's path. The struct's `write` is already canonical (declared keys only, declared order, defaults out); `Head` cannot know the keys or the defaults, and `input` and `meta` stay independent modules, so the page hands the struct over. An explicit `canonical(..)` stays the whole URL. A page that hands nothing over keeps the path-only canonical, as before. |
| T96 | The hreflang alternates and `og:url` keep the same query as the canonical URL. Reason: the alternates of one page must name the same page in each language, and a search engine can ignore a canonical URL that its alternates contradict. |
| T97 | `meta` revision 3, with its `Upgrade` line: the AGENTS section tells a page with search params to call `ctx.meta().search_params(&params)`. The `content` and `i18n` goldens that hold `meta` follow. `input` stays at revision 2: `/greeting` does not adapt to `meta`, so the two modules need nothing of each other. |
| T98 | §16 question 4 is untouched: the canonical URL takes the struct that `ctx.search_params` read, so a refused value is still the 400 of T47 and a canonical URL never names a refused value. The table's links through `with` still wait (T48). |
| T99 | dp-window ships in `public/dpswap.min.js`, after dp-query (`rsx-htmx` revision 8). A `dp-boost` visit runs no `<script>` of the page it swaps in; the layout's file stays loaded across visits, and dp-window already picks up a table on `dp:afterSwap`. Not chosen: re-initialising on the swap event (the script does that already; it was never loaded), a loader that runs a swapped page's scripts (dp-swap's work, and a swap that runs code is a wider surface), a second `<script>` in the layout's head (one more request on every page, and a layout edit per module). |
| T100 | The `table` module, revision 5, writes no `public/dpwindow.js`. `brocanth upgrade` deletes the file when unedited; its `Upgrade` line has a manual step, with `rsx-htmx` only: remove any `<script>` a page of the project's own wrote for it. `brocanth-table`'s `scaffold` feature no longer needs `brocanth-middleware`. Supersedes §10's "`dpwindow.js` in `public/`" and §23's revision 4 file. |
| T101 | dp-window is in the file with or without `table`: `rsx-htmx` writes one file per revision, and a project that adds `table` later copies nothing. It costs 10 KB (3.7 KB gzipped) on every page; on a page with no window table a scroll or a resize schedules no work. |
| T102 | No `middleware-security-headers` revision. `Csp::dp_scripts` hashes `dp::WINDOW` at run time, for a page that inlines it; a generated project serves the file under `'self'`, and no generated file holds a hash or names dp-window. The Chrome case `a_browser_runs_a_window_reached_by_a_boosted_click` (`brocanth-middleware/tests/window.rs`) runs the file as `rsx-htmx` writes it; without dp-window in it, the case fails. |
| T103 | Dates are two new `brocanth-filters` kinds, `Kind::Date` and `Kind::DateTime` (`Filters::date`, `datetime`; `Col::filter_date`, `filter_datetime`), over a `timestamptz` column, bound as `Value::Timestamptz`. Not a SQL `date` column: `brocanth-policy` has no date value, and a `date` compared with a `timestamptz` bind is cast in the session's `TimeZone`. A `Value::Date` touches every crate that binds a `Value`; it waits for a user. A `date` column has its own kind since T123–T125. |
| T104 | The values are read in UTC, not in the viewer's zone. One URL names the same rows for every viewer (T5), a GET form sends no zone, and the server needs no time zone database. The date-time legend says "(UTC)". A zone per column waits for a user. |
| T105 | A value names a span: its day, minute or second. `__ge` and `__le` keep the span, `__gt` and `__lt` leave it out. The form's to field is `__le`, so the day a person picks is kept; `__lt` stays the exclusive end a link can name. Each bound is one comparison with an instant (`at < <start of the next day>`), so the column's index serves it. |
| T106 | The lookups are `lt`, `le`, `gt` and `ge` (and `null` after `.nullable()`). No `=`, `ne` or `in`: a day is a range, and `ge` with `le` of one day says it. `day=2026-12-01` is a 400 whose `help:` names the lookups. |
| T107 | A date is `YYYY-MM-DD` (years 1 to 9999, a day of the calendar); a date-time is `YYYY-MM-DDTHH:MM`, as `datetime-local` sends it, or `…:SS`. An offset, a fraction or `2026-02-30` is `FilterError::Value`: the 400 with `help:` of every bad filter value today. §16 question 4 is not touched. |
| T108 | The view is `FieldKind::Range(RangeView)`: a fieldset with the column's label as its legend, two inputs with a label each (`Labels::from`, `to`), ids `{table}-filter-{column}-from` and `-to`. The form's hidden fields leave out the `__ge` and `__le` it draws, so emptying a field drops it. `i18n` revision 5 writes `range_from` and `range_to`; `table` revision 6 fills them in the example's `labels()` and names the filters in AGENTS.md. |
| T109 | The admin's `cols=` chooses among the list's columns (`ModelAdmin::list_for`: `list_columns`, or every column not excluded). It hides and orders them; it never adds a column the list leaves out. Reason: a long text, JSON or a column the developer kept off the list stays off, and an excluded column cannot be named back (T23's place, with no read mask). |
| T110 | `ListState::read` reads `cols` and `move` as `TableState` does (`listing::read_cols`): every `cols` key, split at commas; an unknown or repeated name is dropped (T34); no known name is the default; the default order writes no `cols`. A link writes `cols` after the sort and before `per_page` (T5's order), commas unencoded. T57 holds: no link holds `move`. |
| T111 | The columns form is the table's `ColumnsView` (T90, T91), drawn in the admin's classes by `Columns` in `list.rsx`: a `<details>` under the bar, the show button first, move buttons named with the table's English words, the rest of the state in hidden fields. It is drawn only for a list of two columns or more. The admin pins nothing, so a move swaps with either shown neighbour. |
| T112 | The admin's `<caption>` holds the model's plural and is visually hidden with Tailwind's `sr-only` (absolute, a 1px box, `clip-path`), not `display: none`, which hides it from a screen reader too. The `<h1>` says the same to the eye (§4.11). |
| T113 | The server draws the select-all box, `hidden`, in the header row of a table with an action: `id="<table>-select-all"`, `form=` the actions form, `aria-label` from `Labels::select_page`, `data-table-select-all`, and no `name`. With no script it is not drawn and not read out, and "every matching row" is the no-script way to act on more than one row (T3). The script only removes `hidden`. Not chosen: a box the script creates (a morph removes an element the new HTML lacks, and markup drawn by hand could not place or label it), a box shown with no script (a control that does nothing). |
| T114 | The script is a second block of `dpwindow.js`, dp-select, with its own guard (`globalThis.dpselect`) and no state shared with the window. dp-window is already the table's script in `public/dpswap.min.js`, on every page (T101), picked up on `dp:afterSwap`, and allowed by its hash (T102). Not chosen: dp-query (it knows regions and keys, not tables, T1); a sixth file `dptable.js` (a new `const`, a sixth hash in `Csp::dp_scripts` and a `middleware-security-headers` revision for its counting comment, for 100 lines); renaming `dpwindow.js` (its name is in `rsx-htmx`'s upgrade lines and in pages that inline `dp::WINDOW`). |
| T115 | The box's state is read from the row boxes each time, never kept: ticked when every row box of its form in its table's `<tbody>`s is ticked, mixed (`indeterminate`) when only some are, clear when none is. It is read again on a `change` or a `reset`, on `dp:afterSwap`, and by a `MutationObserver` on each table with a box (rows that come or go, and a morph that puts `hidden` back). So a live filter swap, a "load more" append and a window fetched or dropped all leave it right with no hook in those scripts. |
| T116 | "The page" is the rows in the DOM. A tick ticks the row boxes there; a row that comes in later is clear, and turns a ticked box mixed; with a window, the rows of the windows dp-window holds. The script sets `checked` and fires no event on the row boxes. The rows the page does not hold are the matching button's job (T9), which the write checks under the rule. |
| T117 | Words and revisions: `Labels::select_page`; `i18n` revision 6 (`[table]` `select_page`) and `table` revision 7 (the example's `labels()`, and an AGENTS bullet with `rsx-htmx`), both manual as T92; `rsx-htmx` revision 9 for the new `public/dpswap.min.js`. No `middleware-security-headers` revision: the hash of `dp::WINDOW` is computed at run time and no generated file holds it (T102). Tests: Chrome (`brocanth-table/tests/live.rs`, `select.test.js`, the shipped `DataTable` with dp-swap, dp-morph, dp-query, dp-window), and the markup and the no-script post without a browser. |
| T118 | The admin filters a `ColumnKind::DateTime` column (`timestamptz`, and `timestamp`) by a range of days, `FieldKind::Range` with `type="date"`, from `__ge` and to `__le`, as `Kind::Date` (T103–T108). Only when `ModelAdmin::filterable` names it, as a number or a text: the default filters stay the yes-or-no and fixed-choice columns, so no existing list gains a field. Days, not minutes: a day is what a person narrows a list by, and a `type="date"` field cannot show a minute a link named, so the form would drop it. A SQL `date` column still takes none (T103). |
| T119 | `ListState::read` reads a date with `brocanth_filters::Kind::span`, made public for it: one calendar and one span rule for the table and the admin, no second copy. A bad day, a date-time, `=` or `ne` is dropped as every bad value is: the admin keeps its drop (T56, T136), so `ListState::read` keeps its `continue`. The URL keeps the day as written; the form carries a `__lt` or `__gt` in a hidden field and leaves out the `__ge` and `__le` it draws. |
| T120 | A bound reaches the data source as `Value::Instant(i64)`, microseconds since 1970-01-01 UTC, in a `Filter` that already compares: `__le` is `Lt` the next day, `__gt` is `Ge` it. Not `Value::Text`: the contract compares text with the column cast to text, and a `timestamptz`'s text follows the session's `TimeZone`. A count of microseconds chooses no date library, so the reason `Value` had no date holds; a row's date is still text. `Value::as_instant` reads a source's text (a day, a moment, a fraction, an offset) for an in-memory source: `Fixture` compares with it. The backoffice's wire is version 4, since an application on 3 cannot read the new variant. |
| T121 | `brocanth-admin-model` binds an instant as the column's own type (`instant_of`): a `timestamptz` column takes a `timestamptz`, a `timestamp` column the UTC wall clock. Bound as a `timestamptz`, a `timestamp` column would be cast in the session's `TimeZone`, and one URL would name other rows on another server. Its Postgres test runs in a session 14 hours ahead of UTC. |
| T122 | The admin's grid draws the select-all box of T113 in its own header cell (`TableView::select_all_id`, `form=` the actions form, `Labels::select_page`, `hidden`, no `name`), and the layout inlines `dp::WINDOW` as its fifth script (`WINDOW_SCRIPT` for an ejected layout). No change to `brocanth-table` or `dpwindow.js`: dp-select finds the box by `data-table-select-all` and its rows by `form=` in the table's `<tbody>`, which the admin's row boxes already have. The default Content-Security-Policy already allows the script by hash (T102). |
| T123 | `brocanth-policy` has `Value::Date(i32)`: days since 1970-01-01, bound by every adapter as a SQL `date` (sqlx and SeaORM `NaiveDate`, `::date` in `brocanth-resource`, `ChronoDate` in the RLS bridge). `chrono::NaiveDate` converts (feature `chrono`), and `typed::Date` with its `ColumnType` lets `policy!` declare a `date` column. Reason: a day bound as a `timestamptz` makes PostgreSQL cast the `date` side in the session's `TimeZone`. Plain data, as `Timestamptz` (the enum is the same with every feature set); `i32`, as PostgreSQL's own `date`. Breaks each exhaustive `match` on `Value`; every one in the workspace now names it. No subject attribute and no keyset sort of this kind: no user yet. |
| T124 | The declaration is a kind of its own: `Kind::SqlDate`, `Filters::sql_date`, `Col::filter_sql_date`. Reason: what differs is the column's SQL type, and a kind is how a filter already says what its column holds (`int`, `float`); the name says the type to a person or a model that writes the table. Not chosen: a flag on `filter_date` (a second call to forget, and one name for two binds), `filter_day` (does not say which column it fits), reading the type from the database (one more query per table, and `Column` carries no type). A wrong choice still runs, cast in the session's zone; the docs and AGENTS.md say which to use. |
| T125 | `Kind::SqlDate` compares day with day: `__ge` is `>=`, `__le` `<=`, `__gt` `>`, `__lt` `<`, on the bound `date`. The rest is T105–T108 unchanged: `YYYY-MM-DD`, the lookups `lt`, `le`, `gt`, `ge` (no `=`, no `in`), the 400 with `help:`, the form's `type="date"` range, its legend with no "(UTC)". `table` revision 8: AGENTS.md's date bullet names `.filter_sql_date`. The Postgres tests set the session's zone after the connection: sqlx sends `TimeZone=UTC` at startup and that won over the startup option, so the tests of §26 ran in UTC until now; each one now checks the zone. |
| T126 | The read mask is `brocanth_policy::Policy::readable(&subject) -> FieldMask`, beside `writable`, and it defaults to `FieldMask::all()`. The table takes it in `Table::mask(&policy.readable(&who))` and the admin asks it per screen: one source of truth, no second policy model. Additive: a default that denied would show every policy written before it an empty row, and the row rules (`list`, `view`) already deny by default; this mask only narrows the rows they admit. `brocanth-rls` grants no column from it: a mask per subject is not a grant per role (policy-rls-bridge decision 9). |
| T127 | A read mask that refuses the primary key shuts every rule of that model for that subject: `Gate::Shut` and no admission, so every screen answers 403 and reads no row, and the wire refuses every scope. The key is the row's address (each link, the row `id`, the checkbox value), so a screen cannot hide it and still name the row. Not chosen: show the key anyway (it ignores the policy), or rows with no link. |
| T128 | The admin builds each screen from the model without the refused columns (`Admin::seen`): no header, cell, `cols=` box, filter, facet, sort, search column, detail row or form field, on the create form too (a write mask cannot put back what the read mask removed). A URL that names such a column is read as one that names an unknown column (T34; §16 Q3 and Q4 untouched): dropped, the same rows in the same order, no 400, which would say the column exists. An inline found by a refused column is not drawn; a foreign-key label or choice found by a refused column of its target is not read. |
| T129 | No count, order or row can be made by a refused column. The screens build none (T128); the source each request reads through is wrapped (`masked.rs`), so every row a read returns, the row a locked write read included, loses the refused cells before a screen, a `display` function, a record page or the journal sees it, and a count or a list that searches, filters (a facet is a count with a filter) or sorts by one, or a fetch of many by one, is an error, not an answer. The wire server does the same in the application's process: it takes the refused cells out of each answer and refuses such a call with `Refused`. Wire version 5. |
| T130 | The mask is over the entity's columns (`rows::Unreadable`). A column the entity does not declare is refused under `only` and `deny_all`, and read under `all` and `except`, as a column added later is. The journal hears a write as its author may read it, in one process or over the wire. |
| T131 | The history tab draws the journal under each viewer's read mask (`brocanth_audit::admin::masked`). It asks `PanelRequest::hidden(table)` (`ReadMask`, which `RecordAccess` now extends; every column without an access); a hidden field loses its name and values; a label shows only when the mask hides no column of its table, since a `display` function may build it from one; a model whose key the mask hides (T127) shows no entry. An update whose every field is hidden is left out, not shown with no field list: a bare "updated" line still says when a hidden column changed, and a left-out entry says nothing. A create or a delete stays (the row's life shows on its list). A page the mask thins is filled from older entries, so a short page or an "Older changes" link says nothing about what was left out. Over the wire, `PanelServe::serve_masked` takes the server's own mask (`remote::Masks` over its `RowCheck`) for the member of staff it resolved, never a list the caller sent; `HistoryServe::serve` alone reads under a mask that hides every column, so it fails closed; the backoffice masks the answer again with its own. No wire version: the call and the answer keep their shape. |
| T132 | The index's "{n} columns" counts the columns of `Admin::seen`: a count of every column says how many the read mask hides. |
| T133 | An edit that sets a column its author may write but not read (a `BulkAction::set`, `ActionCx::update`) journals it with no value before (`FieldChange::before` `None`): the masked source took the column out of the row the admin read, so the value before is not known, and the admin does not make one up. The history draws an update with no value before as `name: set to v`, not `empty → v`, which claims a before it never saw; a real NULL before reads the same, which is still true. Not chosen: a third state on `FieldChange` and the audit table, a schema change for one rare case. |
| T134 | Two known limits of the read mask, not built. (a) A unique constraint over a hidden column answers 422 on a clash and 303 otherwise, so a person who may write the column but not read it can test a guess for equality (admin.rs create and edit, `brocanth-model` `errors.rs` unique mapping). Hiding the clash would hide a real form error; the cure is a write mask that does not grant a column the read mask hides. (b) The wire's `Hello` answer lists every column of every model (`Welcome::registry`). It is service to service, sent before any session, and the same for every viewer; the backoffice binary holds the names, never a value, and each screen drops the hidden ones (T128). |
| T135 | (Owner, 2026-12-30.) §16 Q3: the admin writes the shared sort form (T5), `sort=x` ascending and `sort=-x` descending, from `listing::sort_pairs`. It reads the old `sort=x&dir=desc` with no end date, and adds no 308. Reasons: `read_sort` already reads both forms, so an old bookmark sorts as before with no redirect. A 308 takes its `Location` from the request (an open-redirect surface), resends a POST with its body, and dp-boost pushes the old URL into the history before the fetch anyway. The repo has no release tags, so "one release" has no end. If the reader stopped reading `dir`, an old `dir=desc` bookmark would sort ascending in silence (`(false, None) => Ascending`), so the old form stays readable for good. No wire change: the backoffice wire carries the sort as a struct. No module revision: the admin's templates live in the crate. Supersedes T55. |
| T136 | (Owner, 2026-12-30.) §16 Q4: a search param that breaks its rule stays a 400 with its `help:` line (T17, T47). No code change. Reason: a page that shows the default in silence does not match its URL, and nobody sees the mistake; the 400 names the key and links to the page without it. The admin keeps its drop (T56): a 400 on a column the read mask hides would say that the column exists (T128). |
| T137 | (Owner, 2026-12-30.) §16 Q6: `dp-optimistic` (E9, phase 7) is dropped. Reasons: dp-mutate already shows a pending state (`aria-busy`, the `dp-request` class, one request in flight per element; `brocanth-middleware/assets/dpmutate.js`). A guess shows a write that the server can refuse (403, 409). As designed it breaks: with `dp-target="this" dp-swap="outerHTML"` the real answer swaps into a detached element; a network error or a timeout reverts nothing; a redirect to sign-in arrives as a 200 and swaps in. An application that wants a guess listens to dp-mutate's `dp:beforeRequest`, `dp:responseError` and `dp:sendError`. |
| T138 | (Owner, 2026-12-30.) §16 Q7: server-side `GROUP BY` grouping is out, and waits for a user, as multi-column sort does (T8). Reasons: a group row has no key, and the morph needs one (T22). Groups break keyset and window paging (T8, T20, T66) and the one row type of `TableState::load`. An aggregate or a group key over a masked column is a new leak path (T129). In the admin it needs a new wire op and wire version 6, so applications and a standalone backoffice must then deploy together. Facet counts and a filter link per value already give "how many per value" and the drill-down. A future design runs the `GROUP BY` under the rule, and refuses a masked column as a group key or as the input of an aggregate. |
| T139 | A filter on a SQL `date` column reaches the admin's data source as `Value::Date(i32)`, days since 1970-01-01, the shape of `brocanth_policy::Value::Date` (T123). Not the UTC day of a `Value::Instant`: (a) an application on wire 5 binds an instant for a `date` column as a `timestamptz` (`instant_of`'s other arm), so PostgreSQL casts the column in the session's `TimeZone` and a new backoffice would get wrong rows from an old application with no error; a new variant makes the two refuse each other at `Hello`. (b) An instant inside a day needs a rounding rule per comparison (up for `>=` and `<`, down for `<=` and `>`) that each source must get right; a day needs none. (c) The table and the policy already say "a day" for this type. Cost: each exhaustive `match` on `brocanth_admin::model::Value` needs an arm; every one in the workspace names it. The backoffice's wire is version 6. |
| T140 | The admin reads a `ColumnKind::Date` column as `FilterKind::SqlDate`, only when `ModelAdmin::filterable` names it (T118), with `brocanth_filters::Kind::SqlDate` (one calendar, T119). It compares day with day, as T125: `__ge` is `Ge`, `__le` `Le`, `__gt` `Gt`, `__lt` `Lt`, each on the day itself, not shifted to the next day's first instant as T120 does for a date-time. The rest is T118–T119 unchanged: the two labelled `type="date"` fields, the hidden `__lt` or `__gt`, the URL as written, a bad day, a date-time, `=` and `ne` dropped (T56, T136). The read mask needs nothing new: `filters_for` takes the masked model (T128), so a hidden `date` column draws no field and its keys are dropped. |
| T141 | The sources: `Fixture` compares a `Value::Date` with `Value::as_date` of the cell, which reads only `YYYY-MM-DD`; `brocanth-admin-model` binds it as a SeaORM `ChronoDate` in `value_of`, beside the column itself, not cast to text. Its Postgres test sets the session to `Pacific/Kiritimati` after the connection and checks it and that the zone moves a day; bound as a `timestamptz` instead, each range there loses its first day. |
| T142 | (Decided without the owner, 2026-12-31.) A table has a second source: `TableState::load_from(rows, rule)`, for rows that are not in Postgres (a CLI's output, a fixture, another service's answer), with `R: RowView<E::Column>`. It returns the same `Loaded`, so `Loaded::view` and the shipped components work unchanged. The rule AND the filters are one `Pred`, as the SQL path compiles it, evaluated on each row with `Pred::admits` (brocanth-policy's interpretation that agrees with SQL, `NULL` included): no second filter language. It applies the filters, the sort with the primary key last, pages, "load more" (the cursor compares as the SQL path's does), windows, `q` (T143), facets and the read mask (`Table::mask`, on the declaration). Reasons: an application wrote about 330 lines to do this outside the crate, with each column declared twice. T4's worry, a list filtered after it was read lies about its total, does not hold here: the rule runs on every row before the count, so the total counts the rows the pages show. The total is always a count, never an estimate. A rule that needs the database (`EXISTS`, an opaque fragment with no evaluator) is `TableError::Source`, a 500 with a `help:` line. |
| T143 | (Decided without the owner, 2026-12-31.) `q` over rows in memory runs through `Table::search_rows(|row, q| ..)`, the project's own test of a row against the term. Each source refuses the other's search with `TableError::Source`, a 500 with a `help:` line: a `brocanth_search::Index` on `load_from` with a term, and `search_rows` alone on `load` with a term. Reasons: the index is PostgreSQL full-text search (`websearch_to_tsquery`, stemming, trigram similarity); an approximation in Rust would disagree with it silently, and a search that matches other rows than the page claims is worse than an error. A closure cannot run in SQL. With no term nothing searches, so a table with both kinds loads from either source. |
| T144 | (Decided without the owner, 2026-12-31.) A column id, a table id, a sort name and a choice can be built at run time: `Col::new(impl Into<Cow<'static, str>>, ..)`, `Col::filter_choice(column, impl Into<Choices>)` (a literal `&["a", "b"]` or a `Vec<String>`), and in `brocanth-filters` `Name = Cow<'static, str>` and `Kind::Choice(Choices)`. A column id is lower-case ASCII letters and digits with one `_` or `-` between two of them, from a letter: `north-1` is an id. Hyphens are safe: the lookup separator is `__` (and two separators in a row are refused), the `-` of `sort=-id` is only a prefix and an id starts with a letter, `cols=` splits on `,` and a move on `:`, and `{table}-filter-{id}` already holds hyphens. The one clash, a date range's `{table}-filter-{id}-from` and `-to` against a column called `{id}-from`, is refused at declaration. `Col::try_new` and `Table::try_column` return `TableError::Declaration` (500) for a column made from data, with a `help:` line that gives the id it could be (`North 1/A` → `north-1-a`); `Col::new` and `Table::column` panic with the same text, as before. Reasons: a column per value of the data (a cluster) needed an interner that leaked each word, and a hyphenated id was a 500 at request time. Cost: `Kind` and `filters::Sort` are no longer `Copy`, and `Col::id`, `Table::id` return `&str`. |
| T145 | The filter form and the columns form carry the keys the table does not read as hidden fields, after their own, as the links do (T34): a GET form sends only its fields, so a page's own search params (`cluster=`) were lost on a filter. The keys a form writes (each filter, `q`, `cols`, `move`) and `page` are not among them, so none is sent twice. |
| T146 | (Decided without the owner, 2026-12-31.) Rows in memory sort as PostgreSQL does with the `C` collation: text in byte order, `NULL` last ascending and first descending, ties broken by the primary key in the same direction. PostgreSQL under another collation (`en_US`) can order text otherwise, so the two sources agree on text sorts only where the collations agree. Reasons: one row does not say which collation a database uses (brocanth-policy's `eval` refuses `<` on text for the same reason), and byte order is the one order that needs no locale data. A sort column holds no `NULL` anyway (`Filters::sort`). |
| T147 | (Decided without the owner, 2026-12-31.) The selection has an in-memory side: `Selection::pick(rows, rule)` returns the rows a list of keys or "every matching row" names under the write's rule, and `Selection::pick_for_update(rows, rule, mask, columns)` checks the writable mask first, as `Selection::update` does. Fewer rows picked than keys sent is `TableError::Denied` (403), and the project changes nothing, as the SQL write rolls back. Reasons: the masks and the rule of a write must hold for rows in memory too, or `load_from` would be the read half of a table only. |

## 1. The model in one paragraph

TanStack moves a server's data into the browser and manages it there:
a table model over loaded rows, a query cache with stale times, a router
that validates search params on the client. brocanth keeps the data on the
server and moves HTML. A table is a SQL query under the policy's rule,
read from the URL and rendered by rsx. A query is a region of the page
with a URL and a set of keys; a script refetches it when it may be stale,
and a write names the keys it changed. Search params are a typed struct
that reads and writes the query string. A long list is a window over a
count. A form is the form builder. The browser holds the DOM and the URL,
and nothing else.

## 2. What exists today

| TanStack idea | brocanth today | Gap |
|---|---|---|
| Table: sort, filter | `brocanth-filters` (`Filters`, `Applied::condition`, `sort=-x`) | no column model, no view, no components |
| Table: pagination | `brocanth-pagination` (`Page`, `Limits`, `Links`, `Pager`, keyset `Cursor`) | none |
| Table: search | `brocanth-search` (`Index::query` around a `Condition`) | not joined to a list |
| Table: selection, bulk action | admin `BulkAction`, checkboxes with `form=` | admin only |
| Table: visibility, order, pinning, sizing, facets, grouping | nothing | all |
| Admin list | `ListQuery` (`page`, `per_page`, `q`, `sort`, `dir`), `ListCtx`, `list.rsx` | a second query format; no filters |
| Query: fetch, swap | dp-swap `dp-get`, `dp-trigger` (`load`, `revealed`, any event, `once`, `changed`, `delay:`, `throttle:`, `from:`), `dp-indicator` (class `dp-request`), `dp-select`, `dp-push-url` | no polling, no focus or reconnect refetch |
| Query: dedup, cache | route cache with single flight per process (C4), tags, `TagInvalidator`; dp-swap's in-memory prefetch map (32 entries) | no browser-side stale time; the prefetch map never ages |
| Query: mutations | dp-mutate (`dp-post` .. `dp-delete`, CSRF header, 422 swap), `Directive`, `Oob`, `Oob::morph` | no invalidation channel |
| Query: optimistic updates | nothing | all |
| Query: push | `realtime-sse`, `realtime-websocket` (topics, gate) | no bridge to a region |
| Router: typed routes | `pages!` and `routes!` helpers, localized (U3) | none |
| Router: search params | `ctx.query_as::<T>()` reads a zod struct | no writer, no typed link, no cache key list |
| Router: loaders, pending, preload | the handler; route and fragment cache; `dp-indicator`; `dp-prefetch`, dp-swap's boost prefetch | no `aria-busy`; the prefetch map never ages |
| Virtual | nothing | all |
| Form | designed: `docs/form-builder.md` | blur checks, dependent fields |

One fact from the vendored build matters for every list: dp-swap's
`dp-get` on a `<form>` sends no form fields (M11). Today a filter form is a
plain GET that reloads the page. That works, and it is the first dp-swap
change (§9, E1).

## 3. Packaging (T1)

**Decision T1: no `tanstack` crate and no `tanstack` module key.**

| Idea | Crate | Module | Why there |
|---|---|---|---|
| Table | new `brocanth-table` | new `table` | It joins `filters`, `pagination`, `search` and `policy`, and ships rsx components. That is a capability crate (PLAN.md §8). |
| Virtual | `brocanth-table` (`Window`, `assets/dpwindow.js`) | `table` | A window is a mode of a table or a list, over the same state and the same load. |
| Query | `brocanth-middleware` (`dp::Region`, `Directive::invalidate`, `assets/dpquery.js`) | `rsx-htmx` (revision bump) | It is the dp layer. dp-morph set the precedent (M1, M11): a script beside dp-swap, inert until a page uses its attributes. |
| Search params | core `brocanth::routing::SearchParams` (trait); `brocanth-input` (`ctx.search_params`, the derive); `brocanth-pages` (`with` helper) | `input` and `rsx` (revision bumps) | The trait sits beside `LocaleSegment` (U5): the generated helpers must not name a capability crate. The reader is the entrance. |
| Form | `brocanth-forms` (FB18) | `forms` (FB18) | It is the form builder. |

Reasons:

- A module key says what a project gets. `brocanth add table` reads; an
  LLM that looks for "table" finds `table`. `tanstack` names a JavaScript
  project, and an author would expect its API or its package.
- The four ideas have different needs. A table needs `policy`, `filters`
  and `pagination`. Query needs only `rsx-htmx`. Search params need only
  `input`. An umbrella module would either write nothing on its own or
  force all four.
- The realtime pattern (`realtime` with `realtime-sse` as a part that is
  off) fits a parent that owns a shared runtime. Nothing here is shared
  that way.

Rejected: one crate `brocanth-tanstack` with four modules. It ties a table
to a script and a router change that have no code in common, and it puts a
third-party name on a public crate.

## 4. Table

### 4.1 The idea

TanStack Table is headless. It takes column definitions and rows, and
gives back a row model and the state that shaped it: sorting, column
filters, a global filter, pagination, grouping, expansion, row selection,
column visibility, order, pinning and sizing. The state is plain data the
application may own. Rendering is the application's.

### 4.2 Server-side

- The column definitions are a Rust declaration over the policy entity's
  column enum, as `Filters` is.
- The state is the query string (T5). It is plain data, it is in the URL,
  and a link shares it.
- The row model is a SQL query: the rule, the filters and the search in
  the `WHERE`, the sort in the `ORDER BY`, the page in `LIMIT` and
  `OFFSET` or a keyset cursor. The count uses the same condition.
- The view is `TableView`, a plain value. rsx draws it.

### 4.3 State in the URL (T5, T8)

| Key | Means | Read by |
|---|---|---|
| `{name}`, `{name}__{lookup}` | a filter | `brocanth-filters` |
| `sort=name`, `sort=-name` | the one sort column | `brocanth-filters` |
| `page`, `per_page` | an offset page | `brocanth-pagination` |
| `after`, `before` | a keyset page | `brocanth-pagination` |
| `q` | the search term, when the table has an `Index` | `brocanth-table` |
| `cols=title,status` | the visible columns, in order; absent means the declared default | `brocanth-table` |

A declaration that uses a reserved key as a filter name (`q`, `cols`,
`sort`, `page`, `per_page`, `after`, `before`) is refused when the table is
built, with a `help:` line, so the conflict shows at start, not as a wrong
list.

**Decision T8: one sort column.** `Applied::sort` is one `Sort<C>` today,
the keyset cursor needs one leading column plus the key, and a
server-rendered header has one sort link per column. Multi-column sort is
`sort=-score,title` later, if a user asks.

### 4.4 API sketch

```rust
// src/pages/posts/table.rs
use brocanth_table::{Table, Col, Limits, Direction};
use crate::models::post::{Post, PostColumn, PostRow};

pub fn posts(locale: Locale) -> Table<Post, PostRow> {
    Table::new("posts")
        .key(PostColumn::Id)
        .column(
            Col::new("title", t!(locale, "posts.title"))
                .text(|r: &PostRow| &r.title)
                .link(move |r| routes::posts::id::path(locale, r.id))
                .sort(PostColumn::Title)
                .filter_text(PostColumn::Title),
        )
        .column(
            Col::new("status", t!(locale, "posts.status"))
                .cell(|r| html! { <StatusBadge status={r.status} /> })
                .filter_choice(PostColumn::Status, &["draft", "published"])
                .facet(),
        )
        .column(
            Col::new("score", t!(locale, "posts.score"))
                .number(|r| r.score)
                .sort(PostColumn::Score)
                .filter_int(PostColumn::Score)
                .hidden(),
        )
        .search(crate::search::POSTS)          // `q`, through brocanth-search
        .default_sort("created", PostColumn::CreatedAt, Direction::Descending)
        .pin_start("title")
        .per_page(Limits::new(25, 100))
}
```

```rust
// src/pages/posts/index.rs
pub async fn handle(ctx: &mut Ctx) -> Result<impl IntoResponse, Error> {
    let table = table::posts(ctx.locale());
    let state = ctx.table(&table)?;                 // 400 + help: on a refused value
    let rule = policy::list::<Post>(ctx.viewer())?; // the list rule, a Pred
    let loaded = state.load(ctx.db(), rule).await?; // one condition for count and page
    html!(views::posts::Index { table: loaded.view() })
}
```

The types:

| Type | Holds |
|---|---|
| `Table<E, R>` | the declaration: columns, filters (a `Filters<E::Column>` built from the columns), sort, search, limits, defaults. Built once per request or held in a `LazyLock` when no label needs the locale. |
| `Col<E, R>` | id, label, cell (`text`, `number`, `date`, `cell` for any `Element`), link, sort column, filter kind, facet, `hidden`, alignment, width hint. |
| `TableState<E>` | what the request asked for: `Applied` filters, sort, `Params`, `q`, `cols`. It implements `SearchParams` (§6), so `state.with(..)` writes a link. |
| `Loaded<R>` | the rows, the count, the page. Only `TableState::load` makes one (T4). |
| `TableView` | headers, rows, pager, the hidden inputs that carry the rest of the state into a form, selection, facets, the summary line, the empty text, the table's `id`. |
| `HeaderView` | id, label, `aria-sort` value, sort `href` (flips the direction, keeps the rest of the state, resets the page), pinned side, width, alignment. |
| `RowView` | `id` (`{table}-row-{key}`, T22), key, cells as `Element`, selectable flag, `href`. |

`load` takes the rule by value, ANDs the filters into it with
`Applied::within`, and compiles one `Condition`. The row type comes from a
`Source`: an implementation for `brocanth-model` entities, and one for a
plain SQL `FROM` over `brocanth-db`, which is what `brocanth-search` does
today. A load reads the page and the count in one round trip where the
source allows it.

### 4.5 rsx components

```rust
// src/pages/posts/index.rsx
pub fn Index(table: &TableView) -> Element {
    <h1>{t!("posts.title")}</h1>
    <TableFilters table={table} />      // a GET form: the filter fields, `q`, the hidden state
    <TableColumns table={table} />      // a <details> with a GET form of column checkboxes
    <Table table={table} />             // <table> with caption, headers, rows
    <TablePager table={table} />        // brocanth-pagination's links
}
```

Three levels, as the form builder has: `<DataTable table={..}>` draws all
four; each part draws one; `header.attrs()` and `row.attrs()` give the raw
attributes for markup written by hand. The components carry no classes
beyond `data-` hooks, also in an `rsx-tailwind` project (T27). A project
that wants classes draws its own markup from the same `TableView`, as the
admin does (T7).

With `rsx-htmx`, the components add:

- `dp-boost` on sort and page links, with `dp-target` on the table's
  wrapper and `dp-swap="morph"` (T22 keeps row identity).
- After E1 (§9): `dp-get` on the filter form with
  `dp-trigger="input changed delay:250ms"` and `dp-push-url="true"`, so a
  typed filter updates the list and the URL. Before E1 the form submits
  and reloads, which is correct.

### 4.6 Selection and bulk actions (T9)

Selection is the admin's pattern made general: each row's checkbox has
`form="{table}-actions"`, so the table needs no form around it. Selection
is not in the URL: it is a choice about rows on this screen, and a URL
that carries 200 keys is a bug.

"Select all N matching rows" is a second submit in the actions form. It
posts `scope=matching` and the current filter query as one hidden field.
The action handler reads the filters again with the same declaration and
runs the write as `UPDATE .. WHERE <rule> AND <filters>`. A list of keys
runs as `UPDATE .. WHERE id = ANY($1) AND <rule>`, and fewer rows changed
than keys sent is an authorization failure (PLAN.md §9, obligation 2). The
browser's idea of "all" is never trusted.

### 4.7 Visibility, order, pinning, sizing

- **Visibility and order** are `cols=`. The columns menu is a GET form
  with one checkbox per column, in the current order. Reordering is
  "move up" and "move down" submit buttons, which work with no script.
  Drag to reorder is not in scope.
- **Pinning** is CSS: `position: sticky` on the pinned cells, with the
  offset from the declared widths. Pinning is in the declaration, not in
  the URL.
- **Sizing** is a declared width hint and CSS `resize` on the header.
  A width the user drags is not saved: saved views are a later phase
  (T26).

### 4.8 Facets and grouping

- **Facets.** A column with `.facet()` shows the count per value next to
  each choice: "draft (3)". The count query runs under the rule and every
  other filter, without the column's own filter, as TanStack's faceted
  values do. One `GROUP BY` per faceted column. A facet count outside the
  rule would leak the size of rows the viewer cannot see, so the rule is
  not optional here either.
- **Grouping** (a SQL `GROUP BY` with aggregate cells, and a group row
  that expands into the rows below it) is out (T138). A group row has no
  key for the morph (T22), groups break keyset and window paging and the
  one row type of `TableState::load`, and in the admin it needs wire
  version 6. Facet counts and a filter link per value cover "how many per
  value" and the drill-down. A future design must run the `GROUP BY`
  under the rule, as a facet does, and refuse a column the read mask
  hides as a group key or as the input of an aggregate (T129): a count or
  a sum over a hidden column leaks it.

### 4.9 The admin on the table (T7)

The admin builds its list from a runtime `ModelDescriptor`, not from a
column enum. It gets a second constructor of the same `TableView`, as the
form builder's FB12 does for `FormView`:

- `list.rsx` draws `TableView` with the admin's classes. `ListCtx` keeps
  the chrome and the actions and holds a `TableView` for the rest.
- `ListQuery` goes. The admin reads `TableState` through a descriptor
  adapter, so it gains filters (a `ColumnKind` maps to a filter `Kind`).
- Its sort moves from `sort=x&dir=desc` to `sort=-x` (T135). An old URL
  still sorts, for good, with no 308: the reader takes both forms, and a
  redirect would add an open-redirect surface and resend a POST.
- A `ModelAdmin` that declares a field mask hides those columns (T23).

### 4.10 Security

- **The rule is an argument of `load`** (T4). There is no `Table::rows(vec)`
  and no `Loaded::from`. The obvious mistake, "load the rows, then filter
  them in the template", has no API to call. Rejected: an in-memory mode
  for small lists. It is the API through which a paginator lies (PLAN.md
  §9), and a template loop serves a static list.
- **Filters narrow, never widen.** They are `Pred`s ANDed with the rule
  (`brocanth-filters`, "ANDed, never alone").
- **Sort and filter only declared columns.** A name that is not declared
  names no column.
- **`cols=` is presentation.** A column the viewer's field mask hides is
  removed from the declaration for that request (T23). `cols=` that names
  it is ignored, not refused: a 400 would tell a prober the column exists.
- **Facets and counts** run under the rule (§4.8).
- **Bulk writes** re-run the rule (§4.6) and carry the CSRF header through
  dp-mutate or the form field.
- **Sizes are bounded:** `Limits` caps `per_page`, `MAX_VALUES` caps a
  filter's values, and `q` has `MAX_TERM`.

### 4.11 Accessibility

- A real `<table>` with a `<caption>` (visually hidden when the page has
  a heading that says the same), `<th scope="col">`, and `aria-sort` on
  the sorted header only.
- A sort control is a link, because it changes the URL. Its text names
  the column; the arrow is `aria-hidden`.
- Every checkbox has a label that names the row ("Select 'Hello world'").
  The select-all box sits in the header with its own label.
- After a swap, a `role="status"` line says "Showing 21–40 of 312". The
  morph keeps focus on the link the user activated (M5, T22).
- The filter form has a `<label>` per field and a submit button, which
  stays visible: a live filter is an addition, not the only way.
- The columns menu is a `<details>` with a `<fieldset>` and `<legend>`.

### 4.12 i18n

- Labels, the summary line and the empty text come from the catalog. The
  summary uses a plural.
- Number and date cells format through `humanize` when the project has it,
  in the request's locale.
- Sort, page and filter links are built from the localized route helper
  (`routes::posts::with(locale, ..)`, §6), so they keep the segment (U3).
- Query keys are never translated, as segments are not (U14).
- Text sort uses the database collation. A per-locale `COLLATE` is a
  later option, not in the phases.

### 4.13 Tests

`brocanth-table`'s own tests, Postgres in its own schema:

- A filter, a sort and a page give the expected rows and count; the rule
  removes a row the filters would show.
- Each sort link flips its direction, keeps the filters and resets the
  page. A page link keeps the sort.
- A facet count ignores its own filter and keeps the rule.
- A masked column is absent from the view, and `cols=` cannot bring it
  back.
- "All matching" changes only the rows under the rule.

A generated project's test, with `brocanth-test`:

```rust
#[test]
fn a_sorted_filtered_list_keeps_its_state_in_every_link() {
    let client = app::test_client();
    let page = client.get("/en/posts?status=published&sort=-score").send();
    page.assert_ok();
    let html = page.html();
    let header = html.within("th", "aria-sort", "descending");
    assert!(header.text().contains("Score"));
    html.assert_link_to("/en/posts?status=published&sort=-score&page=2");
    let filtered = brocanth_test::Form::from_page(&html, "/en/posts", "posts-filters")
        .select("status", "draft")
        .submit();
    assert!(client.send(filtered).html().text().contains("draft (3)"));
}
```

## 5. Query

### 5.1 The idea

TanStack Query names each piece of server data with a key, caches it,
marks it stale after a stale time, removes it after a cache time,
refetches it on window focus, on reconnect and on an interval, shares one
request between callers (dedup), and lets a mutation invalidate keys or
update the cache before the server answers (optimistic).

### 5.2 Server-side

The piece of data is a region of HTML: an element with an `id`, a URL
that renders it, and a set of keys.

| TanStack | brocanth |
|---|---|
| query key | `dp-key="posts posts:42"`, cache tag strings (T10) |
| query function | the region's `dp-get` URL: the page with `dp-select="#id"`, or a route that renders the region alone |
| cache time | the route cache's TTL and tags on the server (C1–C4) |
| stale time | `dp-stale="30s"`: the age after which a focus or reconnect refetches |
| refetch on focus, reconnect, interval | `dp-refetch="focus reconnect every:60s"` |
| dedup | in the browser, one in-flight GET per URL (E8); on the server, single flight per key (C4) |
| `invalidateQueries` | `DP-Invalidate: posts:42` on a dp-mutate response (T12) |
| `setQueryData` | an `Oob` fragment in the mutation's response (T13) |
| optimistic update | none: `dp-optimistic` is dropped (T137); dp-mutate's pending state and events |
| `isFetching` | `aria-busy="true"` on the region, and dp-swap's `dp-request` class on `dp-indicator` |
| `placeholderData: keepPrevious` | the default: the old HTML stays until the new HTML swaps |

**Decision T10: a key is a cache tag string.** `brocanth_cache::Tag`
already names data as `posts` and `posts:42`, and `TagInvalidator` turns a
model write into those names. The page uses the same names, so one word
means one thing on both sides. `dp::Key` is a newtype in the middleware
with the same grammar (no space, no comma); `brocanth-cache` gives
`From<Tag> for dp::Key`, so the middleware still depends on nothing.

**Decision T11: refetch is a dp-swap request fired by an event.** The
region carries `dp-get` and `dp-trigger="dp:refetch"`. `dpquery.js` fires
`dp:refetch` on the element when the region is stale and the window
gains focus, when the browser goes online, on each interval tick while
the page is visible, and when an invalidation names one of its keys.
dp-swap already accepts any event name as a trigger, so the swap, the
`dp-select`, the settle and the morph are dp-swap's own. The region is
rendered with the page, so it needs no `load` trigger: HTML first.

A region that is not in the viewport when its key is invalidated is
marked stale, not fetched. It refetches when it scrolls into view.

### 5.3 API sketch

```rust
// Rust: a region's attributes, spread in rsx.
use brocanth_middleware::dp::{Region, Refetch};

let inbox = Region::new("inbox", routes::inbox::path(locale))
                                            // the page itself, cut to `#inbox > *` (T38)
    .keys([Tag::table("messages"), Tag::row("users", viewer.id)])
    .stale(Duration::from_secs(30))
    .refetch(Refetch::FOCUS | Refetch::RECONNECT)
    .every(Duration::from_secs(60))         // refused below 5 s, with a help: line
    .morph();
```

```rust
// rsx
<section { ...inbox.attrs() } aria-labelledby="inbox-title">
    <h2 id="inbox-title">{t!("inbox.title")}</h2>
    for message in &messages { <MessageRow message={message} /> }
</section>
```

That writes:

```html
<section id="inbox" dp-get="/en/inbox" dp-select="#inbox > *" dp-trigger="dp:refetch"
         dp-target="this" dp-swap="morph" dp-key="messages users:7" dp-stale="30s"
         dp-refetch="focus reconnect every:60s" aria-labelledby="inbox-title">
```

A mutation:

```rust
pub async fn handle_post(ctx: &mut Ctx) -> Result<impl IntoResponse, Error> {
    let read = ctx.form::<MarkRead>()?;
    let verified = policy::verify::<Message>(ctx.viewer(), read.id)?;
    message::mark_read(ctx.db(), verified).await?;     // consumes the witness
    // Awaits the server-side tag invalidation, then returns the directive (T12).
    let directive = brocanth_cache::dp::invalidate(ctx.cache(), [Tag::row("messages", read.id)?]).await?;
    Ok(Response::empty(204).with_directive(directive))
}
```

`Directive::invalidate(key)` is the plain form, for a project with no
route cache. `dp::invalidate` exists because `TagInvalidator` spawns its
work and "lands just after the write" (`docs/cache.md` §4): a browser that
refetches at once could read the old stored page. Awaiting in the helper
puts both halves in one call, so they cannot drift.

**Decision T13: the order of preference.** (1) The response carries the
changed regions as `Oob` fragments, `Oob::morph` where the region holds
state: zero extra requests. (2) The response names keys: one GET per
visible region that holds them. (3) `Directive::Refresh`. A handler that
knows which regions it changed uses (1); a handler that cannot know what
the page shows uses (2).

**Rejected: invalidation derived from model writes inside the request.**
A per-request `ChangeSink` could collect each `RowChange` and write
`DP-Invalidate` with no code in the handler. But `ChangeSink`s are
process-wide today (`TagInvalidator`, the broker), a request-scoped one
needs the request in the write path, and a write outside the published
methods would miss it in silence. Explicit keys first; derived keys when a
user asks and the write path has a request context.

### 5.4 What `dpquery.js` does

One file in `crates/brocanth-middleware/assets/`, `dp::QUERY` in Rust,
appended to `public/dpswap.min.js` by `rsx-htmx` as dp-morph is, inlined
by the admin after dp-morph. Target size: under 4 KB minified.

- **Triggers (E2).** Focus (`visibilitychange` to visible) refetches each
  visible region older than its `dp-stale`. `online` does the same.
  `every:N` ticks only while the page is visible; it pauses in a hidden
  tab, as TanStack's `refetchIntervalInBackground: false` does.
- **Invalidation (E3).** dp-mutate reads `DP-Invalidate` and fires
  `dp:invalidate` on the document with the keys. dpquery refetches each
  visible region that holds one, marks the rest stale, and clears
  dp-swap's prefetch map (E7). It posts the keys to a `BroadcastChannel`,
  so the user's other tabs on this origin do the same.
- **Pending (E6).** `aria-busy="true"` on the target between
  `dp:beforeRequest` and `dp:afterRequest`, for every dp-swap request, not
  only refetches.
- **Dedup (E8).** It wraps `dpswap.config.fetch`: two GETs of one URL in
  flight share one response (cloned). A refetch sends
  `cache: "no-cache"`, so the browser revalidates with the ETag that
  conditional GET writes, and an unchanged region costs a 304.
- **Unchanged content.** When the new HTML equals the last HTML for the
  region, the swap is cancelled in `dp:beforeSwap` (dp-swap honours the
  cancel). No DOM work and no announcement.
- **Focus guard (T14).** A refetch of a region that holds the focused
  element or a field whose value differs from its default waits until
  focus leaves the region. dp-morph already keeps typed values (M5); the
  guard also keeps the caret and the selection still while the user types.
- **Last wins (E5, interim).** Each request to a target gets a number. In
  `dp:beforeSwap`, a response older than the newest started request for
  the same target is cancelled. The bytes still arrive; E5 in dp-swap
  aborts them.

### 5.5 Optimistic updates (dropped, T137)

The owner dropped this on 2026-12-30 (§16 Q6, T137). The design below
stays as a record. dp-mutate already shows a pending state; a guess
shows a write the server can refuse; and the design breaks: the real
answer swaps into a detached element after an `outerHTML` guess, a
network error or a timeout reverts nothing, and a redirect to sign-in
arrives as a 200 and swaps in. An application that wants a guess listens
to `dp:beforeRequest`, `dp:responseError` and `dp:sendError`.

TanStack writes the expected result into the cache and rolls back on
error. Here the server renders the expected result ahead of time:

```html
<button dp-post="/posts/7/like" dp-target="this" dp-swap="outerHTML"
        dp-optimistic="#like-7-next">Like (12)</button>
<template id="like-7-next"><button disabled>Liked (13)</button></template>
```

dp-mutate swaps the template in when the request starts, and puts the
original back when the answer is not 2xx or 422. The server's answer
replaces the guess either way. Scope: toggles and counters whose next
state the server can render with the current one. It was phase 7.

### 5.6 Push: realtime to regions

`<html dp-live="/realtime/events">` makes dpquery open one `EventSource`
with the topics of the keys on the page (`posts:42` is topic `posts/42`).
An event invalidates its key. The realtime gate authorises each topic as
today, and the refetch goes through the page's handler and its policy, so
the event carries no data. Phase 6.

### 5.7 Security

- A refetch is a GET. A GET never writes, so an interval or a focus event
  cannot repeat a write. Mutations stay with dp-mutate, which sends the
  CSRF header (`Csrf` reads it).
- A key is a name, not authority. A region refetches through its handler,
  under its policy. `DP-Invalidate` names only rows the user's own write
  touched.
- `every:` below 5 s is refused by `Region` with a `help:` line, and
  dpquery clamps a hand-written value to 5 s. A busy route still needs the
  `middleware-rate-limit` module; polling counts against it like any GET.
- A region with personal data sits on a page with a session, which the
  route cache does not store unless `allow_authenticated()` (C1 table).
  Keys do not change that.
- `BroadcastChannel` is same-origin. It carries key names only.

### 5.8 Accessibility

- A background refetch announces nothing, moves no focus and does not
  scroll (T14, and dp-swap's `scroll` stays unset).
- A refetch the user asked for (a "Refresh" button) announces through the
  region's own `role="status"` line, when it has one.
- `aria-busy` is set and cleared on every request (E6).
- A pending indicator waits before it shows: `.dp-request .spinner
  { transition-delay: 150ms }` in the shipped CSS, so a fast answer does
  not flash.

### 5.9 i18n

Nothing new. A region's URL comes from a localized helper, so it keeps
its segment; the route cache keys on `ClientUri` (U10, U19).

### 5.10 Tests

Server half, with `brocanth-test`: `Directive::invalidate` writes
`DP-Invalidate`; `dp::invalidate` removes the stored page before it
returns (a GET right after is a `brocanth-cache: miss`); `Region::every`
refuses 1 s; `Region::attrs` writes the attributes above.

Client half, in Chrome (M8, M12), `tests/query.rs` with
`tests/query/query.test.js` beside `morph.test.js`, using the same
`chrome.rs`:

- A stale region refetches on `visibilitychange`; a fresh one does not.
- `every:` ticks while visible and stops while hidden.
- A dp-mutate response with `DP-Invalidate` refetches the region with the
  key, and only that one; an off-screen region refetches when revealed.
- Two regions with one URL make one request.
- A region with the focused field does not swap until blur.
- The older of two answers does not swap (E5).
- Equal HTML does not swap.

## 6. Router: typed search params

### 6.1 The idea, and the overlap (T18)

TanStack Router gives typed routes, typed and validated search params,
loaders with caching, pending states and preloading on intent.

| Feature | brocanth | State |
|---|---|---|
| typed routes | `pages!` and `routes!` helpers; a missing parameter or locale is a compile error (U3) | done |
| loaders | the handler | done |
| loader cache | route cache, fragment cache, single flight | done |
| pending state | `dp-indicator`; `aria-busy` (E6) | E6 is new |
| preload on intent | `dp-prefetch` (`hover`, `tap`, `viewport`, `load`), dp-swap's boost prefetch | done; E7 adds an age |
| typed search params | `ctx.query_as::<T>()` reads | **the gap: writing, typed links, cache keys** |

**Decision T18: no new router.** The file tree is the route table, and
the helpers are typed. What is missing is the other half of a URL.

### 6.2 API sketch (T16)

```rust
// src/pages/posts/index.rs
#[derive(zod::Entry, brocanth_input::SearchParams, Clone, Default, PartialEq)]
pub struct PostsParams {
    #[text(max = 64)]
    pub tag: Option<String>,
    #[int(min = 1, max = 10_000)]
    pub page: Option<u64>,
}

pub type SearchParams = PostsParams;

pub fn handle(ctx: &mut Ctx) -> Result<impl IntoResponse, Error> {
    let params: PostsParams = ctx.search_params()?;   // a fault is a 400 (T17)
    ..
}
```

```rust
// any page: a typed link
routes::posts::with(locale, &PostsParams { tag: Some("rust".into()), ..Default::default() })
// "/fr/posts?tag=rust"

// the next page, every other param kept
let next = PostsParams { page: Some(2), ..params.clone() };
routes::posts::with(locale, &next)
```

What each piece is:

- **`brocanth::routing::SearchParams`**, a core trait beside
  `LocaleSegment` (U5): `fn write(&self, out: &mut String)` and
  `fn keys() -> &'static [&'static str]`. The core depends on nothing, so
  the generated helpers can name it.
- **`#[derive(SearchParams)]`**, in a new `brocanth-input-macros` crate
  re-exported by `brocanth-input`, as `brocanth-policy-macros` serves
  `brocanth-policy`. It writes the trait for the struct: each field's
  value through `zod::Give`, a field equal to its `Default` left out, keys
  in declaration order, percent-encoded. Reading stays `zod::Entry`, so
  one set of rules covers both directions.
- **`ctx.search_params::<T>()`**, in `brocanth-input`'s context items:
  `query_as` with T17's answer.
- **`pages!`** reads `pub type SearchParams = ..;` in a page file, as it
  reads `LOCALIZED` (U2), and emits `with(.., params: &that::SearchParams)`
  beside `path(..)`. `path` keeps its signature, so nothing breaks. A link
  to the posts page with another page's params struct is a type error.
- **`routes!`** gets `get "/posts" => h, search: PostsParams;`.
- **`pages!` also emits `SEARCH_KEYS`** per route, so a `RouteRule` can
  name exactly the keys a page reads: `.query_params(SEARCH_KEYS)`. The
  cache doc already asks for this ("name the parameters a page reads, so
  a random one cannot fill the cache").

`TableState` implements `SearchParams` by hand, because its keys come
from a declaration at run time. Its `keys()` is the declaration's.

Naming: "search params", the browser's `URLSearchParams`, not "search".
`search` is the full-text module, and an LLM that reads `search` in two
senses writes the wrong one.

### 6.3 Faults (T17)

A value that breaks its rule answers 400 with the field and a `help:`
line that links to the same page without that key. Reasons: the filters
already refuse (a silent default "answers a different question", its
README); a crawler that finds a broken link gets a status that says so;
and one rule is simpler than a per-field `catch`. An unknown key is
ignored, because campaign parameters and `fbclid` arrive on any URL.
There is no redirect to a canonical URL: the links the helpers write are
already canonical, and `meta` can write `<link rel="canonical">` from
`params.write`. §16 asks the owner to confirm the 400.

### 6.4 Security, accessibility, i18n

- Every field has a bound through its zod rule, so a query string cannot
  make an unbounded allocation or an unbounded `IN`.
- The URL is state the user can edit. Search params never carry
  authority; the handler's policy decides what the values may show.
- State in the URL makes the back button, a bookmark and a shared link
  work, which a client store does not give.
- `with(locale, ..)` keeps the segment. Keys are not translated (U14).

### 6.5 Tests

trybuild: a link with the wrong params type does not compile. Unit: a
default is left out; keys keep declaration order; a value with `&`, `=`
and non-ASCII text round-trips. Generated project: a page with a
`SearchParams` alias gets `with`; a refused value is 400 with `help:`;
under `i18n-routing`, `with(locale, ..)` keeps the segment (golden).

## 7. Virtual

### 7.1 The idea

TanStack Virtual renders only the rows in the viewport, with spacers for
the rest, so a list of 100 000 rows costs the DOM of 30.

### 7.2 Three tiers (T19)

| Tier | When | How | Script |
|---|---|---|---|
| Pages | the default, any size | `TablePager`, offset or keyset | none |
| Load more | a feed, a log, a timeline | a keyset page; the last row is a sentinel with `dp-get="?after=.."`, `dp-trigger="revealed"`, `dp-swap="outerHTML"`; it is also a plain "Next" link | dp-swap only |
| Window | a large list where the user wants the scrollbar to mean the whole count | `dpwindow.js` keeps about three windows of rows in the DOM, with a spacer row above and below sized from the count | `dpwindow.js` |

The first two tiers set `content-visibility: auto` and
`contain-intrinsic-size` on rows, so the browser skips layout for rows
off screen. That alone makes a few thousand rows cheap, with no script.

"Load more" grows the DOM without limit. That is accepted: it is the tier
for a feed, where a user reads a few hundred rows. Past that, the window.

### 7.3 The window (T20)

```rust
Table::new("events")
    .window(Window::rows(50).row_height(Px(36)).max_offset(50_000))
```

- The first render draws rows 0–49 and two spacer rows, with
  `aria-rowcount` set to the count and `aria-rowindex` on each row.
- On scroll, `dpwindow.js` computes the first visible index from
  `scrollTop / row_height`, and fetches `?window=1200` when that window is
  not in the DOM. The server renders 50 rows by offset under the same
  condition, the same filters and the same sort. A window far from the
  viewport is removed, and its height goes back into a spacer.
- Fixed row height, declared by the server, because a measured height
  needs a render first and a server cannot measure. A cell that would wrap
  is cut with an ellipsis and shows the full text in its `title` and on
  the detail page.
- Offset, not keyset, because a scrollbar jumps. `max_offset` caps the
  depth; a deeper window answers with a line that asks the user to filter.
  Deep offsets are slow in Postgres, and the cap is what bounds a query.
- The count is read once, at first render. A window does not count again.
  A refetch of the region (§5) corrects a count that drifted.

### 7.4 Accessibility

A window breaks find-in-page and reading the whole list with a screen
reader. That is why it is the third tier and not the default.
`aria-rowcount` and `aria-rowindex` tell assistive technology where a row
sits. The window keeps the focused row in the DOM even when it scrolls
far away. The pager stays below the list as a link, so the same rows are
reachable with no script and by page.

### 7.5 Tests

Server: `?window=1200` renders rows 1201–1250 under the rule; past
`max_offset` is the refusal line; `aria-rowindex` is right. Chrome: a
scroll to the middle fetches one window and removes a far one; the total
height stays equal to `count * row_height`; a focused row survives a long
scroll.

## 8. Form (T21)

TanStack Form gives typed fields, sync and async validation per field,
field arrays and listeners between fields. `docs/form-builder.md` covers
the same ground on the server: one zod struct (FB2), a view (FB4), dotted
names (FB6), repeated rows with add and remove buttons (FB8), the 422 that
keeps what the user typed (FB5), and `dp-post` with a morph (FB15).

**Decision T21: Form is the form builder.** A second form layer would
mean two views, two error formats and two answers to FB12. This design
adds two items to the form-builder phases, both after its phase 3:

- **F1, a field check on blur.** `<Field check>` adds
  `dp-post` with `dp-trigger="change"` and `DP-Check: email` to the
  field's own form. `ctx.form::<T>()` returns `Submitted::Checked(view)`
  for such a request: the faults of that field only, never a write. The
  generated helper answers it with the field re-rendered as
  `Oob::morph`. It is a POST, so it carries the CSRF header. A check that
  reveals a fact ("this email is taken") is an enumeration oracle that is
  cheaper than a signup, so F1 on such a field needs the rate limit, and
  the generated signup does not use F1 on its email.
- **F2, dependent fields.** A field with `dp-depends` re-posts the form
  on change and gets `Submitted::Changed(view)` (FB7's variant), and the
  form morphs in place. Example: a country select that changes the
  region choices. No client-side listener.

Field arrays are FB8. Async validation is F1. Nothing else in TanStack
Form needs the client.

## 9. dp-swap extensions

| # | Extension | Where | Cost | Phase |
|---|---|---|---|---|
| E1 | `dp-get` on a `<form>` sends its fields as the query; with `dp-push-url="true"` the built URL is pushed | vendored dp-swap: `st()` in the request spec | ~20 lines in dp-swap | 2 |
| E2 | refetch triggers: focus, reconnect, `every:N`, invalidation, reveal of a stale region | `dpquery.js` (ours), fires `dp:refetch` | one file; a CSP hash | 2 |
| E3 | `DP-Invalidate` read by dp-mutate, `dp:invalidate` event, `Directive::invalidate`, `dp::invalidate` | `dpmutate.js`, `dp.rs` (ours) | small | 2 |
| E4 | `dp:oobSwap`, cancelable, on each out-of-band target, so dp-morph merges `dp-swap-oob="morph"` in a GET response too | vendored dp-swap: `applyOutOfBand` in `src/swap.ts` (M10's text) | M10's cost | 2 |
| E5 | the last request to a target wins: dp-swap aborts the older request to the same target | vendored dp-swap: one `AbortController` per target in `perform` | ~15 lines; interim in `dpquery.js` until the release | 2 |
| E6 | `aria-busy` on the target during a request | `dpquery.js` (ours) | trivial | 2 |
| E7 | a prefetch entry has an age (`config.prefetchTtl`, default 30 s), and dpquery clears the map on invalidation | vendored dp-swap: the prefetch map; `dpquery.js` calls its `clear` | ~10 lines | 2 |
| E8 | one in-flight GET per URL; `no-cache` on a refetch | `dpquery.js`, wraps `config.fetch` | small | 2 |
| E9 | ~~`dp-optimistic`~~ dropped (T137) | none | none | none |
| E10 | the window | `brocanth-table/assets/dpwindow.js` (ours) | ~250 lines | 5 |
| E11 | `dp-live`, realtime topics to invalidations | `dpquery.js` (ours) | ~40 lines | 6 |

**Decision T15: the vendored changes go out together.** E1, E4, E5 and E7
are one dp-swap release. Each vendored change costs the same fixed amount:
a commit to the dp-swap project, three vendored copies (the CLI, the
admin, `examples/nested-cards`), the `rsx-htmx` revision with its
`Upgrade` line, and a golden for every shape with `rsx-htmx`. Four changes
for one fixed cost, not four. M10 deferred E4 because it was alone; it is
not alone now.

E1 belongs in dp-swap and not in our script. The alternative, a submit
listener that calls `dpswap.perform` with a hand-built request spec,
depends on the shape of an internal object, and breaks when dp-swap
changes it.

Our scripts follow M1: each is a file in this repository, tested here,
guarded against a second copy on the page, and without `</script>`, so
the admin can inline it. Each one inlined is a hash in `Csp::dp_scripts`
and a `security-headers` revision.

## 10. How it reaches a generated project

| Module | Manifest | Writes |
|---|---|---|
| `table` (new) | category Renderer; needs `policy`, `filters`, `pagination`; adapts to `rsx` (components), `rsx-htmx` (live filter, `dpwindow.js` in `public/`), `search` (`q`), `i18n` (catalog keys), `humanize` (cells), `admin` (nothing; the admin depends on the crate) | `ctx.table(&decl)` in `PagesItems`; the AGENTS section; `src/pages/parts/table.rsx` when the project wants to own the markup (eject, as the admin does) |
| `rsx-htmx` (revision) | unchanged | `public/dpswap.min.js` with dp-query appended, after dp-morph |
| `input` (revision) | unchanged | `ctx.search_params::<T>()` |
| `rsx` (revision) | unchanged | the `pages!` line is the same; the helper gains `with` where a page declares `SearchParams` |
| `forms` | FB18 | F1 and F2 |

~~The `table` module writes no example page.~~ It writes `/tables/posts`
over the policy module's `Post` (T29), and needs `policy` and `rsx`
(T30). §18 has what phase 1 built.

## 11. Security, collected

- Lists: the rule is an argument of `load` (T4); filters, search and facets
  are ANDed with it; counts run under it.
- Bulk writes re-run the rule in the write's own `WHERE` (T9).
- Hidden columns follow the field mask, not `cols=` (T23).
- Every mutation goes through dp-mutate or a form, with CSRF. A refetch is
  a GET and never writes.
- Every size has a bound: `per_page`, filter values, `q`, search param
  rules, `every:` ≥ 5 s, `max_offset`.
- The route cache keys on declared search keys only (`SEARCH_KEYS`), so a
  random key cannot fill it.
- Nothing serialises a row to the browser except as rendered HTML. There
  is no endpoint that returns all the fields of a row "for the client to
  pick from".

## 12. Testing, collected

| What | Tool | Where |
|---|---|---|
| table load, rule, filters, sort, facets, mask, bulk scope | Postgres, own schema | `brocanth-table` |
| links keep state; `aria-sort`; the filter form | `brocanth-test` HTML reader and `Form` | `brocanth-table`; the generated `table` test |
| `Directive::invalidate`, `dp::invalidate`, `Region` | unit and `brocanth-test` | `brocanth-middleware` |
| refetch, invalidation, dedup, focus guard, last wins | Chrome (M8, M12) | `brocanth-middleware/tests/query.rs` |
| E1, E4, E5, E7 | dp-swap's own tests; then Chrome here | dp-swap; `tests/query.rs` |
| search params round trip, wrong type | unit, trybuild | `brocanth-input`, `brocanth-pages` |
| the window | `brocanth-test` for the server half; Chrome for scrolling | `brocanth-table` |
| admin list on `TableView` | the admin's tests, unchanged, plus filters | `brocanth-admin` |

The Chrome tests skip, and say so, on a machine without Chrome (M8).

## 13. Guidance for an LLM author

The `table` AGENTS section, and the additions to the `rsx-htmx` and
`input` sections, say:

- A list of rows from the database is a `Table`. Declare it once, read
  the state with `ctx.table(&decl)?`, load with `state.load(db, rule)`.
  Never load rows and filter or sort them in Rust or in a template.
- Pass the policy's list rule to `load`. There is no other way in; if you
  look for one, you are writing the bug PLAN.md §9 describes.
- Build every link to a list with `state.with(..)` or
  `routes::x::with(locale, &params)`. Never format a query string by hand.
- A region that must stay fresh gets `Region::new(..)`. A write that
  changes it answers with `Oob` when it can, `dp::invalidate` when it
  cannot know the page. Never poll faster than 5 s.
- Do not add a JSON endpoint for a page's own data. Render HTML.
- Do not add client-side state for a list's sort, filter or page. It is
  in the URL.
- A search param that fails its rule is a 400. Do not catch it and use a
  default.
- A long list is pages first. Ask the person before you use a window
  (`docs/llm-authoring.md`, "Decisions that belong to the person").
- Test a list with `brocanth-test`: read `aria-sort`, follow a sort link,
  submit the filter form. Assert on rows and links, not on classes.

## 14. Options rejected

| Option | Why not |
|---|---|
| Ship TanStack's JavaScript (its core or a framework adapter) | It wants the data in the browser: a JSON API per list, the rows serialised whole, the filters run on the client. That breaks T2, T3 and T4, adds a build step that `brocanth create` avoids (vendor README), and a script the CSP must allow. |
| A client-side state store | The URL and the DOM are the state. A store duplicates them and goes out of step with the back button. |
| JSON APIs and client rendering | Two renderers for one page, a second place to apply the policy, and a page that does not work with no script. `resource` already serves JSON for programs; a page is HTML. |
| Upstream htmx | The owner's direction: dp-swap is our layer, and every attribute here extends it. |
| A `tanstack` crate or module | T1. |
| An in-memory table | T4: the paginator that lies. |
| Multi-column sort now | T8. |
| Selection in the URL | T9: a URL with 200 keys, and a shared link that selects rows for someone else. |
| Model writes that invalidate the browser by themselves | §5.3: process-wide sinks, and a silent miss for a write outside the published methods. |
| A WebSocket per region | `realtime-sse` exists and carries topics; E11 reuses it. |
| A `catch` per search param | T17: one rule, and a status that says what happened. |
| Measured row heights in the window | The server cannot measure; a first render to measure is the client renderer this design avoids. |

## 15. Risks

- **The invalidation race.** A refetch can reach the route cache before a
  spawned tag invalidation lands. T12 awaits it in `dp::invalidate`; a
  handler that writes `Directive::invalidate` by hand with a route cache
  still races. The AGENTS text names the helper only.
- **URL length.** Many filters and a long `cols=` can pass 2 KB. `cols` is
  left out when it equals the default, and the filters are bounded; a page
  that still grows past it needs a saved view (§16).
- **`count(*)` on large tables.** Each page counts. A table can declare
  `.estimate_count()` to read `pg_class.reltuples` when no filter is set;
  the summary then says "about".
- **Row identity.** A morph after a re-sort matches rows by `id` (T22). A
  hand-written row without the id is matched by position, and a checkbox
  state moves to the wrong row. `row.attrs()` always writes the id.
- **Table parts out of band.** The wrapped `Oob` forms put markup in a
  `<div>`, and the parser drops a `<tr>` there (`dp.rs`). Row updates use
  `Oob::replace` or `Oob::morph` on the `<tr id>` itself, or replace the
  `<tbody>`. The Chrome tests cover a `<tr>` out of band.
- **The dp-swap release.** T15 bundles four changes into one release.
  If the dp-swap project does not take them, E1 falls back to a plain GET
  form (today's behaviour), E5 to the interim, E4 and E7 stay open.
- **Script count.** dp-swap, dp-mutate, dp-morph, dp-query, and on a table
  page dp-window. Each is small and inert without its attributes, but each
  is a CSP hash and a file to keep. dp-query is the last general one this
  design adds.
- **Background refetch and attention.** A region that changes under the
  user is a distraction and an accessibility problem. T14 and §5.8 bound
  it; the default for a region is no interval.

## 16. Questions for the owner

1. ~~**Names.**~~ Answered 2026-12-28: T1 stands, with no group label
   (T25).
2. ~~**Saved views.**~~ Answered 2026-12-28: the URL only for now; a saved
   view per user is a later phase (T26).
3. ~~**The admin's sort URL.**~~ Answered 2026-12-30: the admin writes
   `sort=-x`, reads the old `sort=x&dir=desc` with no end date, and adds
   no 308 (T135).
4. ~~**Faulty search params.**~~ Answered 2026-12-30: the 400 with its
   `help:` line stays (T17, T47); the admin keeps its drop (T56, T136).
5. ~~**The dp-swap release.**~~ Answered 2026-12-28: approved, for phase 2
   (T28).
6. ~~**Optimistic updates.**~~ Answered 2026-12-30: dropped, and phase 7
   with it (T137).
7. ~~**Grouping.**~~ Answered 2026-12-30: out, until a user needs it; a
   future design runs under the rule and refuses masked columns (T138).
8. ~~**Default looks.**~~ Answered 2026-12-28: plain semantic markup with
   attributes, headless as FB4, and no Tailwind classes even with
   `rsx-tailwind` (T27).

No question stays open.

## 17. Phases

Each phase merges on its own and leaves `main` green. The gates for every
phase: `cargo fmt --check` on the files touched, `mise run lint`,
`cargo nextest run -p <crates touched>` and their doctests. A phase that
changes the generator also runs `mise run scaffold`, re-blesses the
goldens it changes and reads the diff, and runs the generated shapes it
touches plus the golden shapes (the scoped run). A phase that changes a
script runs its Chrome tests. A phase that changes what the admin serves
runs `mise run standalone` before the merge.

| # | Ships | Tests | Extra gates |
|---|---|---|---|
| 1 | `brocanth-table`: `Table`, `Col`, `TableState` (filters, pagination, `q`, `cols`), `load` with the rule, `Source` for model entities and plain SQL, `TableView`, the rsx components, selection and "all matching", the field mask. The `table` module: `ctx.table`, the AGENTS section, `docs/modules/table.md`. No script: sort and page links are `dp-boost`; the filter form is a plain GET. | §4.13: Postgres in its own schema; `brocanth-test` on links, `aria-sort`, the filter form; the bulk scope under the rule; a masked column. | Goldens for `table` with `rsx`, with `rsx-htmx`, with `i18n-routing`; the scoped generated run of those shapes. |
| 2 | Query on dp-swap: the dp-swap release (E1, E4, E5, E7) vendored in three places; `dpquery.js` (E2, E3, E6, E8, the focus guard, equal-HTML skip); `dp::Key`, `Region`, `Directive::invalidate`, `dp::invalidate`; `From<Tag>`; dp-mutate reads `DP-Invalidate`; the table's live filter form; the admin inlines dp-query. | §5.10 server and Chrome cases; the table filters live in Chrome; the morph tests, unchanged, pass. | dp-swap's own CI; `rsx-htmx` revision with its `Upgrade` line; goldens of every shape with `rsx-htmx`; admin goldens; `security-headers` revision for the new hash; `mise run standalone`. |
| 3 | Search params: the core trait, `brocanth-input-macros` with the derive, `ctx.search_params`, the `with` helper and `SEARCH_KEYS` from `pages!` and `routes!`, `TableState` as a `SearchParams`. | §6.5: trybuild, round trips, a 400 with `help:`, a localized `with`. | `input` and `rsx` revisions; goldens with `i18n-routing`; the scoped run. |
| 4 | The admin on `TableView`: `list.rsx` draws the view, `ListQuery` goes, admin filters from `ColumnKind`, the sort URL move (T135, after the phase). | The admin's tests pass; new: a filter, a facet, an old sort URL still sorts. | Admin goldens; `mise run standalone`. |
| 5 | Virtual: `content-visibility` on rows; "load more" (`<TableMore>`, keyset); `Window` and `dpwindow.js`. | §7.5. | Chrome; goldens for `table` with `rsx-htmx`. |
| 6 | Push: `dp-live` (E11), the `BroadcastChannel` for other tabs, facet counts if not in phase 1. | Chrome: a realtime event refetches its region; a second tab refetches on the first tab's write. Server: a topic the gate refuses is never subscribed. | `realtime-sse` goldens with `rsx-htmx`. |
| 7 | Dropped (T137): no `dp-optimistic` (E9). | none | none |

Form has no phase here: F1 and F2 go into `docs/form-builder.md` as items
after its phase 3, and ship with that work.

Phases 1 and 3 can run in parallel: phase 1 builds links with
`Links`, and phase 3 moves them to `with`. Phase 4 needs 1. Phase 5 needs
1 and, for the window's fetches, 2. Phase 6 needs 2.

## 18. Phase 1, as built (2026-12-28)

`crates/brocanth-table` and the `table` module (`docs/modules/table.md`).

```rust
let posts = Table::new("posts", "Posts")
    .key(|row: &PostRow| row.id)
    .column(Col::new("body", "Post").text(|r: &PostRow| r.body.clone()).sort(PostColumn::Body))
    .column(
        Col::new("status", "Status")
            .text(|r: &PostRow| r.status.clone())
            .filter_choice(PostColumn::Status, &["draft", "published"]),
    )
    .default_sort("id", PostColumn::Id, Direction::Descending);
let state = ctx.table(&posts)?;                                   // 400 + help:
let loaded = state.load(ctx.db(), PostPolicy.list(&who)).await?; // one WHERE
html!(ctx, views::Index { table: &loaded.view() })               // <DataTable table={table} />
```

What is in it:

- `Table`, `Col` (text, number, an rsx cell, a link, a sort, a filter,
  hidden), `Labels`, `Table::mask` (T23), `Table::action`.
- `TableState`: the filters, `sort`, `page`, `per_page`, `q`, `cols`;
  `href`, `sort_href`, `page_href`, `cols_href`, `filter_query`, and
  `statements` for a test.
- `TableState::load` (feature `postgres`): the count, then the page, one
  `WHERE`, the key last in the `ORDER BY`. `Loaded::view` is the only way to
  a `TableView`.
- `views` (feature `rsx`): `DataTable`, `TableFilters`, `TableColumns`,
  `TableActions`, `TableGrid`, `TablePager`. A `<caption>`, `scope="col"`,
  `aria-sort` on the sorted header only, a label per field, a labelled
  checkbox per row, a `role="status"` summary.
- `Selection` (T9, T35): `update` and `delete` under the rule.

What waits: nothing of this list. The header's select-all box is built
(§27): hidden with no script, where "apply to all matching" covers it,
and shown by the second block of `dpwindow.js`. The live filter form is
built (§22), and facets (§24). Pinning and width hints (§4.7), the move-up and
move-down buttons and `.estimate_count()` (§15) are built: §25.


## 19. Phase 2, as built (2026-12-28)

What works now:

- **dp-swap 0.2** (E1, E4, E5, E7), one release of the dp-swap project,
  vendored in the CLI, the admin and `examples/nested-cards`
  (`crates/brocanth-cli/vendor/README.md` names the commit). A `dp-get`
  on a `<form>` sends its fields, and `dp-push-url` then pushes the URL
  it built; `dp:oobSwap` fires on each out-of-band target and a cancel
  skips the swap; a newer request to a target aborts the older one, which
  swaps nothing and reports no error; a prefetched page older than
  `config.prefetchTtl` (30 s) is fetched again.
- **`dpquery.js`** (`dp::QUERY`): E2, E3's client half, E6, E8, the focus
  guard (T14, T28) and the equal-HTML skip. `rsx-htmx` (revision 5)
  appends it to `public/dpswap.min.js` after dp-morph; the admin inlines
  it after dp-morph (`QUERY_SCRIPT` for an ejected layout);
  `Csp::dp_scripts` holds its hash, and `middleware-security-headers` is
  at revision 3 for the comment that counts the scripts.
- **dp-morph** merges `dp-swap-oob="morph"` in a GET response, through
  `dp:oobSwap` (M10).
- **dp-mutate** reads `DP-Invalidate` on a 2xx and fires `dp:invalidate`
  on the document with `detail.keys`. A 422 invalidates nothing: it wrote
  nothing.
- **Server:** `dp::Key`, `Directive::invalidate`, `dp::Region` with
  `Refetch` (`every` refuses under 5 s with a `help:` line), and
  `brocanth_cache::dp::invalidate`.

Not in this phase: the table's live filter form (§18 left it for phase 2;
phase 1 landed beside this work, so the form's `dp-get` with
`dp-trigger="input changed delay:250ms"` is the next change, now that E1
sends the fields), E9, E10, E11 and the `BroadcastChannel`.

Numbering: this phase's decisions were written as T25–T30 and renumbered
T37–T42 when it was rebased on phase 1, whose owner answers took T25–T36.

**Decision T37: the awaiting helper lives in the cache crate.**
`dp::invalidate(&cache, tags)` awaits a cache, and the middleware depends
on no cache (T10 already put the conversion there). So it is
`brocanth_cache::dp::invalidate(&dyn Cache, tags) -> Result<Directive>`,
behind a `dp` feature, off by default, as `events` and `admin` are. It
checks every tag as a key before it drops anything, then awaits
`invalidate_tags`, then returns `Directive::swap().invalidate(..)` per
key. The conversion is `TryFrom<Tag> for dp::Key`, not `From`: a tag may
hold a space or a comma, and a key may not, because a region lists its
keys with spaces and `DP-Invalidate` with commas. `Tag::table` and
`Tag::row` over a table name and an id never fail it.

**Decision T38: a region selects its own children.** §5.3's example
wrote `dp-select="#inbox"` with an `innerHTML` or `morph` swap into
`#inbox`. That swap puts the selected `<section id="inbox">` inside the
live one: a region nested in itself, and a morph cannot match an id with
the element that holds it. `Region::new(id, url)` writes
`dp-select="#<id> > *"`; `Region::whole()` drops it for a URL that
renders the children alone; `Region::select` takes any other. The
equal-HTML check ignores whitespace between tags, because `> *` drops
the text nodes between the children.

**Decision T39: dp-mutate keeps `outOfBand`.** M10 planned that dp-mutate
stops calling `dpmorph.outOfBand` once dp-swap fires `dp:oobSwap`. A
generated project serves dp-swap and dp-morph from its own copied file
and inlines dp-mutate from the crate, so the two can come from different
releases: with an older file, a dp-mutate that stopped calling it would
replace out-of-band morphs in silence. The call takes the morph elements
out before dp-swap sees the rest, so nothing is morphed twice.

**Decision T40: a changed field holds the refetch, not only focus.** T14
said a refetch waits until focus leaves. A field the user changed and
left keeps its value through a morph (M5), but not through a replace,
and a region is a replace unless it asks for `morph`. So a background
refetch waits while focus is in the region or a field in it differs
from its default (`defaultValue`, `defaultChecked`, `defaultSelected`),
and it tries again when focus leaves the region, on a `reset`, and on
the next trigger. The same check runs in `dp:beforeSwap` for a refetch
whose answer lands after the user went in. A request the user started
(a click, a submit) is never held.

**Decision T41: the fields replace the query.** E1 builds the URL as a
browser builds a GET form's URL: the fields, in order, replace the
`dp-get` URL's query, and the submitter's name and value go in when a
submit started it. A URL equal to the one the form gives with no script
is what T3 asks for, and what a route cache and a bookmark see. An empty
`dp-get` on a form takes its `action`.

**Decision T42: no interim for E5, and no `BroadcastChannel` yet.**
E5 shipped in the same release, so `dpquery.js` does not count requests
per target: dp-swap aborts the older one. §5.4 lists the
`BroadcastChannel` that tells other tabs, and the phase table puts it in
phase 6; it waits for phase 6.

**dp-swap's main.** The release branch starts from the dp-swap project's
`main`. The build vendored before came from the merge-head branch, so this
build also brings what `main` held beside it: partials by depth from a
directory (`partialDir`), a base path (`base`), settings from a
`<meta name="dp-config">`, and a core bundle without islands. None of
them is on unless a page asks for it.

Tests: `crates/brocanth-middleware/tests/query.rs` runs
`tests/query/query.test.js` in Chrome (focus and reconnect refetch, the
interval that pauses in a hidden tab and the 5 s clamp, `DP-Invalidate`
from a write and only its region, a 422, an off-screen region, the
prefetch map cleared, one request for two regions with `no-cache`,
`aria-busy`, the focus and changed-field guards and a late answer, equal
HTML, form fields on `dp-get`, the last request wins, a GET out-of-band
morph that keeps focus, prefetch expiry). The morph cases pass unchanged.
`dp.rs` unit tests cover `Key`, `Directive::invalidate` and `Region`;
`brocanth-cache`'s `tests/route.rs` shows `dp::invalidate` drop the stored
page before it returns, so the next GET is a miss. The dp-swap project
has node tests for E1, E4, E5 and E7. A generated project with `rsx-htmx`
and `middleware` holds a test that a region and a write name one key.

## 20. Phase 3, as built (2026-12-28)

Typed search params (§6, T16–T18, T43–T50).

```rust
// src/pages/greeting.rs, written by the `input` module with `rsx`
#[derive(zod::Entry, brocanth_input::SearchParams, Clone, Debug, PartialEq)]
pub struct Greeting {
    #[text(min = 1, max = 40)]
    pub name: Option<String>,
    #[int(min = 1, max = 5)]
    pub times: u8,
}

impl Default for Greeting {
    fn default() -> Self {
        Self { name: None, times: 1 }
    }
}

pub type SearchParams = Greeting;                       // `pages!` reads it

pub fn handle(ctx: &mut Ctx) -> Result<impl IntoResponse, Error> {
    let asked: Greeting = ctx.search_params()?;         // 400 + help:
    let again = Greeting { times: (asked.times + 1).min(5), ..asked.clone() };
    let again = routes::greeting::with(&again);         // "/greeting?name=Ada&times=3"
    ..
}

// the route cache: only the declared keys vary the key, in declared order
RouteRule::path("/greeting", ttl).search_keys(pages::routes::greeting::SEARCH_KEYS)
```

What is in it:

- `brocanth::routing::SearchParams` (T49) and `RouteHelper::search_params`
  (T49): the generated `with(.., search: &T)` and `SEARCH_KEYS`. Under
  `localized`, `with(locale, .., &params)`.
- `brocanth-input-macros` (T45): `#[derive(SearchParams)]`, re-exported by
  `brocanth-input`.
- `brocanth_input::search` (T46, T47): `read`, `write`, `Refused`.
- `RouteRule::search_keys` in `brocanth-cache` (T50).
- The `input` module, revision 2: `ctx.search_params::<T>()`, the AGENTS
  section "Reading a query string", and with `rsx` the `/greeting` page
  with its own tests (good params, defaults, a bad value is a 400 with
  `help:`). Under `i18n-routing` its links and the `help:` link keep the
  locale segment.

What waits: `routes!` with `search:`, a trybuild case for a struct of
another page, `<link rel="canonical">` from `meta`, the table's links
through `with` (T48 keeps `TableState` apart), and the owner's answer to
§16 question 4 (since given: the 400 stays, T136).

### Phase 3 leftovers, as built (2026-12-29)

Three of the items above (T93–T98).

```rust
// routes!: the table's form of `pub type SearchParams = ..;` (T93)
brocanth_routes::routes! {
    get "/posts" => pages::posts, search: PostsParams;
}
routes::posts::with(&params)       // "/posts?tag=rust&page=2"
routes::posts::SEARCH_KEYS         // &["tag", "page"]
routes::posts::with(&TagsParams::default())   // error[E0308] (T94)

// meta: the canonical URL keeps the declared keys (T95, T96)
let params: PostsParams = ctx.search_params()?;
ctx.meta().title("Posts").search_params(&params);
// ?utm_source=x&page=2&tag=rust
// <link rel="canonical" href="https://blog.example/posts?tag=rust&amp;page=2">
```

- `brocanth-routes`: `search: T` on a single route, with parse and
  expansion tests, and `tests/mount.rs` for `with` on a plain, a
  parameter and a `localized;` route.
- `brocanth-routes/tests/ui/search_params_of_another_page.rs`: the
  trybuild case, in the `trybuild` group.
- `brocanth-meta`: `Meta::search_params` and its field `query`; `Head` puts
  the query on the canonical URL, `og:url` and the alternates. `meta`
  revision 3 (AGENTS section).

What still waits: the table's links through `with` (T48). The owner kept
the 400 on 2026-12-30 (§16 Q4, T136).

## 21. Phase 4, as built (2026-12-28)

The admin's list screen draws `brocanth-table`'s `TableView` (T7,
T51–T58).

```rust
// brocanth-admin, `Admin::list_with`
let fields = admin.filters_for(descriptor);                // from ColumnKind (T52)
let state = ListState::read(&path, query, &fields, descriptor, &sortable);
let filters = state.filters();
let search = Search { term: &state.q, columns: &search_columns, filters: &filters };
let total = source.count(descriptor, search, scope).await?;   // one set (T53)
let rows = source.list(ListRequest { search, sort: state.sort.as_ref(), .. }).await?;
// a facet: one count per choice, without its own column's filter (T54)
let table = listing::view(&state, Parts { columns, lines, page, fields, .. });
let ctx = ListCtx { table, records, .. };                  // list.rsx draws ctx.table
```

What works now:

- `list.rsx` draws the `TableView` in the admin's classes: one GET form
  with a field per filter and the search box, the headers with `aria-sort`
  on the sorted one only, a row `id` per key, the actions form, the
  summary (`role="status"`) and the pager. An ejected `list.rsx` imports
  `brocanth_admin::table`.
- Filters from `ColumnKind` (T52), `ModelAdmin::filterable`, and in the
  URL `role=editor`, `published=true`, `views__ge=100`; equal values on
  one column are `IN`, up to `MAX_VALUES`.
- Facets on yes-or-no and variant fields: "Yes (1)", "No (1)", and
  `FieldView::counts`, as `Col::facet` draws them (T84); counted through
  `AdminData` (T54).
- `Search::filters`, `Filter`, `Compare` in the data contract (T53):
  `Fixture` applies `Filter::matches`; `brocanth-admin-model` compiles
  each filter to SeaORM with binds (`filter_of`), and its Postgres test
  checks a text `IN`, a null-safe `ne`, number orders and the count; the
  backoffice carries them at wire version 3.
- Every admin URL that worked works: `sort=x&dir=desc` sorts, and
  `sort=-x` sorts too (T55). A refused value still shows a list (T56).
- `Admin::list(principal, model, "")` replaces `ListQuery::new()`. The
  `backoffice` module is at revision 2, for the generated test that
  called it.

The owner questions, answered 2026-12-30: **Q3** (T135): the admin now
writes `sort=-x` from `listing::sort_pairs`, reads both forms for good,
and adds no redirect. **Q4** (T136): the 400 stays for typed search
params; the admin drops a refused value in `ListState::read`, as it
always did (T56).

What waits: "apply to all matching rows" (the admin's actions take
keys), and a `GROUP BY` for facets. The columns menu, `cols=` and the
`<caption>` are built (below), and so are a date-time range filter, the
select-all box, the read mask that hides a column from a reader, and a
filter on a SQL `date` column (at the end of this section).

Tests: `crates/brocanth-admin/tests/query.rs`, with `brocanth-test`: an
old sort URL still sorts, and its header turns it round in the same form;
`sort=-x` sorts; a filter chosen in the form narrows the list and stays
in the header links; an order on a number; a filter on an excluded
column is ignored; facet counts ignore their own filter and follow the
search; a nonsense query still shows the list. A unit test in
`listing.rs` reads both sort forms and writes the old one. The admin's
other tests pass with `Admin::list` taking a query string.

### Admin columns and caption, as built (2026-12-29)

Two items of "What waits" above: `cols=` with the columns form, and a
visually hidden `<caption>` (T109–T112).

```rust
// brocanth-admin, `Admin::list_with`
let offered = admin.list_for(descriptor);                 // the boxes (T109)
let state = ListState::read(&path, query, &fields, descriptor, &sortable, &offered);
let columns = state.shown(&offered);                      // `cols`, in its order
let table = listing::view(&state, Parts { columns, offered, .. });
```

What works now:

- `/admin/post?cols=views,title` shows two columns in that order; the
  cells follow their headers. A name that is not one of the list's
  columns is dropped, and so is a repeated one; `cols` with no known name
  is the default (T34, T110). An excluded column, or one
  `list_columns` leaves out, cannot be named back (T109).
- The columns form (`admin-columns`): a `<details>` under the bar with a
  `<fieldset>` and a visually hidden `<legend>`, the show button first, a
  box per column (the shown ones ticked, first, in their order), and the
  move buttons `move=up:views` with "Move “Views” up" as their
  `aria-label` (T111). It works with no script. The default order writes
  no `cols`.
- Every link keeps `cols`: the headers and the pager write it after the
  sort and before `per_page`; the filter form carries it in a hidden
  field; the columns form carries the filters, `q`, the sort and
  `per_page`, not the page (T110).
- `<caption class="sr-only">Posts</caption>` names the table (T112).
  `src/admin.css` is rebuilt with tailwindcss 4.3.3
  (`mise x aqua:tailwindlabs/tailwindcss@4.3.3 -- tailwindcss …`, the
  same command as `npm run css`). The rebuild also adds `mb-2`, which
  `form.rsx` already used and the committed sheet lacked, and three
  classes Tailwind finds in comments (`fixed`, `container`, `lowercase`).
- No module revision: the templates are in the crate, so no generated
  file changes. `tests/ejected/list.rsx` is blessed.

Tests: `crates/brocanth-admin/tests/query.rs`, with `brocanth-test`:
`cols=` hides and orders the columns and the form's boxes follow; a box
unticked and a move button pressed through the page's own form, with the
sort kept and no `move` in the links; an unknown, an excluded and an
unlisted name are dropped; the pager, a header, the filter form and the
columns form keep the state; the caption is in the HTML, named, and its
class is the clip pattern in the shipped sheet, not `display: none`.

### Admin date filters and select-all, as built (2026-12-29)

Two features of the table on the admin's own grid: §26's date range and
§27's select-all box (T118–T122).

```rust
// An application: a date-time column, named, filters by days.
AdminConfig::new().model("user", |m| m.filterable(["role", "joined_at"]))
// /admin/user?joined_at__ge=2026-12-01&joined_at__le=2026-12-31
// → Filter { column: "joined_at", compare: Ge, values: [Instant(<Dec 1, 00:00 UTC>)] }
//   Filter { column: "joined_at", compare: Lt, values: [Instant(<Jan 1, 00:00 UTC>)] }
```

What works now:

- **The date filter.** A date-time column named in `filterable` draws
  two `type="date"` fields, `admin-filter-joined_at-from` and `-to`,
  labelled "Joined at From" and "Joined at To" (T118). `__ge` and `__le`
  keep their day, `__gt` and `__lt` (from a link) leave it out, all in
  UTC (T105). The fields show the values in force; a header, the pager,
  and the columns form keep them as written; the filter form carries a
  `__lt` or `__gt` in a hidden field, and an emptied field drops its end.
- **Bad values** (T56, T136): a day that is not one, a date-time, or
  `=` and `ne` on a date column are dropped, and the list shows without
  them, as for any bad value (T119).
- **The data contract** carries the bounds as `Value::Instant`
  (T120): `Fixture` compares them with its cells' text through
  `Value::as_instant`; `brocanth-admin-model` binds them as the column's
  own time type, so the session's `TimeZone` changes nothing (T121). The
  backoffice's wire is version 4.
- **The select-all box.** With an action, the grid's first header cell
  holds the box of T113: `id="admin-select-all"`, `form="admin-actions"`,
  "Select every row on this page", `hidden`, no `name`. The layout
  inlines dp-window (`WINDOW_SCRIPT`), whose dp-select block shows the
  box, ticks and clears the row boxes, shows it mixed, and keeps it right
  after a boosted visit (T122). With no script the page is what it was.
- No module revision: the templates are in the crate. The ejected copies
  of `list.rsx` and `layout.rsx` are blessed.

Tests: `crates/brocanth-admin/tests/query.rs`, with `brocanth-test` on
the fixture: the two labelled day fields; a range filled in the page's
own form narrows the list, keeps its day at both ends, shows in the
fields and stays in the links; `__lt` and `__gt` from a link; an emptied
field; bad dates, `=` and `ne` dropped; a date column unnamed takes no
filter; the box's markup and label in the header, and none with no
action; the layout inlines `dp::WINDOW`. `src/model.rs`: the text a
source spells reads as its instant, and an instant writes as RFC 3339.
`crates/brocanth-admin-model/tests/dates.rs`, Postgres in a schema of its
own, in a session at `Pacific/Kiritimati` (UTC+14): December through the
page's form on a `timestamptz` and a `timestamp` column keeps its first
instant and its last microsecond, and leaves out the microsecond before
and the instant after; each lookup; two columns at once; the bad values.
`crates/brocanth-admin/tests/select.rs`, in Chrome, a real admin page
with its five scripts: the box shows with its label; a tick and a clear;
mixed and ticked; the actions form posts `pk=1&pk=2` and nothing of the
box; after a boosted sort the new box shows, clear, and ticks the new
rows. Without dp-window in the layout, every case fails.
`brocanth-backoffice/tests/contract.rs` sends an instant through the
contract.

### Admin read mask, as built (2026-12-29)

The item of "What waits" above that T23 needed: a column the viewer may
not read is hidden from that viewer, on every screen and on the wire
(T126–T130).

```rust
// The application's row policy: staff who are not editors do not read
// the numbers. The table and the admin read the same mask.
impl Policy for PostPolicy {
    fn readable(&self, who: &Staff) -> FieldMask<PostColumn> {
        match who.editor {
            true => FieldMask::all(),
            false => FieldMask::except([PostColumn::Views]),
        }
    }
    // list, view, update, writable as before
}
// brocanth-table: Table::new(..).mask(&PostPolicy.readable(&who))
// brocanth-admin: AdminConfig::new().resource(Posts), nothing more
```

How a refused column is kept out of each path:

| Path | How |
|---|---|
| List headers and cells | `Admin::seen` builds `list_for` from the masked model (T128) |
| `cols=` | its boxes are `list_for` of the masked model; a refused name is dropped (T34) |
| Sort | `sort_for` and `ListState::read` take the masked model; `sort=views`, `sort=-views` and `sort=views&dir=desc` are dropped, the default order stays (§16 Q3 untouched) |
| Filters | `filters_for` of the masked model; `views__ge=100` is dropped (§16 Q4 untouched) |
| Facets | a facet is a field of `filters_for`, so none is drawn or counted |
| Search | `search_for` of the masked model: `q=` matches only readable text columns |
| Detail | `detail_for` of the masked model |
| Edit, create and inline forms | `Admin::lock` drops the field: no value drawn, none written |
| Foreign-key labels, pickers, a submitted target | not read by a refused column of the target |
| Inlines | an inline found by a refused column is not drawn; a POST for it is 403 |
| Rows in memory | the request's source strips each row (list, fetch, fetch of many, locked write) before a `display` function, a record page, an action or the journal |
| Counting by the column | no count carries it: the screens build none, the source answers one with an error |
| Backoffice wire | `WireServer` strips each answer and refuses a call that searches, filters, sorts or fetches by the column; version 5 |
| The primary key | a mask that refuses it shuts every rule: 403 (T127) |

What works now:

- `Policy::readable` in `brocanth-policy`, `FieldMask::all()` by
  default. `brocanth-table`'s `Table::mask` takes it unchanged.
- The admin asks it for every screen; `RowCheck::hidden` gives it to
  the wire server. No module revision: the templates are in the crate,
  and a generated project's resources gain a default method.
- Wire version 5: a backoffice on 4 and an application on 5 refuse each
  other at `Hello`, with the `help:` line of any version mismatch.
- The history tab (`brocanth-audit`) and its wire answer show each entry
  under the viewer's mask (T131), and the index counts only the readable
  columns (T132).

The history, path by path (T131):

| Path | How |
|---|---|
| A hidden field of an entry | left out: no name, no value before or after |
| An update that changed only hidden fields | left out; the page fills from older entries |
| A create or a delete | shown with its readable fields |
| The label | shown only when the mask hides no column of the table |
| A model whose key the mask hides | no entry |
| A request with no `RecordAccess` | every column hidden: no entry with a field list |
| The wire `Panel` answer | `HistoryServe::serve_masked` under the server's mask for the resolved staff |
| A write of a column its author may not read | journaled with no value before; drawn `set to v` (T133) |

Known limits (T134), with the reason:

- A unique constraint over a hidden column: a clash answers 422, no clash
  303, so a person who may write the column can test a guess. Hiding the
  clash hides a real form error. Do not grant a write of a column the read
  mask hides when a unique key covers it.
- The wire `Hello` lists every column name of every model. It is service
  to service, before any session, and the same for every viewer; no value
  crosses with it, and each screen drops the hidden names.

Tests: `crates/brocanth-admin/tests/read_mask.rs`, on the fixture under
an always-true rule: a viewer without read sees no header, box, field,
link or value of the column, on the list, the detail and the edit form;
`sort=`, the old sort form, a filter, a facet, `q=` and `cols=` that name
it leave the same rows in the same order, while a viewer with read gets
each one applied; a save keeps the hidden values; a mask that refuses
the key answers 403. `crates/brocanth-backoffice/tests/wire.rs`: the
bytes of a list and a fetch hold neither the name nor the value for a
reader, and hold both for a superuser; a sort, a filter, a search and a
fetch of many by the column are `Refused` for the reader and answered for
the superuser; a panel's answer is masked with the server's own mask for
the resolved staff. `crates/brocanth-audit/tests/read_mask.rs`: the
history HTML and the bytes of its data contract's answer hold neither the
name, the values nor a label of the hidden column for the masked viewer,
and hold them for a viewer with read; an entry that changed only the
column leaves no trace; a thinned page fills from older entries; a hidden
key shows no entry; a write by an author who may not read the column
records no value before. `read_mask.rs` in brocanth-admin: the index
count. The data layer does not change, so no new Postgres test:
`brocanth-admin-model` still gets the same calls.

### Admin SQL date filter, as built (2026-12-30)

The last date item of "What waits" above: a SQL `date` column filters
the admin's list by a range of days, day with day (T139–T141).

```rust
// An application: a `date` column, named, filters by days.
AdminConfig::new().model("task", |m| m.filterable(["due"]))
// /admin/task?due__ge=2026-12-01&due__le=2026-12-31
// → Filter { column: "due", compare: Ge, values: [Date(<Dec 1>)] }
//   Filter { column: "due", compare: Le, values: [Date(<Dec 31>)] }
```

What works now:

- **The filter.** A `ColumnKind::Date` column named in `filterable` draws
  the date range of T118: `admin-filter-due-from` and `-to`, labelled
  "Due From" and "Due To", `__ge` and `__le`, both days kept; `__gt` and
  `__lt` from a link leave their day out. Unnamed, it takes no filter.
- **Bad values** (T136): a day that is not one, a date-time, `=`
  and `ne` are dropped, and the list shows without them.
- **The data contract** carries the bound as `Value::Date(i32)`, days
  since 1970-01-01 (T139). `Fixture` compares it with the cell's day
  (`Value::as_date`); `brocanth-admin-model` binds it as a `date`, so
  PostgreSQL compares day with day and the session's `TimeZone` takes no
  part (T141).
- **The wire** is version 6: a backoffice and an application on 5 refuse
  each other at `Hello`, with the `help:` line of any version mismatch.
- **The read mask** applies as to any column: a viewer who may not read
  the column gets no field, and its keys leave the rows as they were.
- No module revision: no template or generated file changes.

What breaks for a caller: a `match` on `brocanth_admin::model::Value`
with no catch-all needs an arm for `Value::Date`.

Tests: `crates/brocanth-admin/tests/sql_dates.rs`, with `brocanth-test`
on the fixture: the two labelled day fields; December filled in the
page's own form keeps its first and last day and leaves out the days
around it, shows in the fields, and stays in a header and the columns
form; an emptied field; each lookup; the hidden `__lt`; the bad values;
no filter when unnamed. `read_mask.rs`: a masked viewer gets no field
and the same rows for each key, a reader gets each one applied.
`src/model.rs`: a day reads and writes as `YYYY-MM-DD`.
`crates/brocanth-admin-model/tests/sql_dates.rs`, Postgres in a schema
of its own with a `date` column, in a session set to
`Pacific/Kiritimati` after the connection and checked: December through
the form, each lookup, the bad values.
`brocanth-backoffice/tests/contract.rs` sends a day through the
contract.

## 22. The live filter form, as built (2026-12-28)

The item §18 and §19 left open: the table's filter form updates the
table as the user types (T59–T64).

```html
<div id="posts" data-table="posts">
  <form id="posts-filters" method="get" action="/posts" data-table-filters
        dp-get="/posts" dp-trigger="input changed delay:250ms"
        dp-target="#posts" dp-select="#posts > *" dp-swap="morph" dp-push-url="true">
    <input type="search" id="posts-q" name="q" value=""> ... <button type="submit">Apply</button>
  </form>
  ... the columns form, the actions form, the grid, the pager ...
</div>
```

What works now:

- **The form is live.** 250 ms after the user stops typing, or changes a
  choice, the form asks for the URL it loads with no script (T41). The
  page that answers is the same page; dp-swap takes the wrapper's
  children from it and dp-morph merges them in. The focused field keeps
  focus, its caret and what the user typed. The URL is pushed once per
  pause, so a reload, a shared link or a back step shows the same rows.
- **Nothing changes on the server.** A handler that draws `<DataTable>`
  already answers the request: the URL is a plain list URL. There is no
  fragment route and no JSON.
- **Without script it is the plain GET form** of phase 1, with its
  button. Without the `<DataTable>` wrapper on the page (a project that
  draws `<TableFilters>` alone), the target does not resolve, dp-swap
  sends nothing, and the form is plain too.
- **dp-swap 0.2.1.** `delay:` on `dp-trigger` was a fixed wait per event:
  `input changed delay:250ms` asked once per key, 250 ms after it, and
  pushed a history entry per answer. 0.2.1 makes it a debounce, as htmx
  has it. It is vendored in the CLI, the admin and
  `examples/nested-cards`, and `rsx-htmx` is at revision 7 with its
  `Upgrade` line.
- **The `table` module** is at revision 2: with `rsx-htmx`, its AGENTS
  section says the form is live and must sit inside the wrapper.

**dp-swap 0.2.1 is local.** It is the branch `feat/trigger-debounce` of
the dp-swap project (`~/Documents/Dev/crystal/htmx`, from 0.2.0 at
`ccfb024`): the change `df52a67` and the release `f911df9`. It is not
pushed: the push, and 0.2.0's with it, waits for the owner. Until then
the vendored build names a commit that only this laptop has.

**Decision T59: the debounce goes in dp-swap.** The form needs one
request per pause, with the fields of the end of the pause. dp-swap's
`delay:` set a timer per event and cleared none. Two ways were open: a
second timer in dp-query that cancels a stale request on
`dp:beforeRequest`, or the fix in dp-swap. A stale-request check in
dp-query cannot tell "the fields changed and came back" from "nothing
changed", so it sent duplicates or dropped a request, and it would have
been a second meaning of `delay:` beside dp-swap's own. dp-swap's
`delay:` already claims htmx's word; htmx's word means a debounce. So
the listener keeps one timer per element, a new event clears it, and
`changed` and the URL are read when it fires. Either way `rsx-htmx`
writes a new `public/dpswap.min.js`, so the cost is the same.

**Decision T60: the target is the whole table.** The filters are in
more places than the rows: each sort link and page link, the columns
form's hidden fields, and the actions form's hidden `query`, which "apply
to all matching" posts (T9). A swap of the grid alone would leave a sort
link that drops the new filter, and a bulk action over the old one. The
wrapper `#<id>` holds all of them, and the form, so the morph is what
keeps the field the user types in (M5): every field has an id
(`posts-q`, `posts-filter-status`), and the morph matches by id.

**Decision T61: push, not replace.** `dp-push-url="true"` pushes the URL
dp-swap built, after the swap. With the debounce that is one entry per
pause, which a user can step back through. A replace would need a
`replace` value in dp-swap or a script that writes dp-swap's history
state by hand; neither is worth a change now. A failed or cancelled
request pushes nothing.

**Decision T62: the attributes are always written.** `TableFilters` has
no knowledge of `rsx-htmx`, as `HeaderLabel` has none when it writes
`dp-boost`. Without dp-swap the attributes are inert. The selector is
`#<id>`; `Table::new` allows a leading digit, which CSS does not, so
`css_id` escapes it (`#\32 024`).

**Decision T63: the button and Enter stay plain.** `dp-trigger` takes one
event. `input` fires for a key, a choice and a box, so the form listens
for it. A submit, by the button or by Enter in a field, is the plain GET:
a full load of the URL the live form would have asked for. The button is
the path with no script (T3), so it stays.

**Decision T64: no `middleware-security-headers` revision.** The CSP
allows dp-swap by hash only where it is inlined: the admin, whose hash is
computed at run time from the file the crate embeds. A generated project
serves dp-swap as a file under `'self'`. No project file holds a hash of
it, so the module's output does not change, and a revision with no
output change would tell an upgrade to do nothing. The `table` module
does change (one AGENTS bullet under `rsx-htmx`), so it is at revision 2.

Tests:

- `crates/brocanth-table/tests/live.rs` runs `tests/live/live.test.js`
  in Chrome on M12's harness (brocanth-middleware's
  `tests/morph/chrome.rs`, included by path), with the script a project
  serves: the vendored dp-swap, dp-morph and dp-query. The table is the
  shipped `<DataTable>`, drawn from a `TableView` built in the test, and
  each page the browser may ask for is drawn the same way; any other URL
  is a 404 the case sees. Cases: four keys make one request, after the
  pause, with the last fields, and swap the rows; the table, the form
  and the field are the same elements after it, with focus, value and
  caret; one push, with the target and the selection back needs; a
  choice and then typing make one request each, and the new sort link
  carries both filters; the form keeps `method`, `action` and its
  button. Against dp-swap 0.2.0 the first and the fourth fail: one
  request per key.
- `tests/postgres.rs` (`the_filter_form_is_live_and_the_page_it_asks_for_holds_the_whole_table`):
  the form's attributes, its button, the wrapper that holds it, and the
  page at the URL the form sends: the filtered rows, a sort link and
  the actions form's `query` with the new filter, the field with its id.
- dp-swap's node tests: three quick `input` events make one request with
  the last fields; fields that came back to what the form last sent ask
  nothing; two elements debounce apart.

What waits: a `replace` for the history (T61) and an equal-HTML skip for a request the user made (dp-query skips it
for a region only).

## 23. Phase 5, as built (2026-12-28)

Virtual (§7, T19, T20, T65–T74). A long list has three tiers: pages (the
default), "load more" over keyset pages, and a window over the whole
count.

```rust
// A feed: keyset pages, and a last row that loads the next ones.
let feed = posts_table().more();                 // `after=`, `before=`; `page=2` is a 400

// A large list read by scrolling: ask the person first (§13).
let log = events_table().window(Window::rows(50).row_height(36).max_offset(50_000));

let state = ctx.table(&feed)?;                   // a cursor that does not fit the sort: 400
let loaded = state.load(ctx.db(), rule).await?;  // the same call for the three tiers
html!(ctx, views::Index { table: &loaded.view() })  // <DataTable table={table} />
```

What works now:

- **`Table::more()`** (T66–T69). The state reads `after` or `before`,
  checks the cursor against the sort, and writes it back in its own
  `href`; a sort, a page or a column change drops it. The load reads
  `per_page + 1` rows after (or before) the cursor in the keyset order,
  under the rule, the filters and `q`, with the cursor columns read back
  under aliases. `Loaded::next` and `Loaded::previous` are the cursors;
  `TableState::after_href` and `before_href` the links.
- **`TableMore`** (T67, T68): the last row of the `<tbody>`, drawn by
  `TableGrid`. With dp-swap it fetches the next page when it scrolls into
  view and puts that page's rows, and its own last row, in its place; with
  no script its "Next" link opens the next keyset page. It says the range
  of the rows it added. On a "load more" table `TablePager` draws only
  "Previous", on a page read from a cursor.
- **`Table::window(Window)`** (T70–T72). A window is a page of the
  window's rows. The `<table>` carries `aria-rowcount`,
  `data-table-window` and the `data-window-*` values the script reads;
  each row `aria-rowindex`; each cell its text as `title`. A page past
  `max_offset` is a 400 with `help:`; the pager stops before it.
- **`dpwindow.js`** (`dp::WINDOW`, T72, T73): spacer rows for the rows not
  in the DOM, so the table is as tall as the reachable rows; on scroll the
  windows in view are fetched from the pager's own links; at most three
  windows stay, the farthest goes first, and the one that holds focus
  stays. A table a swap brings in is picked up on `dp:afterSwap`.
  `Csp::dp_scripts` holds its hash (`middleware-security-headers`
  revision 4).
- **The `table` module**, revision 4: its AGENTS section names the three
  tiers, and with `rsx-htmx` it writes `public/dpwindow.js`. The example
  page stays numbered: a window is the person's decision (§13).
- `TableView` gains `more` and `window`; `RowView` gains `index` and
  `attrs()`, `CellView` gains `title` and `attrs()`; `TableView::rows_id`,
  `grid_attrs` and `header_attrs` give the attributes for markup drawn by
  hand.

**Measured: content-visibility and a table (T65).** A page of 2000 rows
in headless Chrome, `content-visibility: auto` with
`contain-intrinsic-size` on each row, then `checkVisibility({
contentVisibilityAuto: true })` on a cell's content 1500 rows below the
fold: not skipped on a `<tr>`, not skipped in a `<tbody>` of 50 rows,
skipped in a `<div>`. CSS Containment gives size and layout containment
no effect on internal table boxes, so a table cannot skip its rows' layout
this way. The components write nothing for it.

**Count (T68).** A keyset page costs one index seek, and the two counts
beside it cost a scan under the rule. That is the cost §15 already names
for every page of a numbered table. `.estimate_count()` (§25) serves a
numbered table and a window; a "load more" table keeps both counts exact,
because the range its last row says is the difference of the two.

Tests: `brocanth-table`'s `tests/state.rs` (a cursor read and written
back, `page` refused, the keyset statements, a window's depth) and
`tests/postgres.rs` (every row once across "load more" pages under the
rule, `before` back to the same rows, the drawn last row and its
attributes, a window's `aria-rowcount`, `aria-rowindex` and capped pager).
`brocanth-middleware/tests/window.rs` runs `tests/window/window.test.js`
in Chrome: the table as tall as its reachable rows, a jump to the middle
fetches its window into its place, a far window goes, the focused row
stays through a long scroll, nothing past the reachable rows, and a page
past the first starts in place. In `more.test.js`, with the vendored
dp-swap, each revealed last row puts the next page's rows in its place,
in order in one `<tbody>`, to the last page, whose last row asks for
nothing more. Under virtual time a script's scroll sends no `scroll`
event (the cases send it, as `query.test.js` does), and when dp-swap's
IntersectionObserver reports depends on when Chrome draws a frame; so
the "load more" case runs without it, and dp-swap reveals each row as it
processes it. That a row out of view waits is dp-swap's observer, held by
dp-swap's own tests. The script
also sets `overflow-anchor: none` on the table: it keeps each row where
its index says, and the browser's scroll anchoring would move the view
when a spacer is replaced.

What waits:

- The live region: the range a "load more" row says is not announced
  after a swap. A `role="status"` outside the table that the next page
  updates needs an out-of-band element the boost swap would drop (§15).
- An estimate for a "load more" table, and a window over a keyset (a
  scrollbar cannot jump a cursor; offset stays, T20).

### Boosted navigation, as built (2026-12-29)

A window table now works after a `dp-boost` visit, not only after a full
load (T99–T102).

- **Before.** `table` (revision 4) wrote `public/dpwindow.js`, and a
  windowed page loaded it with a `<script>` in its markup. A boosted click
  swaps the new page's children into the layout's `<main dp-layout>` and
  runs none of its scripts. So the table worked as one page and its pager
  until the next full load.
- **Now.** `rsx-htmx` (revision 8) appends dp-window to
  `public/dpswap.min.js`, after dp-query. The layout loads that file once,
  in its head, and it stays loaded across boosted visits. dp-window picks
  up a table that a swap brings in on `dp:afterSwap`, as it did before.
- **`table`** (revision 5) writes no `public/dpwindow.js`. Its AGENTS
  bullet says the page loads nothing more. On a project at revision 4,
  `brocanth upgrade` deletes the file when it is unedited; the developer
  removes the `<script>` line from a page they wrote.
- **On a page with no window table** dp-window does nothing: a scroll or
  a resize schedules no work.
- **The CSP** does not change. A generated project serves the file under
  `'self'`; `Csp::dp_scripts` keeps `dp::WINDOW`'s hash for a page that
  inlines it.

Test: `a_browser_runs_a_window_reached_by_a_boosted_click` in
`brocanth-middleware/tests/window.rs` runs `tests/window/boost.test.js`
in Chrome. The page holds the file as `rsx-htmx` writes it and a layout
with a boosted link. The click swaps in a window table and a `<script>`.
The case checks that the script did not run, that the table is as tall as
its rows, and that a scroll to the middle fetches that window into its
place. With dp-window taken out of the file, the case fails: the table
gets no spacer.

## 24. Phase 6, as built (2026-12-28)

Push (§5.6, E11), the other tabs (§5.4, T42), and facet counts (§4.8),
which phase 1 left. Decisions T75–T84.

```html
<html lang="en" dp-live="/realtime/events">
  <section id="inbox" dp-get="/inbox" dp-select="#inbox > *" dp-trigger="dp:refetch"
           dp-key="messages users:7">
```

dp-query opens `GET /realtime/events?topics=messages%2F*%2Cusers%2F7`. A
write elsewhere publishes `RowChange::updated("messages", 3, ..)`; the
stream says `event:messages/*` with `data:id=3`; dp-query fires
`dp:invalidate` with `messages` and `messages:3`, and the region refetches
as for a `DP-Invalidate`.

What works now:

- **`dpquery.js`**: `dp-live` (T75–T79), the `BroadcastChannel` (T81),
  and the refetch of a region invalidated while hidden (T82). The stream
  opens at start and after each swap when the topics changed.
  `dpquery.config.eventSource` opens it; a test replaces it.
- **`realtime-sse`**, revision 2: `follow` in `src/pages/realtime/events.rs`
  (T80); with `rsx-htmx`, an `AGENTS.md` section on `dp-live`, and the
  golden `realtime-sse-htmx`.
- **`rsx-htmx`**, revision 6: the new `public/dpswap.min.js`, and two lines
  in the regions section of `AGENTS.md`.
- **`brocanth-table`**: `Col::facet`, `TableState::facets` (the
  statements), `Loaded::facet`, `FieldView::counts` (T84).

The CSP is unchanged (T83). A key is a name, not authority: the stream
asks for topics that `authorise` gates, and a refetch is a GET under the
page's policy. A tab hears only key names, and only from its own origin.

Tests:

- Chrome (`crates/brocanth-middleware/tests/query.rs`, 23 cases): a
  stream with the topics of the regions inside `dp-live` and none outside;
  an event refetches its region and no other; a collection's event names
  its row; `lagged` refetches every live region; a refused stream is not
  opened again for the same topics, and a new topic set reopens with
  `last=`; a page with no live region closes its stream; a write's keys go
  to the other tabs; another tab's write refetches the region with the
  key, and is not sent back; a tab hidden at the write refetches when it
  shows.
- The stream in the browser is a stand-in for `EventSource`: Chrome's
  virtual time waits for each open fetch, and a stream never ends. The
  other tab is a second end of the `BroadcastChannel`: on a file page a
  frame has an opaque origin, and dp-swap does not start in a `srcdoc`
  frame.
- Server: the generated `a_topic_the_gate_refuses_is_never_subscribed`
  (no client, no topic, no frame after a refusal; the allowed topic alone
  is delivered), and the existing 403 on the route.
- `brocanth-table`: the facet statement under the rule without its own
  filter, a facet on a column with no choice panics with `help:`, and on
  Postgres the counts under two rules and the form's "(n)".

What waits: the table example page has no facet (the `table` module's
output stays at its revision), a stream per region or per element group
(one per page now), a cap on the topics in the browser (the server's
`max_subscriptions_per_client` refuses more), and the WebSocket transport
for `dp-live`.
## 25. Table leftovers of phase 1, as built (2026-12-28)

Three items §18 left waiting: big counts (§15), pins and widths (§4.7),
and the move buttons (T85–T92).

```rust
Table::new("posts", "Posts")
    .key(|row: &PostRow| row.id)
    .column(Col::new("body", "Post").text(|r: &PostRow| r.body.clone()).width(20))
    .column(Col::new("author", "Author").number(|r: &PostRow| r.author_id).width(6))
    .column(Col::new("status", "Status").text(|r: &PostRow| r.status.clone()))
    .pin_start("body")             // drawn first, sticky at 0rem
    .pin_end("author")             // drawn last, sticky at the end
    .estimate_count(100_000)       // the planner's guess from 100 000 rows on
```

What is in it:

- **`Table::estimate_count(n)`** (T85–T87). The load runs `EXPLAIN SELECT
  1 FROM <table> WHERE <the same condition>` first, with the same binds
  (`Statements::estimate`), and reads `rows=` of the plan's top node. At
  `n` or more that is the total and no `count(*)` runs; `Loaded::estimated`
  and `TableView::estimated` say so. The summary is "Showing 1–20 of about
  1200000 rows", and the actions form's second button is "Apply to all
  matching rows". Under `n` the load counts as before.
- **`Col::width(rem)`, `Table::pin_start(id)`, `Table::pin_end(id)`**
  (T88, T89). `HeaderView` has `pin`, `width` and `style`; `CellView` has
  `pin` and `style`; `header.layout()` and `cell.layout()` give the two
  attributes for a spread (`<th { ...header.layout() }>`), and the shipped
  `TableGrid` uses them. A project's stylesheet gives `[data-pin]` a
  background, so the rows do not show through a stuck column.
- **The move buttons** (T90, T91). `ColumnOption::up` and `down` hold a
  `MoveButton` (its `value` and its `label`), and `ColumnsView::move_name`
  is `move`. `TableColumns` draws an arrow button after each shown
  column's label where the column can move.
- **The words** (T92): `Labels::move_up`, `move_down`, `summary_about`,
  `apply_all`, in English by default. With `i18n`, the catalogs carry
  `[table]` `move_up`, `move_down`, `showing_about` and `apply_all` (`i18n`
  revision 4), and the example's `labels()` reads them (`table` revision
  3).

Tests: `tests/state.rs` (a move on the ticked boxes and on the defaults,
the moves that change nothing, the pin groups against `cols=`, the
panics, the `EXPLAIN` text) and `tests/postgres.rs` in a schema of its
own (a guessed total after `ANALYZE` says "about" and the button names no
number, a large `n` counts; the move buttons, their labels, and one
pressed through the page's own form with `brocanth-test`; the sticky
offsets of two start pins and one end pin).

What waits: a sticky header row (`<thead>` with `top: 0`), which no item
asked for. The header's select-all box is built: §27.


## 26. Date filters, as built (2026-12-29)

A column filters a `timestamptz` by a range of days or of moments
(T103–T108).

```rust
Table::new("events", "Events")
    .column(Col::new("day", "Day").text(|r: &EventRow| r.at.to_rfc3339()).filter_date(EventColumn::At))
    .column(Col::new("moment", "Moment").text(|r: &EventRow| r.at.to_rfc3339()).filter_datetime(EventColumn::At))
```

```html
<fieldset id="events-filter-day" data-table-range>
  <legend>Day</legend>
  <label for="events-filter-day-from">From</label>
  <input type="date" id="events-filter-day-from" name="day__ge" value="2026-12-01">
  <label for="events-filter-day-to">To</label>
  <input type="date" id="events-filter-day-to" name="day__le" value="2026-12-31">
</fieldset>
```

What works now:

- **`brocanth-filters`** reads `Kind::Date` (`2026-12-29`) and
  `Kind::DateTime` (`2026-12-29T14:30`, `2026-12-29T14:30:15`), in UTC.
  `day__ge=2026-12-01&day__le=2026-12-31` compiles to `at >= $1 AND at <
  $2`, with the first instant of the 1st and of 1 January: all of
  December. `__gt` and `__lt` leave their day out. A date-time names its
  minute (or second) the same way. The calendar is checked in the crate
  (leap years, days of a month); no new dependency.
- **The filter form** draws two labelled inputs per date column, in a
  fieldset with the column's label as its legend. A moment's legend says
  "(UTC)". It works as a plain GET form and as the live form of §22: the
  inputs fire `input`, and their ids are stable, so a morph keeps them. A
  `__lt` or `__gt` from a link has no field, and the form carries it as a
  hidden field, as it carries `score__ge`.
- **Under the rule.** A date filter is a `Pred` ANDed with the rule
  (`Applied::within`), as every filter is; the count, the page, a facet
  and "all matching" read it the same way.
- **A bad value** is the 400 with `help:` of any bad filter value:
  `` `day__ge=2026-02-30`: the value is not a date, `YYYY-MM-DD` ``.
- **The module.** `table` revision 6: AGENTS.md names the date filters,
  and with `i18n` the example's `labels()` fills `from` and `to` (a
  manual step: `Labels` is a struct literal). `i18n` revision 5: the
  catalogs carry `[table]` `range_from` and `range_to` ("From", "To";
  "Du", "Au"). The example page has no date column: `posts` has none, and
  a migration for one is more than the words need.

Tests: `brocanth-filters`' unit tests (the day count, the calendar, the
spans, the SQL and binds of a range, the refusals) and
`crates/brocanth-table/tests/dates.rs`, Postgres in a schema of its own,
in a session whose `TimeZone` is 14 hours ahead of UTC: a range keeps the
first instant of its first day and the last microsecond of its last day
and leaves out the microsecond before and the instant after; the rule
removes a row inside the range from the page and the count; a minute and
a second; the form's legends, labels, input types and ids, a submit
through the page's own form with the values kept after it, a field
emptied, and the columns form that carries the range; the bad values.

What waits: a zone other than UTC (T104). The admin's list filters a
date-time column by days (§21, T118), and a SQL `date` column too (§21,
T139–T141). A SQL `date` column has its own
kind since T123–T125: see below.

### SQL date columns, as built (2026-12-29)

A column filters a SQL `date` by a range of days, with no time zone
(T123–T125).

```rust
Table::new("tasks", "Tasks")
    .column(Col::new("due", "Due").text(|r: &TaskRow| r.due.to_string()).filter_sql_date(TaskColumn::Due))
```

What works now:

- **`brocanth-policy`** has `Value::Date`, days since 1970-01-01, shown as
  `2026-12-29`. `chrono::NaiveDate` converts with the `chrono` feature,
  and `policy!` takes a `NaiveDate` column (`typed::Date`, SQL type
  `date`). `eval` orders two dates by day. Each adapter in the workspace
  binds it as a `date`: the sqlx binders of `attachments`,
  `notifications`, `orgs`, `search` and `table`, SeaORM's in `model`,
  `rls`' agreement test and bridge, `resource`'s `::date` cast,
  `realtime`'s audience key.
- **`brocanth-filters`** reads `Kind::SqlDate` as `Kind::Date` reads its
  value, and binds the day: `due__ge=2026-12-01&due__le=2026-12-31` is
  `due >= $1 AND due <= $2` with `2026-12-01` and `2026-12-31`. The same
  refusals: `due=2026-12-01` names the lookups, `due__ge=2026-02-30` and
  `due__le=2026-12-01T10:00` are 400s with `help:`.
- **`brocanth-table`** draws it as a date range: a fieldset, two
  `<input type="date">`, the legend with no zone. `table` revision 8
  names it in AGENTS.md.

What breaks for a caller: a `match` on `brocanth_policy::Value` with no
catch-all needs an arm for `Value::Date`, and a `match` on
`brocanth_filters::Kind` an arm for `Kind::SqlDate`. Nothing else changes:
`filter_date` still binds a `timestamptz`.

Tests: `brocanth-policy`'s `tests/kinds.rs` (days from 1970, the text,
the column kind, `eval`, and `eval` agreeing with PostgreSQL on a `date`
column in a session 14 hours ahead of UTC); `brocanth-filters`' unit tests
(the SQL and the binds of each lookup, the refusals); and
`crates/brocanth-table/tests/dates.rs`, which adds a `date` column `due`
to its table: both ends kept, `__gt` and `__lt` leave their day out, the
rule removes its row from the page and the count, the form's fields and a
submit. A `Kind::SqlDate` that bound a `timestamptz` instead drops the
first day of each range there, and fails. The session's zone is now set
after the connection, and each test checks it: before, sqlx's startup
`TimeZone=UTC` won, and the tests above ran in UTC.

## 27. Select-all, as built (2026-12-29)

The header's select-all box, which phase 1 left because it needs a
script (§18). Decisions T113–T117.

```html
<thead><tr>
  <td><input type="checkbox" id="posts-select-all" form="posts-actions"
             aria-label="Select every row on this page" hidden data-table-select-all></td>
  <th scope="col" ..>..</th>
```

What works now:

- **The markup** (T113). `TableGrid` draws the box in the first header
  cell of a table with an action, where an empty `<td>` stood.
  `TableView::select_all_id()` gives its id, `Labels::select_page` its
  label. It is `hidden` and has no `name`: with no script the page reads
  and posts what it did before, and "Apply to all N matching rows" is
  the way to act on more than one row.
- **dp-select** (T114–T116), the second block of `dpwindow.js`
  (`dp::WINDOW`), so in a generated project's `public/dpswap.min.js`. It
  shows each box, ticks or clears the row boxes of its form in its
  table's `<tbody>`s on a click, and sets the box ticked, mixed or clear
  from those row boxes. It reads that state again after a `change`, a
  `reset`, a `dp:afterSwap` and each change to the rows of a table with
  a box, so the box stays right after a live filter swap (the morph puts
  `hidden` back; the script removes it again), a "load more" append, and
  a window that dp-window fetches or drops. A row that comes in is clear,
  so a ticked box turns mixed: the box never claims a row the user has
  not seen ticked. `dpselect.track(root)` picks up markup a test or a
  script put in the page without a swap.
- **The words and revisions** (T117): `i18n` revision 6 writes `[table]`
  `select_page` ("Select every row on this page", "Choisir toutes les
  lignes de la page"); `table` revision 7 fills it in the example's
  `labels()` and, with `rsx-htmx`, adds an AGENTS bullet; `rsx-htmx`
  revision 9 writes the new file. The example page has no action, so it
  draws no box; a table of the project's own with `Table::action` does.

Accessibility (§4.11): the box is a native checkbox, so a screen reader
reads its label and "mixed" for `indeterminate`, and Space toggles it.
Hidden, it is out of the accessibility tree.

Tests: `crates/brocanth-table/tests/live.rs`. Without a browser, the box's
markup (in the header, `form`, label, `hidden`, no `name`) and the
no-script post of the actions form. In Chrome (`tests/live/select.test.js`,
6 cases, the shipped `DataTable` with the vendored dp-swap, dp-morph,
dp-query and dp-window): the box shows with its label; a tick ticks the
four rows and a clear clears them; one row makes it mixed, four ticked,
and a click on a mixed box ticks every row; after a live filter swap the
box is the same element, shown, and right for the new rows; a row that
comes in clear makes a ticked box mixed, and its removal makes it ticked
again; the form posts the row keys and no field of the box. Without
dp-window on the page all six fail. `brocanth-middleware/tests/window.rs`
checks the block's own guard.

What waits: a selection kept across pages is not planned: it is form
state on one screen (T9). The admin's own grid draws the box too (§21,
T122).

### Gaps from a real app, as built (2026-12-31)

An application on brocanth, whose rows come from a CLI and not from
Postgres, hit three gaps of the table.
Decisions T142–T147.

- **Rows in memory** (T142, T143, T146, T147). `TableState::load_from(rows,
  rule)` is the second source: the same state, the same predicates, the
  same `Loaded` and view.

  ```rust,ignore
  let state = ctx.table(&workloads)?;
  let loaded = state.load_from(fleet.workloads(), WorkloadPolicy.list(&who))?;
  html!(ctx, views::workloads::Index { table: &loaded.view() })
  ```

  `q` runs through `Table::search_rows`; `Selection::pick` and
  `pick_for_update` are the write side. Tests: `tests/memory.rs` repeats
  the Postgres cases with no database, and
  `postgres_and_memory_agree_on_one_data_set` (`tests/postgres.rs`) loads
  each of 5 tables, 19 queries and 4 rules from both sources and compares
  the rows, the page, the cursors, the facets and the drawn HTML.
- **The forms keep the page's keys** (T145). `?cluster=a&cluster=b` above
  a table survives a filter and a column toggle. Test:
  `the_forms_keep_the_page_s_own_keys`, through brocanth-test's `Form`.
- **Ids made from data** (T144). `Col::try_new(cluster.clone(), ..)` and
  `Table::try_column`, with `north-1` a valid id and choices from a
  `Vec<String>`. A bad id is refused at declaration with a `help:` line.
  Tests: `columns_and_choices_made_from_data_work_through_the_whole_table`
  and `a_bad_column_id_is_refused_when_it_is_declared_with_help`.

The generated `table` module is unchanged: its example reads Postgres.
The admin builds `TableView` by hand and needs nothing new: no field was
added.

What waits: that application can drop its own in-memory table and its
interner for `load_from` and owned ids; that is its own change.
