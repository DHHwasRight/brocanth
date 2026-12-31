//! `i18n`, as a choice on the `brocanth create` menu.
//!
//! What a project gets:
//!
//! - `locales/en.toml` and `locales/fr.toml`, the catalogs. English is the
//!   default and has every key. French is there so that negotiation has
//!   something to choose from on the first run.
//! - a step in `build.rs` (`Slot::BuildMain`), which compiles `locales/`
//!   into `$OUT_DIR/i18n.rs`. A catalog error stops the build with its
//!   file, line and column.
//! - `src/plugins/i18n/mod.rs`, which includes the generated code, names the
//!   plugin, and gives a page the locale: `i18n::locale(ctx)`.
//! - [`I18nHook`](crate::I18nHook), registered with its settings. It
//!   negotiates before the page runs and stamps `Content-Language`.
//!
//! It is `outside_runtime`: the static export runs every page through the
//! hooks, so a static site gets the catalogs, the plurals and the number
//! formats. It gets one language, the `default` setting's, because an
//! export sends no `Accept-Language` and a file cannot vary by request.

use brocanth_scaffold::snippet::{configurable_hooking, module_ref, Hooking};
use brocanth_scaffold::{
    AgentsSection, Category, Contribution, Dep, Hook, Manifest, Module, Mount, MountRole, Project,
    Scaffold, Setting, Slot, Upgrade,
};

/// Translations checked at build time, and a locale per request.
pub struct I18n;

impl Module for I18n {
    fn manifest(&self) -> Manifest {
        Manifest::new(
            "i18n",
            "translations checked at build time; a locale per request from the query, a cookie or Accept-Language",
        )
        .contributes::<AgentsSection>(Contribution::new("i18n", "how a text is translated"), true)
        .category(Category::Middleware)
        // 2: `ctx.lang()` for `<html lang>`, and with `i18n-routing` the
        // `LocaleSegment` impl and the page table handed to the hook
        // (docs/i18n-urls.md, phase 3).
        // 3: with `table`, the catalogs carry the `[table]` keys.
        // 4: with `table`, four more `[table]` keys: the move buttons and an
        // estimated count (docs/tanstack.md §25).
        // 5: with `table`, two more `[table]` keys: the ends of a date
        // range (docs/tanstack.md §26).
        // 6: with `table`, `[table]` `select_page`: the header's select-all
        // box (docs/tanstack.md §27).
        // 7: with `forms`, the catalogs carry the `[forms]` keys: a form's
        // messages, summary, title prefix, row buttons and the examples'
        // labels (docs/form-builder.md §16).
        .revision(7)
        .upgrade(Upgrade::to(
            2,
            "`ctx.lang()` for `<html lang>`, and with `i18n-routing` the `LocaleSegment` impl for `Locale` and the page tables handed to the hook",
        ))
        .upgrade(Upgrade::to(
            3,
            "with `table`, the catalogs carry the table's words and the /tables/posts example's column names (`[table]`)",
        )
        .manual(
            "copy the `[table]` sections of a new project's `locales/en.toml` and `locales/fr.toml` into yours",
            "the catalogs are yours once written, and /tables/posts calls those keys",
        )
        .only_with("table"))
        .upgrade(Upgrade::to(
            4,
            "with `table`, the catalogs carry the words of the columns' move buttons and of an estimated count (`[table]` `move_up`, `move_down`, `showing_about`, `apply_all`)",
        )
        .manual(
            "copy the `move_up`, `move_down`, `showing_about` and `apply_all` keys of the `[table]` sections of a new project's `locales/en.toml` and `locales/fr.toml` into yours",
            "the catalogs are yours once written, and the `labels()` of /tables/posts calls those keys",
        )
        .only_with("table"))
        .upgrade(Upgrade::to(
            5,
            "with `table`, the catalogs carry the labels of a date range's two fields (`[table]` `range_from`, `range_to`)",
        )
        .manual(
            "copy the `range_from` and `range_to` keys of the `[table]` sections of a new project's `locales/en.toml` and `locales/fr.toml` into yours",
            "the catalogs are yours once written, and the `labels()` of /tables/posts calls those keys",
        )
        .only_with("table"))
        .upgrade(Upgrade::to(
            6,
            "with `table`, the catalogs carry the label of the header's select-all box (`[table]` `select_page`)",
        )
        .manual(
            "copy the `select_page` key of the `[table]` sections of a new project's `locales/en.toml` and `locales/fr.toml` into yours",
            "the catalogs are yours once written, and the `labels()` of /tables/posts calls that key",
        )
        .only_with("table"))
        .upgrade(Upgrade::to(
            7,
            "with `forms`, the catalogs carry a form's words (`[forms]`): the messages, the error summary, the `Error: ` prefix and the example forms' labels",
        )
        .manual(
            "copy the `[forms]` tables of a new project's `locales/en.toml` and `locales/fr.toml` into yours",
            "the catalogs are yours once written, and `form_number` in `src/pages/mod.rs` calls the `forms.error` keys",
        )
        .only_with("forms"))
        .adapts_to(
            "forms",
            "the catalogs carry a form's words (`[forms]`): its messages, its error summary, its title prefix and the example forms' labels",
        )
        .adapts_to(
            "gtag",
            "the catalogs carry the consent banner's strings, so the banner follows the locale; \
             with `i18n-routing`, the consent report's path is unprefixed",
        )
        .adapts_to(
            "table",
            "the catalogs carry the table's words and the /tables/posts example's column names",
        )
        .adapts_to(
            "rsx",
            "AGENTS.md says how an `.rsx` page takes the locale, and that the root layout's `lang` comes from `ctx.lang()`",
        )
        .adapts_to(
            "jt",
            "AGENTS.md says how a `.jt` template writes a translation",
        )
        .adapts_to(
            "i18n-routing",
            "the hook reads the locale from the path's first segment and redirects a GET without one",
        )
        .uses::<Mount>(
            "with `i18n-routing`, every mount that is not `Public` (the admin, an API, an OAuth callback) keeps no locale segment",
        )
        // The export runs every page through the hooks, so a static site
        // takes it: one language per export, the `default` setting's.
        .outside_runtime()
        .asked_in("pages", "Show the site in more than one language")
        .krate(
            Dep::brocanth("brocanth-i18n")
                .feature("plugin")
                .feature_with("config", "config"),
        )
        .krate(
            Dep::brocanth("brocanth-i18n")
                .no_default_features()
                .feature("build")
                .for_build()
                .note("build.rs compiles locales/; no CLDR data in the build script"),
        )
        .hook(
            "negotiate",
            "choose the request's locale before the page runs and declare it for the route cache \
             key (`Variance`); with `i18n-routing`, take the locale segment off the path and keep \
             the client's URI (`ClientUri`) for the route cache",
            Hook::required().phase(brocanth_scaffold::Phase::Identify),
        )
        .hook(
            "content-language",
            "send Content-Language and Vary (none under a locale segment), keep a locale the query \
             chose in the cookie, and put a redirect to a bare path under the locale",
            Hook::on().phase(brocanth_scaffold::Phase::Identify),
        )
        .absent(
            "brocanth-i18n",
            "one language, written into each page; nothing negotiates a locale",
        )
    }

    fn contribute(&self, project: &Project, s: &mut Scaffold) {
        let gtag = project.has("gtag");
        let table = project.has("table");
        let forms = project.has("forms");
        s.at(Slot::BuildMain).block(BUILD_STEP.to_string());
        s.file(
            "locales/en.toml",
            format!(
                "{EN}{}{}{}",
                if gtag { GTAG_EN } else { "" },
                if table { TABLE_EN } else { "" },
                if forms { FORMS_EN } else { "" }
            ),
        );
        s.file(
            "locales/fr.toml",
            format!(
                "{FR}{}{}{}",
                if gtag { GTAG_FR } else { "" },
                if table { TABLE_FR } else { "" },
                if forms { FORMS_FR } else { "" }
            ),
        );
        let routing = project.has("i18n-routing");
        s.file(
            "src/plugins/i18n/mod.rs",
            MOD_RS.replace("@SEGMENT@", if routing { SEGMENT } else { "" }),
        );
        s.at(Slot::PluginsMod).once("pub mod i18n;");

        // A flag works in every project; a config file is one more place.
        let turn = "with `--i18n.default=fr` and the flags `--help` lists";
        let mut settings = settings();
        if routing {
            settings.push(
                Setting::list(
                    "unprefixed",
                    &["/api"],
                    "Path prefixes that keep no locale segment and are never redirected.",
                )
                .note(
                    "A path whose last segment has a `.` (/robots.txt) is never redirected either,\n\
                     nor a socket or a stream. The routes of other modules are kept in\n\
                     src/plugins/mod.rs, from their files in src/modules/.",
                ),
            );
        }
        configurable_hooking(
            s,
            project,
            Hooking {
                key: "i18n",
                section: "i18n",
                ty: "crate::plugins::i18n::I18n",
                config_ty: "brocanth_i18n::NegotiatorConfig",
                prelude: PRELUDE.replace("@TURN@", turn),
                // Structural: the module turns paths on, and removing the
                // module turns them off. Not a setting, so a file cannot
                // leave a project with links that point nowhere.
                adjust: routing.then(|| routing_adjust(project)),
            },
            settings,
        );

        let mut agents = AGENTS.to_string();
        if project.has("rsx") {
            agents.push_str(AGENTS_RSX);
        }
        if project.has("jt") {
            agents.push_str(AGENTS_JT);
        }
        if gtag {
            agents.push_str(AGENTS_GTAG);
        }
        s.at(Slot::AgentsSections).block(agents);
    }
}

/// The chain on the `[i18n]` configuration with `i18n-routing`: paths on,
/// and the routes another module owns kept unprefixed.
///
/// Such a route serves no page, so a redirect would break a file link. Its
/// path is read from the owner's module file, never copied into the
/// `unprefixed` setting: a project that moves the route edits one file
/// (docs/module-config.md §9). A socket and a stream need no entry: the
/// hook never redirects them.
fn routing_adjust(project: &Project) -> String {
    // The page table says which routes have a segment, from each page's
    // file (`pub const LOCALIZED: bool = false;` opts one out). The hook
    // reads the same answer the helpers use, and refuses to start when a
    // kept prefix covers a localized page.
    let mut chain = ".with_paths(true)\
                     .with_localized(crate::pages::LOCALIZED_TEMPLATES)\
                     .with_unlocalized(crate::pages::UNLOCALIZED_TEMPLATES)"
        .to_string();
    // A provider sends the browser back to `<mount_at>/<provider>/callback`
    // exactly as registered at its console, so the OAuth routes keep no
    // locale segment either.
    //
    // Every mount of a chosen module that is not `Public`: the backoffice
    // and the machine routes ([`MountRole`]). A module that adds one is
    // covered, and this list names nobody.
    for (key, field) in project.mounts_except(MountRole::Public) {
        chain.push_str(&format!(".keep_unprefixed({})", module_ref(key, field)));
    }
    // The consent banner reports a choice to a fixed path, from a script
    // that sends no cookie: a redirect would lose the report.
    if project.has("gtag") {
        chain.push_str(".keep_unprefixed(brocanth_gtag::CONSENT_PATH)");
    }
    chain
}

/// One URL per locale: `/fr/about`, and a redirect from `/about`.
///
/// A child of `i18n`, because it changes how that module's hook reads the
/// locale and needs nothing else. The hook does the work
/// ([`NegotiatorConfig::paths`](crate::NegotiatorConfig::paths)); this
/// module turns it on, writes `pages!(.., localized)` so each localized
/// page's route helper takes the locale, gives a page `ctx.locale`,
/// `ctx.href` and `ctx.switch`, and says the rule in `AGENTS.md`. With
/// `meta`, every page lists its alternates with `hreflang`.
pub struct I18nRouting;

impl Module for I18nRouting {
    fn manifest(&self) -> Manifest {
        Manifest::new(
            "i18n-routing",
            "a locale segment in the path (/fr/about), a redirect from a path without one",
        )
        .contributes::<AgentsSection>(Contribution::new("i18n-routing", "how a link keeps the locale in its path"), true)
        .category(Category::Middleware)
        .category(Category::Renderer)
        // 2: the route helpers take the locale (`pages!(.., localized)`),
        // `ctx.locale()` and `ctx.switch()`, the link check
        // (docs/i18n-urls.md, phase 3).
        // 3: nothing of its own; the `input` module's `/greeting` page,
        // which its shapes hold, takes the locale in its links
        // (docs/tanstack.md, T50).
        .revision(3)
        .upgrade(Upgrade::to(
            2,
            "the route helpers take the locale (`pages!(.., localized)`), `ctx.locale()` and `ctx.switch()` beside `ctx.href`, the link-check tests, and `brocanth-test` as a dev-dependency: pass `ctx.locale()` to each localized page's `path()`",
        ))
        .upgrade(Upgrade::to(
            3,
            "with `input` and `rsx`, the `/greeting` example page builds its links with `routes::greeting::with(ctx.locale(), ..)`, and a refused search param's `help:` link keeps the locale segment",
        ))
        .part_of_but_off("i18n")
        .because("the path names one of the locales the `i18n` catalogs define")
        .asked_in("pages", "One URL per language: /fr/about")
        .adapts_to(
            "rsx",
            "a test reads `<html lang>` on a page in each locale",
        )
        .adapts_to(
            "middleware-csrf",
            "the test of a redirect after a post sends the token the CSRF hook set",
        )
        .adapts_to(
            "auth-screens",
            "a test checks that the account screens keep one URL with no redirect",
        )
        .krate(
            Dep::brocanth("brocanth-test")
                .for_dev()
                .note("the link check of the generated tests: no link costs a redirect"),
        )
        .absent(
            "i18n-routing",
            "the locale comes from the query, a cookie or Accept-Language; a search engine indexes one language",
        )
    }

    fn contribute(&self, project: &Project, s: &mut Scaffold) {
        s.at(Slot::PagesItems).block(routing_items(project));
        s.at(Slot::AgentsSections).block(ROUTING_AGENTS.to_string());
    }
}

/// What `i18n-routing` adds to `src/pages/mod.rs`: `ctx.href`,
/// `ctx.locale`, `ctx.switch`, and the tests of §8 of `docs/i18n-urls.md`
/// that this project can run.
fn routing_items(project: &Project) -> String {
    let mut tests = String::new();
    if project.has("rsx") {
        tests.push_str(TEST_LANG);
    }
    if project.has("auth-screens") {
        tests.push_str(TEST_ACCOUNT);
    }
    let token = if project.has("middleware-csrf") {
        TEST_POST_TOKEN
    } else {
        ""
    };
    ROUTING_ITEMS
        .replace("@TOKEN@", token)
        .replace("@TESTS@", &tests)
}

const ROUTING_ITEMS: &str = r#"/// The locale of a request, in the links a page writes. Written by the
/// `i18n-routing` module.
#[allow(dead_code)]
impl Ctx {
    /// The locale of this request: the path's, or the negotiated one on a
    /// page that keeps no segment. A localized page's route helper takes
    /// it first, so a link that forgets it does not compile:
    /// `routes::users::id::path(ctx.locale(), 7)` is `/fr/users/7`.
    pub fn locale(&self) -> crate::plugins::i18n::Locale {
        crate::plugins::i18n::locale(self)
    }

    /// A path built at run time, in the locale of this page: `/about` is
    /// `/fr/about` on a French page. For a path with no helper: a Markdown
    /// link, a stored URL. A link to a page uses its route helper. A path
    /// that keeps no segment (an `unprefixed` prefix, the routes of other
    /// modules, a file, a page that opted out) comes back as it is.
    pub fn href(&self, path: &str) -> String {
        self.hooked::<brocanth_i18n::PathLocale>()
            .map_or_else(|| path.to_string(), |locale| locale.href(path))
    }

    /// This page in each offered locale, for a language switcher:
    /// `[("en", "/en/about"), ("fr", "/fr/about")]`, the query kept.
    /// `html!` passes it to a layout that declares `switch`. Empty on a
    /// page with no locale segment: it has one URL for every locale.
    pub fn switch(&self) -> Vec<(&'static str, String)> {
        let Some(here) = self.hooked::<brocanth_i18n::PathLocale>() else {
            return Vec::new();
        };
        let target = if self.query.is_empty() {
            self.path.clone()
        } else {
            format!("{}?{}", self.path, self.query)
        };
        here.offered()
            .iter()
            .map(|tag| (*tag, here.switch(tag, &target)))
            .collect()
    }
}

#[cfg(test)]
mod locale_paths {
    use std::sync::Arc;

    use brocanth::routing::{Params, Verb};
    use brocanth_server::Request;

    use super::Ctx;

    async fn get(request: Request) -> brocanth_server::Response {
        let app = crate::app::build().expect("the application builds");
        crate::app::handle(&app, request).await
    }

    fn bytes(response: &brocanth_server::Response) -> Vec<u8> {
        let bytes = response.body.bytes();
        bytes.map(|b| b.to_vec()).unwrap_or_default()
    }

    fn body(response: &brocanth_server::Response) -> String {
        String::from_utf8(bytes(response)).expect("utf-8")
    }

    #[tokio::test]
    async fn a_path_without_a_locale_is_sent_to_the_one_the_browser_asks_for() {
        let request = Request::new(Verb::Get, "/about").with_header("accept-language", "fr");
        let response = get(request).await;
        assert_eq!(response.status, 307);
        assert_eq!(response.header("location"), Some("/fr/about"));
    }

    #[tokio::test]
    async fn a_path_with_a_locale_answers_in_it() {
        let response = get(Request::new(Verb::Get, "/fr/about")).await;
        assert_eq!(response.status, 200);
        assert_eq!(response.header("content-language"), Some("fr"));
    }

    #[test]
    fn a_link_keeps_the_locale_of_the_page() {
        let mut ctx = Ctx::new(Verb::Get, "/about", Params::empty());
        assert_eq!(ctx.href("/users/7"), "/users/7");
        assert!(ctx.switch().is_empty(), "no segment, one URL");
        ctx.hook_insert(brocanth_i18n::PathLocale::new("fr", &["en", "fr"]));
        assert_eq!(ctx.href("/users/7"), "/fr/users/7");
        assert_eq!(
            crate::pages::routes::users::id::path(crate::plugins::i18n::Locale::Fr, 7),
            "/fr/users/7"
        );
        assert_eq!(
            ctx.switch(),
            [
                ("en", "/en/about".to_string()),
                ("fr", "/fr/about".to_string())
            ]
        );
    }

    /// Every link on the generated pages, the layouts' included, lands in
    /// one request: none forgot its locale. Through the server wraps, so a
    /// static file a page links to is served as in production.
    #[tokio::test]
    async fn no_link_on_any_page_costs_a_redirect() {
        let app = Arc::new(crate::app::build().expect("the application builds"));
        let serve = crate::plugins::wrap(&app, {
            let app = Arc::clone(&app);
            move |request| {
                let app = Arc::clone(&app);
                async move { crate::app::handle(&app, request).await }
            }
        });
        let mut check = brocanth_test::LinkCheck::new(&["/en", "/fr", "/en/about", "/fr/users/7"]);
        while let Some(target) = check.next_target() {
            let (path, query) = target.split_once('?').unwrap_or((target.as_str(), ""));
            let mut request = Request::new(Verb::Get, path);
            request.query = query.to_string();
            let response = serve(request).await;
            let location = response.header("location");
            check.record(&target, response.status, location, &bytes(&response));
        }
        check.assert_resolve();
    }

    /// A handler's redirect to a page keeps the locale: the generated
    /// `users/[id].rs` builds it with the route helper.
    #[tokio::test]
    async fn a_redirect_after_a_post_keeps_the_locale() {
        let request = Request::new(Verb::Post, "/fr/users/7");
@TOKEN@        let response = get(request).await;
        assert_eq!(response.status, 303);
        assert_eq!(response.header("location"), Some("/fr/users/7"));
    }

    /// The URL alone decides the locale of a page under a segment, so a
    /// shared cache keeps one copy per URL, not one per browser language.
    #[tokio::test]
    async fn a_localized_page_does_not_vary_on_the_cookie() {
        let request = Request::new(Verb::Get, "/fr/about")
            .with_header("accept-language", "en")
            .with_header("cookie", "locale=en");
        let response = get(request).await;
        assert_eq!(response.header("content-language"), Some("fr"));
        let vary: Vec<String> = response
            .headers()
            .filter(|(name, _)| name.eq_ignore_ascii_case("vary"))
            .flat_map(|(_, value)| value.split(','))
            .map(|name| name.trim().to_ascii_lowercase())
            .collect();
        assert!(!vary.contains(&"accept-language".to_string()), "{vary:?}");
    }
@TESTS@}
"#;

/// With `middleware-csrf`: the post carries the token the hook set on a
/// GET, in the cookie and in the header.
const TEST_POST_TOKEN: &str = r#"        // The CSRF hook refuses a post without its token: send back the one
        // it set on a GET, in the cookie and in the header.
        let page = get(Request::new(Verb::Get, "/fr/about")).await;
        let pair = page
            .headers()
            .filter(|(name, _)| name.eq_ignore_ascii_case("set-cookie"))
            .find(|(_, value)| value.contains("csrf"))
            .and_then(|(_, value)| value.split(';').next())
            .expect("the CSRF hook sets its cookie")
            .to_string();
        let (_, token) = pair.split_once('=').expect("name=value");
        let request = request
            .with_header("cookie", &pair)
            .with_header("x-csrf-token", token);
"#;

/// With `rsx`: the root layout writes the request's language.
const TEST_LANG: &str = r#"
    #[tokio::test]
    async fn the_html_element_names_the_locale() {
        for (path, lang) in [("/fr/about", "fr"), ("/en/users/7", "en")] {
            let page = body(&get(Request::new(Verb::Get, path)).await);
            let html = brocanth_test::Html::new(page).tags("html");
            assert_eq!(html[0].attr("lang"), Some(lang), "{path}");
        }
    }
"#;

/// With `auth-screens`: the account screens opt out of the segment.
const TEST_ACCOUNT: &str = r#"
    /// The account screens keep one URL (`pub const LOCALIZED: bool =
    /// false;` in each): their cookies are scoped to `Path=/account`, and
    /// a URL per locale would show the same page twice.
    #[tokio::test]
    async fn the_account_screens_keep_one_url() {
        let response = get(Request::new(Verb::Get, "/account/signin")).await;
        assert_eq!(response.status, 200, "no redirect to a locale");
        // Its helper takes no locale.
        assert_eq!(
            crate::pages::routes::account::signin::path(),
            "/account/signin"
        );
    }
"#;

const ROUTING_AGENTS: &str = "\n\
    ## One URL per locale\n\
    \n\
    Every page answers under a locale segment: `/fr/about`, `/en/about`.\n\
    The `i18n` hook takes the segment off, so `src/pages/about.rs` still\n\
    answers `/about` and `ctx.path` is `/about`. A GET to `/about` gets a\n\
    307 to the locale the visitor asks for. Do not add a page under\n\
    `src/pages/fr/`: the segment is not a directory.\n\
    \n\
    Link to a page with its route helper, which takes the locale first:\n\
    `routes::about::path(ctx.locale())` is `/fr/about`, and\n\
    `routes::users::id::path(ctx.locale(), 7)` is `/fr/users/7`. A link\n\
    that forgets the locale does not compile. A redirect is built the same\n\
    way. `routes::about::bare()` is `/about`, the path with no locale: a\n\
    chooser that redirects. A template takes `locale: Locale` from its\n\
    handler and calls the helper; a layout that declares `locale: Locale`\n\
    gets `ctx.locale()` from `html!`, and one that declares\n\
    `switch: &[(&str, String)]` gets this page in each locale, for the\n\
    language switcher. `ctx.href(\"/about\")` is for a path built at run\n\
    time, such as a Markdown link.\n\
    \n\
    A page keeps no segment when its file says\n\
    `pub const LOCALIZED: bool = false;` (a health check, the account\n\
    screens): its helper is `path(..)` with no locale, and the hook does\n\
    not redirect it. A path under an `unprefixed` prefix of `[i18n]`\n\
    (`/api`), the routes of other modules (the admin, the file routes) and\n\
    a file such as `/robots.txt` keep no segment either. Do not put a\n\
    page's prefix in `unprefixed`: the app refuses to start, and the help\n\
    line names the page.\n\
    \n\
    A cookie scoped to a page prefix (`Path=/account`) reaches only a\n\
    request to the path with no segment. A page that sets one opts out,\n\
    or posts its forms to the bare path.\n\
    \n\
    `brocanth add i18n-routing` on an existing project changes the helper\n\
    signatures: each call to `path()` of a localized page fails to compile.\n\
    The fix is to pass `ctx.locale()` first. The compiler's list is the\n\
    work list.\n\
    \n\
    `no_link_on_any_page_costs_a_redirect` in `src/pages/mod.rs` asks for\n\
    every link on the generated pages and fails on one that answers 307:\n\
    add a new page's path to its start list.\n";

/// The `[i18n]` settings every project with the module has.
fn settings() -> Vec<Setting> {
    vec![
        Setting::text(
            "query",
            "locale",
            "The query parameter that names a locale: `?locale=fr`.",
        )
        .optional(),
        Setting::text(
            "cookie",
            "locale",
            "The cookie that names a locale.",
        )
        .optional(),
        Setting::text(
            "default",
            "",
            "The locale for a request that asks for none offered. None: `en`, the catalog's default.",
        )
        .note("A static export sends no Accept-Language, so this is the language of every exported page.")
        .optional(),
        Setting::list(
            "available",
            &[],
            "The locales a request may get, by tag. Empty: every file in locales/.",
        )
        .note("A catalog left out still compiles, so a translation in progress ships unseen."),
        Setting::bool(
            "remember",
            true,
            "A `?locale=` choice sets the cookie, so the next page keeps it.",
        ),
    ]
}

/// The step `build.rs` runs for the catalogs, inside its `main`.
const BUILD_STEP: &str = r#"    // -- i18n: compiles `locales/*.toml` into `$OUT_DIR/i18n.rs`, which
    // `src/plugins/i18n/mod.rs` includes. The second argument is the
    // default catalog: every other one is checked against it, and a key it
    // lacks is a build error. A key a translation lacks is a warning, and
    // that locale shows the default's text.
    brocanth_i18n::build::compile("locales", "en").unwrap_or_else(|e| panic!("{e}"));
"#;

const EN: &str = r#"# The default catalog. Every key is here; `build.rs` names this file.
#
# A key is a function: `welcome` is `t::welcome(locale)`. `{name}` is an
# argument, and a table with `one` and `other` is a plural. A misspelt key
# or a missing argument is a compile error at the call. See the
# `brocanth-i18n` README.

welcome = "Welcome"
greeting = "Hello, {name}!"

[items]
"=0" = "No items"
one = "{count} item"
other = "{count} items"
"#;

const FR: &str = r#"# French. A key left out here shows the English text, and the build
# says which.

welcome = "Bienvenue"
greeting = "Bonjour, {name} !"

[items]
"=0" = "Aucun article"
one = "{count} article"
other = "{count} articles"
"#;

const GTAG_EN: &str = r#"
# The consent banner of the `gtag` module. Its hook reads these keys in the
# request's locale. A key left out of every catalog falls back to the
# `[gtag.banner]` setting.
[gtag.banner]
text = "We would like to measure visits with Google Analytics. It sets cookies only if you accept."
accept = "Accept"
refuse = "Refuse"
manage = "Cookie settings"
policy = "Privacy policy"
"#;

const GTAG_FR: &str = r#"
[gtag.banner]
text = "Nous aimerions mesurer les visites avec Google Analytics. Il ne dépose de cookies que si vous acceptez."
accept = "Accepter"
refuse = "Refuser"
manage = "Gérer les cookies"
policy = "Politique de confidentialité"
"#;

const TABLE_EN: &str = r#"
# The words of the `table` module's tables. /posts reads them in the
# request's locale; a table of your own takes them with `Labels`.
[table]
filters = "Filters"
apply = "Apply"
search = "Search"
any = "Any"
yes = "Yes"
no = "No"
columns = "Columns"
show = "Show"
empty = "Nothing to show."
pages = "Pages"
previous = "Previous"
next = "Next"
action = "Action"
apply_selected = "Apply to the selected rows"
select = "Select “{row}”"
showing = "Showing {first}–{last} of {rows}"
showing_about = "Showing {first}–{last} of about {rows}"
apply_all = "Apply to all matching rows"
move_up = "Move “{column}” up"
move_down = "Move “{column}” down"
range_from = "From"
range_to = "To"
select_page = "Select every row on this page"

[table.rows]
one = "{count} row"
other = "{count} rows"

[table.matching]
one = "Apply to the {count} matching row"
other = "Apply to all {count} matching rows"

# The /posts example's caption and column names.
[table.posts]
caption = "Posts"
body = "Post"
status = "Status"
author = "Author"
id = "Number"
"#;

const TABLE_FR: &str = r#"
[table]
filters = "Filtres"
apply = "Appliquer"
search = "Rechercher"
any = "Tous"
yes = "Oui"
no = "Non"
columns = "Colonnes"
show = "Afficher"
empty = "Rien à afficher."
pages = "Pages"
previous = "Précédente"
next = "Suivante"
action = "Action"
apply_selected = "Appliquer aux lignes choisies"
select = "Choisir « {row} »"
showing = "{first}–{last} sur {rows}"
showing_about = "{first}–{last} sur environ {rows}"
apply_all = "Appliquer à toutes les lignes trouvées"
move_up = "Monter « {column} »"
move_down = "Descendre « {column} »"
range_from = "Du"
range_to = "Au"
select_page = "Choisir toutes les lignes de la page"

[table.rows]
one = "{count} ligne"
other = "{count} lignes"

[table.matching]
one = "Appliquer à {count} ligne trouvée"
other = "Appliquer aux {count} lignes trouvées"

[table.posts]
caption = "Articles"
body = "Article"
status = "Statut"
author = "Auteur"
id = "Numéro"
"#;

/// The words of the `forms` module (docs/form-builder.md §16): what
/// `brocanth_forms::message` lists, and the example forms' labels. A
/// message holds the rule's limit, never the value or what was found
/// (FB40).
const FORMS_EN: &str = r#"
# The words of the `forms` module's forms, in the request's locale. A key
# left out keeps the English text, or the struct's own literal.
# `brocanth_forms::message` lists every key. A message takes the rule's
# limit, never the value: do not add one.
[forms]
summary_title = "There is a problem"
error_prefix = "Error: "
separator = ": "
yes = "Yes"
no = "No"
add = "Add"
remove = "Remove"

[forms.error]
not_multiple = "Enter a multiple of {limit:number}"
not_finite = "Enter a finite number"
outside_set = "Choose one of the options"
unexpected = "Not a field of this form"
locked = "Can no longer be changed"
# A model's own rules, when the model gave no words of its own.
blank = "can't be blank"
invalid = "is invalid"
taken = "has already been taken"

[forms.error.missing]
value = "Enter a value"
choice = "Choose an option"

[forms.error.too_small]
number = "Enter {limit:number} or more"

[forms.error.too_small.text]
one = "Enter at least {count} character"
other = "Enter at least {count} characters"

[forms.error.too_small.list]
one = "Choose at least {count}"
other = "Choose at least {count}"

[forms.error.too_big]
number = "Enter {limit:number} or less"

[forms.error.too_big.text]
one = "Enter at most {count} character"
other = "Enter at most {count} characters"

[forms.error.too_big.list]
one = "Choose at most {count}"
other = "Choose at most {count}"

[forms.error.wrong_type]
whole = "Enter a whole number"
number = "Enter a number"
list = "Choose from the options"
value = "Enter a valid value"

[forms.error.bad_shape]
ascii = "Enter ASCII only"
alnum = "Enter letters and digits only"
digits = "Enter digits only"
hex = "Enter hexadecimal only"
lower = "Enter lowercase only"
upper = "Enter uppercase only"
slug = "Enter a slug: lowercase, digits, inner hyphens"
email = "Enter an email address"
uuid = "Enter a UUID"
date = "Enter a date, YYYY-MM-DD"
prefix = "Wrong prefix"
suffix = "Wrong suffix"
part = "Missing part"

[forms.error.too_short]
one = "is too short (minimum is {count} character)"
other = "is too short (minimum is {count} characters)"

[forms.error.too_long]
one = "is too long (maximum is {count} character)"
other = "is too long (maximum is {count} characters)"

[forms.error.wrong_length]
one = "is the wrong length (should be {count} character)"
other = "is the wrong length (should be {count} characters)"

# The examples' words: /forms/signup, /forms/profile and /forms/order. A
# form of your own takes `forms.<struct in snake_case>.<path>.label`, the
# path with no row index (`order.lines.qty`), and `help`, `placeholder`,
# `says`, `choices.<value>`, `row` (on rows), `submit` the same way.
[forms.signup]
submit = "Create the account"

[forms.signup.handle]
label = "Handle"
help = "Shown on your profile"

[forms.signup.email]
label = "Email"

[forms.signup.password]
label = "Password"

[forms.signup.age]
label = "Age"

[forms.signup.plan]
label = "Plan"

[forms.signup.plan.choices]
free = "Free"
pro_monthly = "Pro, billed monthly"

[forms.signup.newsletter]
label = "Send me the newsletter"

[forms.profile]
submit = "Save the profile"

[forms.profile.handle]
label = "Handle"

[forms.profile.display_name]
label = "Display name"

[forms.profile.verified]
label = "Verified"

[forms.order]
submit = "Place the order"

[forms.order.name]
label = "Name"

[forms.order.address]
label = "Delivery address"

[forms.order.address.street]
label = "Street"

[forms.order.address.city]
label = "City"

[forms.order.lines]
label = "Lines"
row = "Line"

[forms.order.lines.product]
label = "Product"

[forms.order.lines.qty]
label = "Quantity"
"#;

const FORMS_FR: &str = r#"
[forms]
summary_title = "Il y a un problème"
error_prefix = "Erreur : "
separator = " : "
yes = "Oui"
no = "Non"
add = "Ajouter"
remove = "Retirer"

[forms.error]
not_multiple = "Saisissez un multiple de {limit:number}"
not_finite = "Saisissez un nombre fini"
outside_set = "Choisissez l’une des options"
unexpected = "Ce champ n’appartient pas au formulaire"
locked = "Ne peut plus être modifié"
blank = "doit être rempli"
invalid = "n’est pas valide"
taken = "est déjà utilisé"

[forms.error.missing]
value = "Saisissez une valeur"
choice = "Choisissez une option"

[forms.error.too_small]
number = "Saisissez {limit:number} ou plus"

[forms.error.too_small.text]
one = "Saisissez au moins {count} caractère"
other = "Saisissez au moins {count} caractères"

[forms.error.too_small.list]
one = "Choisissez-en au moins {count}"
other = "Choisissez-en au moins {count}"

[forms.error.too_big]
number = "Saisissez {limit:number} ou moins"

[forms.error.too_big.text]
one = "Saisissez au plus {count} caractère"
other = "Saisissez au plus {count} caractères"

[forms.error.too_big.list]
one = "Choisissez-en au plus {count}"
other = "Choisissez-en au plus {count}"

[forms.error.wrong_type]
whole = "Saisissez un nombre entier"
number = "Saisissez un nombre"
list = "Choisissez parmi les options"
value = "Saisissez une valeur valide"

[forms.error.bad_shape]
ascii = "Saisissez des caractères ASCII seulement"
alnum = "Saisissez des lettres et des chiffres seulement"
digits = "Saisissez des chiffres seulement"
hex = "Saisissez des chiffres hexadécimaux seulement"
lower = "Saisissez des minuscules seulement"
upper = "Saisissez des majuscules seulement"
slug = "Saisissez des minuscules, des chiffres et des tirets intérieurs"
email = "Saisissez une adresse e-mail"
uuid = "Saisissez un UUID"
date = "Saisissez une date, AAAA-MM-JJ"
prefix = "Le début ne convient pas"
suffix = "La fin ne convient pas"
part = "Une partie manque"

[forms.error.too_short]
one = "est trop court (au moins {count} caractère)"
other = "est trop court (au moins {count} caractères)"

[forms.error.too_long]
one = "est trop long (au plus {count} caractère)"
other = "est trop long (au plus {count} caractères)"

[forms.error.wrong_length]
one = "n’a pas la bonne longueur ({count} caractère attendu)"
other = "n’a pas la bonne longueur ({count} caractères attendus)"

[forms.signup]
submit = "Créer le compte"

[forms.signup.handle]
label = "Pseudo"
help = "Affiché sur votre profil"

[forms.signup.email]
label = "E-mail"

[forms.signup.password]
label = "Mot de passe"

[forms.signup.age]
label = "Âge"

[forms.signup.plan]
label = "Formule"

[forms.signup.plan.choices]
free = "Gratuite"
pro_monthly = "Pro, facturée au mois"

[forms.signup.newsletter]
label = "M’envoyer la lettre d’information"

[forms.profile]
submit = "Enregistrer le profil"

[forms.profile.handle]
label = "Pseudo"

[forms.profile.display_name]
label = "Nom affiché"

[forms.profile.verified]
label = "Vérifié"

[forms.order]
submit = "Passer la commande"

[forms.order.name]
label = "Nom"

[forms.order.address]
label = "Adresse de livraison"

[forms.order.address.street]
label = "Rue"

[forms.order.address.city]
label = "Ville"

[forms.order.lines]
label = "Lignes"
row = "Ligne"

[forms.order.lines.product]
label = "Produit"

[forms.order.lines.qty]
label = "Quantité"
"#;

const MOD_RS: &str = r#"//! Written by `brocanth`. The catalogs in `locales/`, compiled by
//! `build.rs`, and the locale of a request.
//!
//! A page reads the locale and calls a key:
//!
//! ```ignore
//! use crate::plugins::i18n::{self, t};
//!
//! let locale = i18n::locale(ctx);
//! let title = t::welcome(locale);
//! ```

use brocanth_i18n::{Locales, Negotiated};

use crate::pages::Ctx;

// A key that no code calls yet is not a warning: a new project calls
// none. Remove the `allow` lines here to find what nothing uses.
#[allow(dead_code)]
mod catalog {
    include!(concat!(env!("OUT_DIR"), "/i18n.rs"));
}

#[allow(unused_imports)]
pub use catalog::t;
pub use catalog::Locale;

/// The plugin `src/plugins/mod.rs` registers. It negotiates in a request
/// hook, before the page runs.
pub type I18n = brocanth_i18n::I18nHook<Locale>;

/// The locale the `i18n` hook chose for this request.
///
/// The hook reads `?locale=`, then the cookie, then `Accept-Language`,
/// then the `default` setting, and the plugin puts the result on the
/// context: this compiles only while the plugin is registered. The
/// fallback is only for a `Ctx` built by hand in a test.
#[allow(dead_code)]
pub fn locale(ctx: &Ctx) -> Locale {
    ctx.provided::<Negotiated<Locale>, _>()
        .map_or(Locale::DEFAULT, |negotiated| negotiated.locale)
}

#[allow(dead_code)]
impl Ctx {
    /// The language of this request's page, as `<html lang>` writes it:
    /// `fr`. `html!` passes it to a layout that declares `lang: &str`, so
    /// no page has to remember it.
    pub fn lang(&self) -> &'static str {
        locale(self).tag()
    }
}
@SEGMENT@
#[cfg(test)]
mod tests {
    use brocanth::routing::Verb;
    use brocanth_server::Request;

    use super::{t, Locale};

    async fn get(request: Request) -> brocanth_server::Response {
        let app = crate::app::build().expect("the application builds");
        crate::app::handle(&app, request).await
    }

    #[tokio::test]
    async fn a_page_answers_in_the_language_the_browser_asks_for() {
        let french = Request::new(Verb::Get, "/").with_header("accept-language", "fr-CH");
        let response = get(french).await;
        assert_eq!(response.header("content-language"), Some("fr"));
        let response = get(Request::new(Verb::Get, "/")).await;
        assert_eq!(response.header("content-language"), Some("en"));
    }

    #[tokio::test]
    async fn a_link_with_a_locale_wins_and_is_remembered() {
        let mut request = Request::new(Verb::Get, "/").with_header("accept-language", "en");
        request.query = "locale=fr".to_string();
        let response = get(request).await;
        assert_eq!(response.header("content-language"), Some("fr"));
        // Another module (csrf) may set a cookie of its own first.
        let cookies: Vec<&str> = response
            .headers()
            .filter(|(name, _)| name.eq_ignore_ascii_case("set-cookie"))
            .map(|(_, value)| value)
            .collect();
        assert!(
            cookies.iter().any(|c| c.starts_with("locale=fr;")),
            "{cookies:?}"
        );
    }

    #[test]
    fn every_locale_has_the_keys_with_its_own_plural_rules() {
        assert_eq!(t::welcome(Locale::Fr), "Bienvenue");
        assert_eq!(t::items(Locale::En, 0), "No items");
        assert_eq!(t::items(Locale::En, 1), "1 item");
        assert_eq!(t::items(Locale::Fr, 1), "1 article");
        assert_eq!(t::greeting(Locale::En, "Ada"), "Hello, Ada!");
    }
}
"#;

/// The impl the route helpers of a localized page take, in
/// `src/plugins/i18n/mod.rs` with `i18n-routing`.
const SEGMENT: &str = r#"
/// The path segment of a locale, for the route helpers:
/// `routes::about::path(Locale::Fr)` is `/fr/about`. Written by the
/// `i18n-routing` module.
impl brocanth::routing::LocaleSegment for Locale {
    fn segment(&self) -> &str {
        self.tag()
    }
}
"#;

/// The comment above the registration. `@TURN@` says where the settings
/// are: the flags, which every project has.
const PRELUDE: &str = r#"
        // -- brocanth-i18n: a locale per request --------------------------
        //
        // Reads `?locale=`, then the `locale` cookie, then Accept-Language,
        // and gives the page the locale (`i18n::locale(ctx)`). Says
        // Content-Language and Vary on the way out. The default locale and
        // the offered ones are settings, @TURN@.
"#;

const AGENTS: &str = "\n\
    ## Translations\n\
    \n\
    Text a visitor reads lives in `locales/<tag>.toml`, one file per\n\
    locale. `locales/en.toml` is the default and has every key. `build.rs`\n\
    compiles the files: each key is a function, `t::welcome(locale)`, so a\n\
    misspelt key or a missing argument does not compile. Do not write\n\
    visible text as a literal in a page: add the key to `en.toml`, then to\n\
    each translation. A key a translation lacks is a build warning, and\n\
    that locale shows the English text.\n\
    \n\
    A page reads the locale with `crate::plugins::i18n::locale(ctx)`. The\n\
    hook in `src/plugins/i18n/mod.rs` chose it from `?locale=`, the\n\
    `locale` cookie, then `Accept-Language`. A link with `?locale=fr` is a\n\
    language switcher: the hook remembers the choice in the cookie.\n\
    \n\
    A hook in another crate cannot name `Locale`. It reads\n\
    `brocanth_i18n::Current` from the request state and calls\n\
    `current.text(\"key.path\")`, which answers keys with no argument.\n";

const AGENTS_RSX: &str = "\n\
    In an `.rsx` page, take the locale as a parameter (`locale: Locale`)\n\
    and write `{t::welcome(locale)}`: rsx escapes it like any value. The\n\
    root layout writes `<html lang>` from the request on every page: a\n\
    layout that declares `lang: &str` gets `ctx.lang()` from `html!`.\n";

const AGENTS_JT: &str = "\n\
    In a `.jt` template, `\"title\": t::welcome(locale)` writes the\n\
    translation as a JSON string.\n";

const AGENTS_GTAG: &str = "\n\
    The consent banner's text is the `[gtag.banner]` table of each catalog.\n\
    The `banner.*` settings of `gtag` are the fallback for a key no catalog\n\
    has. Change the wording in the catalogs.\n";
