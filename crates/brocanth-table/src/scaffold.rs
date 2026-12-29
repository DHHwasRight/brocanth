//! `table` -- what `brocanth create` writes when somebody asks for
//! server-rendered tables.
//!
//! What a project gets:
//!
//! - `ctx.table(&declared)` on the context: it reads the table's state from
//!   the URL and answers a refused value with a 400 and a `help:` line;
//! - `/tables/posts`, an example page: the policy module's `Post`, listed under
//!   `PostPolicy`'s list rule, drawn by the crate's `DataTable` component,
//!   with its own tests against `[db] url`;
//! - the `posts` table, as a migration: a SQL file the `db` module's
//!   `migrate` applies, or with `model` a SeaORM file;
//! - the rule an agent must follow: a list of rows is a `Table`, and its
//!   rows load only through `state.load(db, rule)`.
//!
//! No plugin and no setting: the page reads the pool the `db` plugin put on
//! the context. It needs `rsx`, because the components and the page are
//! rsx; a project without it can still depend on the crate and draw
//! `TableView` itself.
//!
//! Compiled only under the `scaffold` feature, which is off.

use brocanth_scaffold::{
    AgentsSection, Category, Contribution, Dep, Manifest, Module, PgPool, Project, Scaffold, Slot,
    Upgrade,
};

/// Tables, as a choice on the `brocanth create` menu.
pub struct Tables;

impl Module for Tables {
    fn manifest(&self) -> Manifest {
        Manifest::new(
            "table",
            "server-rendered tables: sort, filters, pages and columns in the URL, rows under the policy's rule",
        )
        .tables(&["posts"])
        // 2: with `rsx-htmx`, the AGENTS section says the filter form is
        // live (docs/tanstack.md §22).
        // 3: with `i18n`, the example's `labels()` fills the four new
        // `Labels` fields from the catalogs (docs/tanstack.md §25).
        // 4: AGENTS.md names the three tiers of a long list, and with
        // `rsx-htmx` `public/dpwindow.js` is new (docs/tanstack.md §23).
        // 5: no `public/dpwindow.js`: `rsx-htmx` 8 serves dp-window in
        // `public/dpswap.min.js`, so a boosted visit has it (T99, T100).
        // 6: AGENTS.md names the date filters, and with `i18n` the
        // example's `labels()` fills `from` and `to`, the ends of a date
        // range (docs/tanstack.md §26).
        // 7: the header's select-all box: with `i18n` the example's
        // `labels()` fills `select_page`, with `rsx-htmx` AGENTS.md names
        // the box (docs/tanstack.md §27).
        // 8: AGENTS.md names `.filter_sql_date` for a SQL `date` column
        // (docs/tanstack.md §26, T123-T125).
        .revision(8)
        .upgrade(Upgrade::to(
            2,
            "with `rsx-htmx`, `<TableFilters>` updates the table as the user types (brocanth-table's components, and dp-swap 0.2.1 from `rsx-htmx` revision 7); the AGENTS section says so: copy its last bullet from a new project",
        ))

        .upgrade(
            Upgrade::to(
                3,
                "`Labels` has four more words: `move_up` and `move_down` for the columns' move buttons, `summary_about` and `apply_all` for an estimated count",
            )
            .manual(
                "in the `labels()` of src/pages/tables/posts.rs, fill `move_up`, `move_down`, `summary_about` and `apply_all` from the catalogs, as a new project's file does",
                "`Labels` is a struct literal there, and it does not build without the new fields",
            )
            .only_with("i18n"),
        )
        .upgrade(Upgrade::to(
            4,
            "AGENTS.md's table section names the three tiers of a long list (pages, `.more()`, `.window(..)`); with rsx-htmx, `public/dpwindow.js` is new: copy it from a new project",
        ))
        .upgrade(
            Upgrade::to(
                5,
                "with rsx-htmx, the window script is in `public/dpswap.min.js` (rsx-htmx revision 8), so a windowed table also works after a `dp-boost` visit; the module no longer writes `public/dpwindow.js` (the upgrade deletes it when unedited), and AGENTS.md's window bullet says the page loads nothing more: copy that bullet from a new project",
            )
            .manual(
                "remove the `<script src={crate::assets::url(\"dpwindow.js\")} defer></script>` line from any page you wrote that loads it",
                "the file it loads is gone, the script now comes with `public/dpswap.min.js`, and the upgrade does not edit a page you wrote",
            )
            .only_with("rsx-htmx"),
        )
        .upgrade(
            Upgrade::to(
                6,
                "a column filters a `timestamptz` by a range of days or moments (`Col::filter_date`, `Col::filter_datetime`), and AGENTS.md's table section says so: copy that bullet from a new project; `Labels` has two more words, `from` and `to`, the labels of the range's fields",
            )
            .manual(
                "in the `labels()` of src/pages/tables/posts.rs, fill `from` and `to` from the catalogs, as a new project's file does",
                "`Labels` is a struct literal there, and it does not build without the new fields",
            )
            .only_with("i18n"),
        )
        .upgrade(
            Upgrade::to(
                7,
                "a table with an action draws a select-all box in its header, hidden with no script; `Labels` has one more word, `select_page`, its label",
            )
            .manual(
                "in the `labels()` of src/pages/tables/posts.rs, fill `select_page` from the catalogs, as a new project's file does",
                "`Labels` is a struct literal there, and it does not build without the new field",
            )
            .only_with("i18n")
            .manual(
                "copy the select-all bullet of AGENTS.md's table section from a new project",
                "`public/dpswap.min.js` (rsx-htmx revision 9) shows the box and keeps it right, and the bullet tells an agent not to write one",
            )
            .only_with("rsx-htmx"),
        )
        .upgrade(Upgrade::to(
            8,
            "a column filters a SQL `date` by a range of days with `Col::filter_sql_date`, bound as a `date` so no time zone plays a part, and AGENTS.md's date bullet says so: copy that bullet from a new project",
        ))
        .contributes::<AgentsSection>(
            Contribution::new("table", "how a list of rows is drawn as a table"),
            true,
        )
        .category(Category::Routes)
        .category(Category::Renderer)
        .requires::<PgPool>("the rows load from Postgres through the `db` pool")
        .needs(
            "policy",
            "a table loads its rows under a policy's list rule, and the example lists the policy's `Post`",
        )
        .needs(
            "rsx",
            "the shipped components and the example page are rsx templates",
        )
        .adapts_to(
            "model",
            "the posts migration is a SeaORM file that `migrate sync` lists, not a SQL file",
        )
        .adapts_to(
            "i18n",
            "the example's words come from the catalogs' `[table]` keys, in the request's locale",
        )
        .adapts_to(
            "i18n-routing",
            "`ctx.table` writes the links under the page's locale segment",
        )
        .adapts_to(
            "rsx-htmx",
            "the AGENTS section says the filter form is live and swaps the table's wrapper, and that a windowed table's script comes with `public/dpswap.min.js`",
        )
        .asked_in("pages", "Tables with sort, filters, pages and columns in the URL")
        .krate(
            Dep::brocanth("brocanth-table")
                .feature("postgres")
                .feature("rsx")
                .note("tables over a policy entity, loaded under its rule"),
        )
        .krate(
            Dep::brocanth("brocanth-test")
                .for_dev()
                .note("the page tests read the HTML by element"),
        )
        .absent(
            "brocanth-table",
            "no table; a list draws its own rows, sort links and pager",
        )
    }

    fn contribute(&self, project: &Project, s: &mut Scaffold) {
        if project.has("model") {
            s.file(MODEL_MIGRATION_PATH, model_migration());
        } else {
            s.file(SQL_MIGRATION_PATH, format!("{SQL_HEADER}{MIGRATION_SQL}"));
        }
        let routing = project.has("i18n-routing");
        let path = if routing {
            "&self.href(&self.path)"
        } else {
            "&self.path"
        };
        s.at(Slot::PagesItems)
            .block(CTX_TABLE.replace("@PATH@", path));
        s.file("src/pages/tables/posts.rs", page(project));
        s.file("src/pages/tables/posts.rsx", POSTS_RSX);
        s.at(Slot::PagesRoutes).line("/tables/posts");
        s.at(Slot::AgentsSections).block(agents(project));
    }
}

/// The SQL migration, for a project without `model`. A fixed time in its
/// name: the files are applied in name order, and this table depends on
/// nothing.
pub const SQL_MIGRATION_PATH: &str = "migrations/20260101_000001_posts.sql";

/// The SeaORM migration, for a project with `model`.
pub const MODEL_MIGRATION_PATH: &str = "migrations/m20260101_000001_posts.rs";

const SQL_HEADER: &str = "-- The example table of the `table` module: the `Post` that
-- src/plugins/policy/mod.rs declares, which /tables/posts lists. Rename it, or
-- drop it in a new migration, when the project has its own lists.

";

/// The statements, up and down. The generated tests run the same `CREATE`
/// with `IF NOT EXISTS`, so they work before `migrate up` too.
pub const MIGRATION_SQL: &str = r#"CREATE TABLE "posts" (
    "id" bigserial PRIMARY KEY,
    "author_id" bigint NOT NULL,
    "status" text NOT NULL,
    "body" text NOT NULL
);
CREATE INDEX "posts_author_id_idx" ON "posts" ("author_id");

-- down
DROP TABLE "posts";
"#;

fn model_migration() -> String {
    let (up, down) = MIGRATION_SQL
        .split_once("\n-- down\n")
        .expect("the migration has a down part");
    format!(
        r##"//! The example table of the `table` module: the `Post` that
//! src/plugins/policy/mod.rs declares, which /tables/posts lists.
//!
//! Written by `brocanth create`, not by `migrate make`. Run `migrate sync`
//! once, so migrations/mod.rs lists this file.

use brocanth_model::sea_orm_migration::prelude::*;

pub struct Migration;

impl MigrationName for Migration {{
    fn name(&self) -> &str {{
        "m20260101_000001_posts"
    }}
}}

#[async_trait::async_trait]
impl MigrationTrait for Migration {{
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {{
        manager.get_connection().execute_unprepared(UP).await?;
        Ok(())
    }}

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {{
        manager.get_connection().execute_unprepared(DOWN).await?;
        Ok(())
    }}
}}

const UP: &str = r#"{up}
"#;

const DOWN: &str = r#"{down}"#;
"##
    )
}

const CTX_TABLE: &str = r#"/// The state a table was asked for.
///
/// `allow(dead_code)`: `/tables/posts` calls it; a project that deletes that page
/// keeps it for its own first table.
#[allow(dead_code)]
impl Ctx {
    /// Reads `declared`'s state from the query string: the filters, `sort`,
    /// `page`, `per_page`, `q` and `cols`. A value the table refuses is a
    /// 400 with a `help:` line. Load the rows with `state.load(db, rule)`.
    pub fn table<'t, E: brocanth_policy::Entity, R: 'static>(
        &self,
        declared: &'t brocanth_table::Table<E, R>,
    ) -> Result<brocanth_table::TableState<'t, E, R>, Error> {
        declared
            .state(@PATH@, &self.query)
            .map_err(|e| Error::new(e.status(), e.to_string()))
    }
}
"#;

fn page(project: &Project) -> String {
    let i18n = project.has("i18n");
    let routing = project.has("i18n-routing");
    let (locale_param, locale_arg, caption, body, status, author, id, labels) = if i18n {
        (
            "locale: Locale",
            "crate::plugins::i18n::locale(ctx)",
            "t::posts::caption(locale)",
            "t::posts::body(locale)",
            "t::posts::status(locale)",
            "t::posts::author(locale)",
            "t::posts::id(locale)",
            "\n        .labels(labels(locale))",
        )
    } else {
        (
            "",
            "",
            "\"Posts\"",
            "\"Post\"",
            "\"Status\"",
            "\"Author\"",
            "\"Number\"",
            "",
        )
    };
    let imports = if i18n {
        "use std::sync::Arc;\n\n\
         use brocanth_policy::Policy as _;\n\
         use brocanth_table::{Col, Direction, Labels, Limits, Table};\n\n\
         use crate::pages::{html, views, Ctx, Error, IntoResponse};\n\
         use crate::plugins::i18n::t::table as t;\n\
         use crate::plugins::i18n::Locale;\n\
         use crate::plugins::policy::{Post, PostColumn, PostPolicy, Visitor};\n"
    } else {
        "use brocanth_policy::Policy as _;\n\
         use brocanth_table::{Col, Direction, Limits, Table};\n\n\
         use crate::pages::{html, views, Ctx, Error, IntoResponse};\n\
         use crate::plugins::policy::{Post, PostColumn, PostPolicy, Visitor};\n"
    };
    let labels_fn = if i18n { LABELS_FN } else { "" };
    let path = if routing {
        "/en/tables/posts"
    } else {
        "/tables/posts"
    };
    let words = if i18n {
        "//!\n//! The words are the `[table]` keys of `locales/*.toml`, in the\n//! request's locale.\n"
    } else {
        ""
    };
    POSTS_RS
        .replace("@WORDS@", words)
        .replace("@IMPORTS@", imports)
        .replace("@LOCALE_PARAM@", locale_param)
        .replace("@LOCALE_ARG@", locale_arg)
        .replace("@CAPTION@", caption)
        .replace("@BODY@", body)
        .replace("@STATUS@", status)
        .replace("@AUTHOR@", author)
        .replace("@ID@", id)
        .replace("@LABELS@", labels)
        .replace("@LABELS_FN@", labels_fn)
        .replace("@PATH@", path)
        .replace("@BODY_TEXT@", "\"Post\"")
        .replace("@ID_TEXT@", "\"Number\"")
}

const POSTS_RS: &str = r##"//! `/tables/posts` -- the posts a visitor may read, as a table. Written by the
//! `table` module as this project's first list: copy it for the next one.
//!
//! `?status=published&sort=-author&page=2&cols=body,author`. The state is in
//! the URL, so a link shares it, and every link the table writes keeps the
//! rest of it. The rows load under `PostPolicy`'s list rule, in the `WHERE`
//! of the count and of the page: a row the rule refuses is never read. The
//! markup is `posts.rsx`, beside this file.
@WORDS@
@IMPORTS@
/// One row of `posts`: every column, read by name.
pub struct PostRow {
    pub id: i64,
    pub author_id: i64,
    pub status: String,
    pub body: String,
}

impl<'r> brocanth_db::sqlx::FromRow<'r, brocanth_db::sqlx::postgres::PgRow> for PostRow {
    fn from_row(
        row: &'r brocanth_db::sqlx::postgres::PgRow,
    ) -> Result<Self, brocanth_db::sqlx::Error> {
        use brocanth_db::sqlx::Row as _;
        Ok(Self {
            id: row.try_get("id")?,
            author_id: row.try_get("author_id")?,
            status: row.try_get("status")?,
            body: row.try_get("body")?,
        })
    }
}

/// The table: its columns, what each one sorts and filters on, its pages.
/// A column's id is its name in the URL.
pub fn table(@LOCALE_PARAM@) -> Table<Post, PostRow> {
    Table::new("posts", @CAPTION@)
        .key(|row: &PostRow| row.id)
        .column(
            Col::new("body", @BODY@)
                .text(|row: &PostRow| row.body.clone())
                .sort(PostColumn::Body),
        )
        .column(
            Col::new("status", @STATUS@)
                .text(|row: &PostRow| row.status.clone())
                .filter_choice(PostColumn::Status, &["draft", "published"]),
        )
        .column(
            Col::new("author", @AUTHOR@)
                .number(|row: &PostRow| row.author_id)
                .sort(PostColumn::AuthorId)
                .filter_int(PostColumn::AuthorId),
        )
        .column(
            Col::new("id", @ID@)
                .number(|row: &PostRow| row.id)
                .sort(PostColumn::Id)
                .hidden(),
        )
        .default_sort("id", PostColumn::Id, Direction::Descending)
        .per_page(Limits::new(20, 100))@LABELS@
}
@LABELS_FN@
/// GET. A refused value in the query string is a 400 with a `help:` line.
pub async fn handle(ctx: &mut Ctx) -> Result<impl IntoResponse, Error> {
    let posts = table(@LOCALE_ARG@);
    let state = ctx.table(&posts)?;
    // The rule. A visitor with no session reads the published posts. Put
    // the signed-in visitor here when the project has one: the rule goes
    // into the `WHERE`, never after the load.
    let rule = PostPolicy.list(&Visitor::anonymous());
    let loaded = state
        .load(ctx.db(), rule)
        .await
        .map_err(|e| Error::new(e.status(), e.to_string()))?;
    let view = loaded.view();
    html!(ctx, views::tables::posts::Index { table: &view })
}

/// The page, walked through the application against the database of
/// `[db] url`, as a browser would: each form is the page's own
/// (`brocanth_test::Form`).
///
/// `posts` is shared with whatever else uses that database, so each test
/// writes rows under an author id of its own, filters on it, and truncates
/// nothing. With nothing answering at `[db] url`, each test prints
/// `!! SKIPPED` and passes.
#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;

    use brocanth::routing::Verb;
    use brocanth_server::{Body, Request};
    use brocanth_test::{Form, Html};

    const PATH: &str = "@PATH@";

    /// The table, as `migrations/` creates it, for a database that has not
    /// run `migrate up`.
    const POSTS: &str = r#"BEGIN;
SELECT pg_advisory_xact_lock(7340401);
CREATE TABLE IF NOT EXISTS "posts" (
    "id" bigserial PRIMARY KEY,
    "author_id" bigint NOT NULL,
    "status" text NOT NULL,
    "body" text NOT NULL
);
CREATE INDEX IF NOT EXISTS "posts_author_id_idx" ON "posts" ("author_id");
COMMIT;"#;

    /// `[db] url`, when something answers there. `None` prints `!! SKIPPED`.
    fn database() -> Option<String> {
        use std::net::{TcpStream, ToSocketAddrs as _};
        use std::str::FromStr as _;

        let layers = crate::plugins::layers().unwrap_or_else(|e| panic!("{e}"));
        let url = crate::plugins::db_settings(&layers)
            .unwrap_or_else(|e| panic!("{e}"))
            .url;
        let answers = !url.trim().is_empty()
            && brocanth_db::sqlx::postgres::PgConnectOptions::from_str(&url).is_ok_and(|options| {
                let (host, port) = (options.get_host().to_string(), options.get_port());
                host.starts_with('/')
                    || (host.as_str(), port)
                        .to_socket_addrs()
                        .into_iter()
                        .flatten()
                        .any(|addr| {
                            TcpStream::connect_timeout(&addr, std::time::Duration::from_secs(1))
                                .is_ok()
                        })
            });
        if !answers {
            let name = std::thread::current().name().unwrap_or("a test").to_owned();
            eprintln!("!! SKIPPED {name}: nothing answers at [db] url");
            return None;
        }
        Some(url)
    }

    /// An author id no other test and no other run uses.
    fn author() -> i64 {
        static N: AtomicU32 = AtomicU32::new(0);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        (i64::from(std::process::id()) << 32)
            | (i64::from(nanos & 0xffff) << 16)
            | i64::from(N.fetch_add(1, Ordering::Relaxed) & 0xffff)
    }

    /// The application, with `posts` made and `rows` written by `author`,
    /// or `None` without a database.
    async fn app(author: i64, rows: &[(&str, &str)]) -> Option<Arc<crate::app::App>> {
        let url = database()?;
        let db = brocanth_db::Db::connect(&brocanth_db::DbConfig::new(&url))
            .await
            .expect("connect to [db] url");
        // Tests run side by side, and two `CREATE TABLE IF NOT EXISTS` at
        // once collide on the catalog: a lock takes turns.
        brocanth_db::sqlx::raw_sql(POSTS)
            .execute(db.pool())
            .await
            .expect("make posts");
        for (status, body) in rows {
            brocanth_db::sqlx::query(
                "INSERT INTO posts (author_id, status, body) VALUES ($1, $2, $3)",
            )
            .bind(author)
            .bind(*status)
            .bind(*body)
            .execute(db.pool())
            .await
            .expect("write a post");
        }
        db.close().await;
        let app = crate::app::build().expect("the application builds");
        if let Err(e) = app.core.readiness().check_all().await {
            panic!("the application is not ready on [db] url: {e}");
        }
        Some(Arc::new(app))
    }

    /// The page at `target`: its status and its HTML.
    async fn get(app: &crate::app::App, target: &str) -> (u16, Html) {
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let mut request = Request::new(Verb::Get, path);
        request.query = query.to_string();
        let response = crate::app::handle(app, request).await;
        let text = match &response.body {
            Body::Bytes(bytes) => String::from_utf8_lossy(bytes).into_owned(),
            Body::Stream(_) => panic!("a page, not a stream"),
        };
        (response.status, Html::new(text))
    }

    fn rows(page: &Html) -> Vec<String> {
        page.tags("tr")
            .iter()
            .filter(|tr| tr.attr("id").is_some())
            .map(|tr| tr.text())
            .collect()
    }

    #[tokio::test]
    async fn a_sorted_filtered_list_keeps_its_state_in_every_link() {
        let author = author();
        let written = [
            ("published", "Cora"),
            ("published", "Ada"),
            ("draft", "Dora"),
            ("published", "Brian"),
        ];
        let Some(app) = app(author, &written).await else {
            return;
        };
        let list = format!("{PATH}?author={author}&sort=body&per_page=2");
        let (status, page) = get(&app, &list).await;
        assert_eq!(status, 200, "{}", page.source());
        let header = page.within("th", "aria-sort", "ascending");
        assert!(header.text().contains(@BODY_TEXT@), "{}", header.source());
        let shown = rows(&page);
        assert_eq!(shown.len(), 2, "{shown:?}");
        assert!(
            shown[0].contains("Ada") && shown[1].contains("Brian"),
            "{shown:?}"
        );

        // The sort link flips the direction and keeps the filter.
        page.assert_link_to(&format!("{PATH}?author={author}&sort=-body&per_page=2"));
        // The page link keeps the sort; the draft is never on a page.
        let next = format!("{PATH}?author={author}&sort=body&per_page=2&page=2");
        page.assert_link_to(&next);
        let (_, page) = get(&app, &next).await;
        let shown = rows(&page);
        assert_eq!(shown.len(), 1, "{shown:?}");
        assert!(shown[0].contains("Cora"), "{shown:?}");
        assert!(!page.text().contains("Dora"), "the rule refuses a draft");
    }

    #[tokio::test]
    async fn the_page_s_own_forms_filter_and_toggle_columns() {
        let author = author();
        let written = [("published", "Ada"), ("draft", "Dora")];
        let Some(app) = app(author, &written).await else {
            return;
        };
        let (_, page) = get(&app, &format!("{PATH}?author={author}")).await;
        assert_eq!(rows(&page).len(), 1);

        // The filter form, as a person submits it: drafts of this author.
        // The rule refuses them, so the list is empty.
        let sent = Form::from_page(&page, PATH, "posts-filters")
            .select("status", "draft")
            .submit();
        let (status, drafts) = get(&app, sent.target()).await;
        assert_eq!(status, 200, "{}", drafts.source());
        assert!(rows(&drafts).is_empty(), "{}", drafts.source());
        assert!(drafts.tags("table").is_empty());

        // The columns menu: the hidden number column, ticked.
        let sent = Form::from_page(&page, PATH, "posts-columns")
            .select("cols", "id")
            .submit();
        let (_, wider) = get(&app, sent.target()).await;
        let headers: Vec<String> = wider.tags("th").iter().map(|th| th.text()).collect();
        assert_eq!(headers.len(), 4, "{headers:?}");
        assert!(headers[3].contains(@ID_TEXT@), "{headers:?}");
        assert!(rows(&wider)[0].contains("Ada"));
    }

    #[tokio::test]
    async fn a_value_the_table_refuses_is_a_400() {
        let Some(app) = app(author(), &[]).await else {
            return;
        };
        for query in ["status=archived", "sort=nope", "page=two", "after=i1"] {
            let (status, _) = get(&app, &format!("{PATH}?{query}")).await;
            assert_eq!(status, 400, "{query}");
        }
    }
}
"##;

const LABELS_FN: &str = r#"
/// The words the table writes, from the catalogs.
fn labels(locale: Locale) -> Labels {
    Labels {
        filters: t::filters(locale),
        apply: t::apply(locale),
        search: t::search(locale),
        any: t::any(locale),
        yes: t::yes(locale),
        no: t::no(locale),
        columns: t::columns(locale),
        show: t::show(locale),
        empty: t::empty(locale),
        pages: t::pages(locale),
        previous: t::previous(locale),
        next: t::next(locale),
        action: t::action(locale),
        apply_selected: t::apply_selected(locale),
        select: Arc::new(move |row| t::select(locale, row)),
        summary: Arc::new(move |first, last, total| {
            let rows = t::rows(locale, total);
            let args = t::Showing {
                first: &first,
                last: &last,
                rows: &rows,
            };
            t::showing(locale, args)
        }),
        apply_matching: Arc::new(move |total| t::matching(locale, total)),
        move_up: Arc::new(move |column| t::move_up(locale, column)),
        move_down: Arc::new(move |column| t::move_down(locale, column)),
        summary_about: Arc::new(move |first, last, total| {
            let rows = t::rows(locale, total);
            let args = t::ShowingAbout {
                first: &first,
                last: &last,
                rows: &rows,
            };
            t::showing_about(locale, args)
        }),
        apply_all: t::apply_all(locale),
        from: t::range_from(locale),
        to: t::range_to(locale),
        select_page: t::select_page(locale),
    }
}
"#;

const POSTS_RSX: &str = r#"// The posts table. `DataTable` draws the filter form, the columns menu,
// the table and the pager from the view, with plain markup and `data-`
// hooks to style. To place the parts yourself, draw them one by one:
// `TableFilters`, `TableColumns`, `TableGrid` and `TablePager`.

use brocanth_table::views::DataTable;
use brocanth_table::TableView;

pub fn Index(table: &TableView) -> Element {
    <h1>{&table.caption}</h1>
    <DataTable table={table} />
}
"#;

fn agents(project: &Project) -> String {
    let migration = if project.has("model") {
        format!(
            "`{MODEL_MIGRATION_PATH}` creates the example's table. Run `migrate sync`\n\
             once so `migrations/mod.rs` lists it, then `migrate up`."
        )
    } else {
        format!("`{SQL_MIGRATION_PATH}` creates the example's table; `migrate up` applies it.")
    };

    let live = if project.has("rsx-htmx") {
        "- With dp-swap, `<TableFilters>` is live: 250 ms after a change it\n\
         \x20 asks for the URL the form loads, morphs the table and pushes that\n\
         \x20 URL. It swaps the `<DataTable>` wrapper (`#<table id>`), so draw\n\
         \x20 the form inside it. Add no script and no fragment route for it.\n\
         - A table with an action has a select-all box in its header. It\n\
         \x20 ticks the rows on the page; `public/dpswap.min.js` shows it and\n\
         \x20 keeps it right after a swap. With no script it is hidden, and\n\
         \x20 \"every matching row\" acts on more than one row. Do not write one.\n"
    } else {
        ""
    };
    let script = if project.has("rsx-htmx") {
        "\x20 Its script comes with `public/dpswap.min.js`, so the page loads\n\
         \x20 nothing more, and a `dp-boost` visit to it works too.\n"
    } else {
        "\x20 Its page needs the window script, `brocanth_middleware::dp::WINDOW`.\n"
    };
    format!(
        "\n## Tables\n\
         \n\
         `/tables/posts` is the example: `src/pages/tables/posts.rs` declares a\n\
         `brocanth_table::Table` and `posts.rsx` draws it. {migration}\n\
         \n\
         - A list of rows from the database is a `Table`. Declare it once,\n\
         \x20 read the state with `ctx.table(&declared)?`, and load with\n\
         \x20 `state.load(ctx.db(), rule)`. Never load rows and then filter or\n\
         \x20 sort them in Rust or in a template: the total and the pages then\n\
         \x20 disagree.\n\
         - Pass the policy's list rule to `load`. There is no other way to the\n\
         \x20 rows; if you look for one, you are writing the bug the rule is\n\
         \x20 there to prevent.\n\
         - Build every link to a list from the state (`state.sort_href`,\n\
         \x20 `state.page_href`) or the view. Never format a query string by\n\
         \x20 hand.\n\
         - Keep a list's sort, filters, page and columns in the URL. Do not\n\
         \x20 add client-side state or a JSON endpoint for them.\n\
         - Sort only on a NOT NULL column; the primary key breaks ties.\n\
         - Filter a `timestamptz` column by days with `.filter_date(column)`\n\
         \x20 (`.filter_datetime` to the minute): from and to, both kept, in\n\
         \x20 UTC. A SQL `date` column takes `.filter_sql_date(column)`: the\n\
         \x20 other one casts in the session's time zone. Never compare dates\n\
         \x20 as text.\n\
         - A long list is pages first. For a feed or a log, `.more()` reads\n\
         \x20 keyset pages (`after=`): the last row loads the next rows as it\n\
         \x20 scrolls into view, and is a \"Next\" link with no script. Ask the\n\
         \x20 person before you use `.window(Window::rows(50).row_height(36))`:\n\
         \x20 it keeps a few windows of rows in the DOM over the whole count,\n\
         \x20 and breaks find-in-page and reading the list with a screen reader.\n\
         {script}\
         - A bulk action posts the selected keys, or `scope=matching` with the\n\
         \x20 filters. Write it with `table.selection(body)?` and\n\
         \x20 `selection.update(db, rule, mask, set)`: the rule runs again in the\n\
         \x20 write's own `WHERE`.\n\
         - Test a list with `brocanth-test`: read `aria-sort`, follow a sort\n\
         \x20 link, submit the page's own filter form. Assert on rows and links,\n\
         \x20 not on markup details.\n\
         {live}"
    )
}
