//! `rsx`, and the two choices that are part of it.
//!
//! Three modules in one file, because they are one subject: templates, the
//! CSS build that reads the class names out of them, and the navigation that
//! skips the layouts they define. Each is a separate entry on the menu, and
//! each can be left out.

use brocanth_scaffold::{
    snippet, AgentsSection, Category, Contribution, Dep, Manifest, Module, Project, Scaffold, Slot,
    Upgrade,
};

/// rsx lives in its own repository, so `--brocanth-path` does not reach it.
/// That asymmetry is on purpose: brocanth is the thing being developed here
/// and wants a path, rsx is an ordinary dependency and is fetched.
pub const REPOSITORY: &str = "https://github.com/DHHwasRight/rsx.git";

/// HTML from `.rsx` templates, compiled into the binary.
pub struct Rsx;

impl Module for Rsx {
    fn manifest(&self) -> Manifest {
        Manifest::new(
            "rsx",
            "`.rsx` templates compiled into the binary; without it a page builds a String",
        )
        .contributes::<AgentsSection>(
            Contribution::new("rsx", "how views, layouts and static files are written"),
            true,
        )
        .category(Category::Renderer)
        // 2: `<html lang>` from the request with `i18n`, and the layouts
        // and the home page on the route helpers with `i18n-routing`
        // (docs/i18n-urls.md, phase 3).
        .revision(2)
        .upgrade(Upgrade::to(
            2,
            "with `i18n`, the root layout's `<html lang>` follows the request; with `i18n-routing`, the layouts and the home page link through the route helpers and the root layout has a language switcher: pass `locale` and `switch` to a layout you wrote",
        ))
        .adapts_to("rsx-tailwind", "the layout links the stylesheet")
        .adapts_to(
            "i18n",
            "the root layout declares `lang: &str`, so `<html lang>` follows the request",
        )
        .adapts_to(
            "i18n-routing",
            "the layouts and the home page build their links with the route helpers, in the \
             request's locale, and the root layout carries a language switcher",
        )
        .adapts_to("rsx-htmx", "the layout loads dp-swap and marks its depth")
        .adapts_to(
            "meta",
            "the root layout declares `meta: &Head` and writes the page's title, language and tags",
        )
        .adapts_to("feed", "the root layout links the Atom feed from `<head>`")
        .adapts_to(
            "flash",
            "the layout carries `<div id=\"flash\">`, where the messages go",
        )
        // Static files are a server wrap; `observability` sees them first,
        // so it logs and counts them as before.
        .after("observability")
        .outside_runtime()
        .asked_in("pages", "Templates compiled into the binary")
        .krate(Dep::git("rsx", REPOSITORY, "main").note("templates, compiled"))
        .absent(
            "rsx",
            "no template engine; a page builds the String it returns",
        )
    }

    fn contribute(&self, p: &Project, s: &mut Scaffold) {
        // The renderer's half of `src/pages/mod.rs`: the `views` module
        // wrapping `load_dir!`, the `html!` re-export, and the two
        // functions a page's expansion calls. The generator used to write
        // this inline, which is why a project could have exactly one
        // template engine.
        s.at(Slot::PagesRenderers).block(format!(
            "/// The application's name, as the root layout writes it.\n\
             pub const TITLE: &str = {:?};\n\n{PAGES_RSX_RS}\n{}\n",
            p.title,
            if p.has("rsx-htmx") {
                PARTIAL_DEPTH_HEADER
            } else {
                PARTIAL_DEPTH_NONE
            }
        ));
        s.at(Slot::AgentsSections).block(AGENTS_VIEWS_MD);

        // Beside the page each one renders, and named after it. The Crystal
        // page_router does the same with `layout.cr`, and the reason carries
        // over: a route is a file, so the markup for a route is the file
        // next to it rather than a mirror tree to keep in step.
        s.file("src/pages/layout.rsx", layout_rsx(p));
        s.file("src/pages/index.rsx", index_rsx(p));
        s.file("src/pages/about.rsx", ABOUT_RSX);
        s.file("src/pages/users/layout.rsx", users_layout_rsx(p));
        s.file("src/pages/users/[id].rsx", USER_RSX);

        // The embedder, when either child asked for static files. Written
        // by the parent and not by the two of them, because a file two
        // modules write is a clash the scaffold reports rather than a file
        // written twice.
        if p.embeds_assets() {
            s.file("src/assets.rs", ASSETS_RS);
            s.at(Slot::MainMods).line("mod assets;");
            // Before the router, around the whole server. A page returns a
            // `String` body, which a font is not, so a static file never
            // touches the page contract.
            s.file("src/plugins/static_files/mod.rs", STATIC_FILES_RS);
            s.at(Slot::PluginsMod).line("pub mod static_files;");
            s.at(Slot::ServerWrap).line("static_files::StaticFiles");
            s.at(Slot::AgentsSections).block(AGENTS_ASSETS_MD);
        }
        if p.has("rsx-htmx") {
            // With one URL per locale, the helper takes the locale first.
            let partial = if p.has("i18n-routing") {
                AGENTS_PARTIAL_MD.replace("id::path(7)", "id::path(locale, 7)")
            } else {
                AGENTS_PARTIAL_MD.to_string()
            };
            s.at(Slot::AgentsSections).block(partial);
        }
    }
}

/// Tailwind, built from the class names in the templates.
pub struct Tailwind;

impl Module for Tailwind {
    fn manifest(&self) -> Manifest {
        Manifest::new(
            "rsx-tailwind",
            "a CSS build over the class names in your templates; needs node",
        )
        .contributes::<AgentsSection>(
            Contribution::new(
                "rsx-tailwind",
                "where the CSS comes from, and how it is built",
            ),
            true,
        )
        .category(Category::External)
        .category(Category::Enhancer)
        .outside_runtime()
        .asked_in(
            "pages",
            "Tailwind, built from the class names in your templates",
        )
        .part_of("rsx")
        .because("the CSS build reads class names out of `.rsx` files")
        .needs(
            "commands",
            "the CSS build is `brocanth css`, a subcommand, and a project \
             with no command line has nowhere to put it",
        )
        .krate(assets_crate())
    }

    fn contribute(&self, p: &Project, s: &mut Scaffold) {
        s.file("assets/css/_tailwind.css", TAILWIND_CSS);
        // So the first `cargo build` works before anyone has run node.
        s.file("assets/css/site.css", SITE_CSS_PLACEHOLDER);
        // The generator writes `package.json` from this line, so a second
        // module that needs node adds its own and does not clash on the
        // file.
        snippet::node_dependency(s, "@tailwindcss/cli", "^4.1.14");

        // The CSS build. A command and not `scripts/build-css.sh`, because
        // this project has a command line and a second way to run things is
        // a second thing to keep in step. `needs("commands", ..)` is what
        // makes the line below have somewhere to land.
        s.file("src/commands/css.rs", CSS_RS);
        s.at(Slot::CommandsMod).line("pub mod css;");

        // `assets/css/site.css` is **not** ignored. It is embedded at
        // compile time, so a checkout without it does not build, and "run
        // npm first" is a worse answer than 3 kB in git.
        s.at(Slot::GitIgnore).line("/node_modules");

        // The same build `brocanth css` runs, spelled for a tool that does
        // not know this project has a command line. `cargo run` and not
        // `brocanth`, so a checkout works before anything is installed
        // globally.
        s.at(Slot::MiseTasks).block(MISE_CSS_TASKS);

        // Where an agent looks first: the build is a command, not a script.
        s.at(Slot::AgentsSections).block(AGENTS_CSS_MD);

        let _ = p;
    }
}

/// Partial navigation: dp-swap, a `<Link>`, and layouts the server can skip.
pub struct Htmx;

impl Module for Htmx {
    fn manifest(&self) -> Manifest {
        Manifest::new(
            "rsx-htmx",
            "a click swaps what changed; the server renders from the shared layout down",
        )
        .category(Category::Renderer)
        .outside_runtime()
        .asked_in("pages", "A click swaps what changed, not the whole page")
        .krate(assets_crate())
        .part_of("rsx")
        .because(
            "`<Link>` is an `.rsx` component, and the partial it asks for is a layout \
             the templates define",
        )
        // 2: with `i18n-routing`, `<Link>`'s example passes the locale to
        // the route helper (docs/i18n-urls.md, phase 3).
        // 3: `public/dpswap.min.js` carries dp-morph, so `dp-swap="morph"`
        // keeps focus and typed values (docs/middleware.md §9).
        // 4: dp-morph's `outOfBand`, so dp-mutate morphs an out-of-band
        // element marked `dp-swap-oob="morph"` (M9).
        // 5: dp-swap 0.2 and dp-query (docs/tanstack.md, phase 2).
        // 6: dp-query tells the other tabs and follows `dp-live`
        // (docs/tanstack.md, phase 6).
        // 7: dp-swap 0.2.1: `delay:` is a debounce (docs/tanstack.md §22).
        // 8: dp-window joins the file, so a windowed table works after a
        // `dp-boost` visit (docs/tanstack.md §23).
        // 9: dp-window's second block, dp-select, runs a table's
        // select-all box (docs/tanstack.md §27).
        .revision(9)
        .upgrade(Upgrade::to(
            2,
            "with `i18n-routing`, `<Link>`'s example passes the locale to the route helper",
        ))
        .upgrade(Upgrade::to(
            3,
            "`public/dpswap.min.js` carries dp-morph after dp-swap: copy the file from a new project, and `dp-swap=\"morph\"` then merges a response into the page and keeps focus, typed values and open `<details>`",
        ))
        .upgrade(Upgrade::to(
            4,
            "`public/dpswap.min.js` carries a dp-morph that also merges an out-of-band element marked `dp-swap-oob=\"morph\"` in a dp-mutate response: copy the file from a new project",
        ))
        .upgrade(Upgrade::to(
            5,
            "`public/dpswap.min.js` carries dp-swap 0.2 and dp-query: copy the file from a new project. A `dp-get` on a `<form>` now sends the form's fields, the last request to a target wins, a GET response morphs `dp-swap-oob=\"morph\"`, every request marks its target `aria-busy`, and a region with `dp-key` refetches on `DP-Invalidate`",
        ))
        .upgrade(Upgrade::to(
            6,
            "`public/dpswap.min.js` carries a dp-query that sends a write's keys to the user's other tabs, refetches a region invalidated while the tab was hidden when it shows, and follows `dp-live=\"/realtime/events\"`: copy the file from a new project. `AGENTS.md`'s section on regions says how to turn on `dp-live`",
        ))
        .upgrade(Upgrade::to(
            7,
            "`public/dpswap.min.js` carries dp-swap 0.2.1: copy the file from a new project. `delay:` on `dp-trigger` is now a debounce: a new event restarts the wait, so `input changed delay:250ms` asks once when the user stops typing, with the fields the form holds then, and pushes one URL",
        ))
        .upgrade(Upgrade::to(
            8,
            "`public/dpswap.min.js` carries dp-window after dp-query: copy the file from a new project. A table declared with `.window(..)` now keeps its windows after a `dp-boost` visit, not only after a full load; a page that loads `dpwindow.js` itself can drop that `<script>`",
        ))
        .upgrade(Upgrade::to(
            9,
            "`public/dpswap.min.js` carries a dp-window that also runs a table's select-all box: copy the file from a new project. The box in the header of a table with an action shows, ticks every row box on the page, and is mixed when only some are ticked",
        ))
        .adapts_to(
            "i18n-routing",
            "`<Link>`'s example passes the locale to the route helper",
        )
        .adapts_to(
            "middleware",
            "a test in `src/pages/mod.rs` holds a region and a write that name one key",
        )
    }

    fn contribute(&self, project: &Project, s: &mut Scaffold) {
        // `<Link>` is an `.rsx` component, so it is a template like any
        // other and lands beside them. With one URL per locale, its
        // example passes the locale first, as the helper asks.
        let link = if project.has("i18n-routing") {
            LINK_RSX.replace("id::path(7)", "id::path(locale, 7)")
        } else {
            LINK_RSX.to_string()
        };
        s.file("src/pages/link.rsx", link);
        // Vendored into the brocanth binary, written out here. A project
        // that has to fetch a script to finish is a project that fails on
        // a train.
        s.file("public/dpswap.min.js", dpswap_js());
        // With the middleware crate, the server half of dp-query is in
        // reach: a test that a region and a write name one key, which is
        // the whole contract dp-query matches on.
        if project.has("middleware") {
            s.at(Slot::PagesItems).block(QUERY_TESTS_RS);
        }
    }
}

/// The test the middleware adaptation writes into `src/pages/mod.rs`.
const QUERY_TESTS_RS: &str = r#"
/// dp-query's contract: a region lists its keys in `dp-key`, a write lists
/// the keys it changed in `DP-Invalidate`, and the browser refetches each
/// region that holds one. Both halves spell a key with one type.
#[cfg(test)]
mod query_tests {
    use brocanth_middleware::dp::{Directive, Key, Refetch, Region};

    fn attr(pairs: &[(&'static str, String)], name: &str) -> Option<String> {
        pairs
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, v)| v.clone())
    }

    #[test]
    fn a_write_invalidates_the_region_that_holds_its_key() {
        let posts = Key::new("posts").expect("a key");
        let region = Region::new("posts", "/")
            .key(posts.clone())
            .refetch(Refetch::FOCUS);
        let page = region.attrs();
        assert_eq!(attr(&page, "dp-trigger").as_deref(), Some("dp:refetch"));
        let held = attr(&page, "dp-key").expect("the region's keys");

        let write = Directive::swap().invalidate(posts);
        let named = attr(&write.headers(), "dp-invalidate").expect("the header");
        assert!(
            named.split(", ").any(|k| held.split(' ').any(|h| h == k)),
            "the write names a key the region holds: {named} / {held}"
        );
    }
}
"#;

/// The script as the project serves it: dp-swap, then one line that sets
/// header mode, then dp-morph, the merge `dp-swap="morph"` asks for, then
/// dp-query, which refetches a region when it may be stale, then
/// dp-window, which scrolls a `<table data-table-window>`. One file, so
/// the layout loads one script and a project that copies the file gets
/// all five.
///
/// dp-window is here and not in a page's own `<script>`: a page reached by
/// a `dp-boost` click runs no `<script>` of its body, and the layout's
/// script stays loaded across visits and picks up a table a swap brings
/// in (docs/tanstack.md §23, T99). On a page with no such table it does
/// nothing.
///
/// dp-swap's default asks for `<url>/_fragment.html`, a prerendered file a
/// static site has and this server does not: every boosted click got a 404
/// and fell back to a full load. In header mode dp-swap asks for the page's
/// own URL with `DP-Partial`, which `Ctx::partial_depth` reads. The admin
/// sets the same mode for the same reason.
fn dpswap_js() -> String {
    format!(
        "{DPSWAP_JS}{DPSWAP_HEADER_MODE}{}{}{}",
        brocanth_middleware::scaffold::DP_MORPH,
        brocanth_middleware::scaffold::DP_QUERY,
        brocanth_middleware::scaffold::DP_WINDOW
    )
}

/// The line that turns on header mode.
const DPSWAP_HEADER_MODE: &str = "dpswap.configure({fragmentMode:\"header\"});\n";

/// The static files, embedded: a proc macro that puts the files themselves
/// in the binary. Either child that has files to serve asks for it.
fn assets_crate() -> Dep {
    Dep::brocanth("brocanth-assets")
}

/// `partial_depth` with partial navigation: read from `DP-Partial`.
const PARTIAL_DEPTH_HEADER: &str = r#"impl Ctx {
    /// How many layout layers the client already holds, from `DP-Partial`.
    /// `html!` asks it, and leaves out that many layouts, counted from the
    /// root.
    ///
    /// A navigation inside a section sends the section's contents and not
    /// the document around them. dp-swap sends the number; the header is
    /// absent on a first load, for a crawler, and whenever JavaScript is
    /// off, and then this is zero and the whole document goes out.
    ///
    /// `true` is dp-swap's word for "a fragment, I did not count", which is
    /// one layer. Anything that does not parse is zero: a client that cannot
    /// say what it holds gets everything, which is always correct and only
    /// slower.
    pub fn partial_depth(&self) -> u32 {
        match self.header("dp-partial") {
            None => 0,
            Some("true") => 1,
            Some(value) => value.parse().unwrap_or(0),
        }
    }
}

/// A rendered page, marked as varying on `DP-Partial`.
///
/// One URL answers with the whole document or with a fragment, chosen by
/// that header, so a cache that ignored it could hand a fragment to a first
/// load. `Vary` tells every cache to key on it.
fn page_response(body: String) -> Response {
    Response::ok(body).with_header("vary", "DP-Partial")
}
"#;

/// `partial_depth` without partial navigation: always the whole document.
const PARTIAL_DEPTH_NONE: &str = r#"impl Ctx {
    /// How many layout layers the client already holds. `html!` asks it.
    ///
    /// Always zero: nothing here sends a partial request, so every page
    /// goes out whole. `brocanth add rsx-htmx` reads `DP-Partial` here.
    pub fn partial_depth(&self) -> u32 {
        0
    }
}

/// A rendered page. Every load is the whole document, so it varies on
/// nothing.
fn page_response(body: String) -> Response {
    Response::ok(body)
}
"#;

/// `src/plugins/static_files/mod.rs`: the files in `assets/` and `public/`,
/// answered before the router as a server wrap.
const STATIC_FILES_RS: &str = r##"//! The static files, before the router: a server wrap.
//!
//! Not a page, and not routed. A page returns a `Response` whose body is a
//! `String`, which a font is not, so a static file answers before the router
//! is consulted and never touches the page contract. `src/plugins/mod.rs`
//! composes this wrap with any other.

use crate::plugins::{Answer, Handler, ServerWrap};

/// Names this wrap in `src/plugins/mod.rs`.
pub struct StaticFiles;

impl ServerWrap for StaticFiles {
    fn wrap(app: &std::sync::Arc<crate::app::App>, next: Handler) -> Handler {
        let _ = app;
        std::sync::Arc::new(move |request: brocanth_server::Request| -> Answer {
            match serve_asset(&request) {
                Some(file) => Box::pin(std::future::ready(file)),
                None => next(request),
            }
        })
    }
}

/// The file a request named, or `None` to let the router answer.
///
/// Checked before the route table, which is also the order of surprise: a
/// page at the same path as a file would be shadowed, and a path under
/// `/assets` or `/public` is not a route anybody writes by hand.
fn serve_asset(request: &brocanth_server::Request) -> Option<brocanth_server::Response> {
    if !matches!(
        request.verb,
        brocanth::routing::Verb::Get | brocanth::routing::Verb::Head
    ) {
        return None;
    }
    let asset = crate::assets::lookup(&request.path)?;

    // The ETag is the content hash, so it is strong and a match means the
    // bytes are identical. 304 is the whole point of serving `public/`
    // without a fingerprint in the name.
    if request.header("if-none-match") == Some(asset.etag) {
        return Some(
            brocanth_server::Response::new(304, asset.content_type, &[][..])
                .with_header("etag", asset.etag)
                .with_header("cache-control", asset.cache_control()),
        );
    }

    Some(
        brocanth_server::Response::new(200, asset.content_type, asset.body)
            .with_header("etag", asset.etag)
            .with_header("cache-control", asset.cache_control()),
    )
}
"##;

/// The `## Views` section of `AGENTS.md`, written only when there are views.
const AGENTS_VIEWS_MD: &str = r#"
## Views

The markup for a route is a `.rsx` file **next to the page that renders it**:
`src/pages/index.rsx` beside `src/pages/index.rs`. There is no second tree and
nothing to register -- `rsx::load_dir!("src/pages")` in `src/pages/mod.rs`
compiles them all into the binary. One file is one module, under `views`, so
`index.rsx` is `views::index` and `users/[id].rsx` is `views::users::_id_`.

### Layouts

`layout.rsx` wraps every page in its directory **and every directory below**,
and a page never names it: which layout wraps a page is a property of where
the page is. That is the Crystal page_router's rule for `layout.cr`.

They stack root to leaf, and **the chain is not written down anywhere**.
`html!` is a macro: it knows which file it was written in, walks up to
`src/`, and wraps the page in every `layout.rsx` it passes. So
`src/pages/users/layout.rsx` wraps the pages under `users/` inside the root
layout, and deleting that file removes exactly that layer with no other edit.

Every page uses the same import and the same call, whatever directory it is
in. Do not add a chain of your own; if a page is wrapped wrongly, the
directory tree is what to change.

A layout takes `children: Element`, and may also take `layout: &str`, which
`html!` fills with the URL prefix that layout covers. It also fills the
request values a module gives a layout -- `meta`, `lang`, `locale`,
`switch` -- when the layout declares them, and no other parameter, because
it cannot know what another one would mean. A value every page shares
comes from a `const` -- the root layout reads `pages::TITLE` that way. A
value belonging to one request belongs on the page component, which the
handler builds and which already has the context.

For a fragment that is not a document -- an htmx swap, a partial -- call
`render` instead of `html!`: the same thing with no shell.

**Adding a `layout.rsx` where there was none does not rebuild anything**,
because nothing referenced the file yet. Run `touch src/pages/mod.rs` after
creating one. Editing or deleting an existing layout is noticed.

A component is a function returning `Element`. Its parameters are its contract
with the handler, and a caller fills them as struct fields, so a field the
component does not declare is a compile error rather than a blank in the page.
A parameter of type `Element` receives children, which is all a layout is.

Reach a template from a handler with `html!`, and with nothing else:

```rust
pub fn handle(_ctx: &mut Ctx) -> Result<impl IntoResponse, Error> {
    html!(ctx, views::index::Index { title: TITLE })
}
```

It returns the handler's own `Result`, so there is no `Ok(..)` to write and a
template that bails propagates with `?`. For another status or a header,
compose with the other return shapes: `Ok((html!(ctx, tpl)?, 404))`.

Adding a page with markup is two files in one directory -- `<name>.rs` and
`<name>.rsx` -- and nothing else anywhere. Neither needs a line in
`src/pages/mod.rs`, because the directory is the registry.

Not every response is a page. A redirect is `Response::empty(303)` with a
header and no template anywhere near it.

An interpolated value is escaped on the way out. Templates are read at
**compile** time, so an edit needs a rebuild, and a template that does not
parse is a build failure on its own line rather than a 500.
"#;

/// The static file rules, for a project that has files to serve.
const AGENTS_ASSETS_MD: &str = r#"
## Static files

Two directories, and the difference matters. `assets/` is **fingerprinted**:
`site.css` is published at `/css/site.<hash>.css` and cached for a year.
`public/` is served **verbatim**, for names that cannot move -- `robots.txt`,
`favicon.ico`, anything linked to from outside.

Never write either URL by hand. `crate::assets::url("css/site.css")` takes the
logical path and returns the published one, and a name nothing publishes
panics there rather than 404ing in a browser.

A basename starting with `_` is an input and is never published, which is what
`assets/css/_tailwind.css` is.

Both directories are embedded in the binary. **Adding a file where there was
none does not rebuild anything**; run `touch src/assets.rs` after creating one.
"#;

/// The partial navigation contract, for a project that asked for it.
const AGENTS_PARTIAL_MD: &str = r##"
## Partial navigation

Link to a route with the `Link` component, never a bare `<a>`:

```
<Link to={&crate::pages::routes::users::id::path(7)}>User 7</Link>
```

`to` takes what a route helper returns, so a link to a route that does not
exist is a compile error. It renders a real `<a href>` with `dp-boost` on it,
so the page still works with no JavaScript.

A layout marks what a swap may replace with `dp-layout={layout}`, on the
element wrapping **exactly** the children. Anything inside that element is
replaced with them, so a sidebar or a scroll position belongs outside it.

A request carrying `DP-Partial: n` drops the outermost `n` layouts, and
`html!` resolves that into a `match` over the chain. A handler never reads the
header and never changes for it.

### Replace or morph

A swap replaces the target's children by default: every node in it is new.
That is right for a page change and for content the user does not touch.

Add `dp-swap="morph"` when the target holds state the user made: a form
that re-renders with its errors, a search box above live results, a list
with an open `<details>`, a scrolled panel. A morph merges the response into
the live nodes, so focus, the caret, typed values, open `<details>` and
scroll positions stay. The handler sends the same HTML either way.

- Give an `id` to each element that can move or be inserted before another
  (list rows, cards). Without one, a node matches by its position.
- `dp-morph-reset` on a field makes the server's value win over what the
  user typed (clear a box after a send).
- `dp-morph-skip` on an element leaves its subtree alone (a map or an editor
  a script built).
- A morph runs no `<script>` from the response, as a replace runs none.
- An out-of-band element with an `id` and `dp-swap-oob="morph"`
  (`Oob::morph`) merges into the element with that id, in a `dp-get` or a
  `dp-post` response.

### Regions that stay fresh

`public/dpswap.min.js` also carries dp-query. A region is an element with an
`id`, a URL and keys, the cache tag names of what it shows:

```
<section id="inbox" dp-get="/inbox" dp-select="#inbox > *" dp-trigger="dp:refetch"
         dp-swap="morph" dp-key="messages" dp-refetch="focus every:60s">
```

`brocanth_middleware::dp::Region` writes these attributes. dp-query
refetches the region when the tab shows again, when the browser goes back
online, on the interval, and when a write answers with
`DP-Invalidate: messages` (`Directive::swap().invalidate(key)`; with a route
cache, `brocanth_cache::dp::invalidate`, which drops the stored pages first).

- Prefer an `Oob` fragment in the write's response, then an invalidation,
  then `Directive::Refresh`.
- Never poll under 5 s, and add no JSON endpoint for a region.
- A region the user is typing in is not refetched until focus leaves it.
- A `dp-get` on a `<form>` sends the form's fields as the query, as the
  same form does with no script.
- A write's keys also reach the user's other tabs on this site, which
  refetch the regions that hold them.
- With the `realtime-sse` module, `dp-live="/realtime/events"` on `<html>`
  (or on the element around the live regions) follows the topics of their
  keys: `messages` is `messages/*`, `messages:7` is `messages/7`. Each
  topic must pass `authorise` in `src/plugins/realtime/authorise.rs`, or
  the server refuses the whole stream.
"##;

/// The CSS build, for a project with Tailwind.
const AGENTS_CSS_MD: &str = r#"
## CSS

```
brocanth css         # the CSS build; -W rebuilds on each change
```

The stylesheet is embedded, so a new one is a new binary. `css` rewrites
`src/assets.rs` to say so, which is what makes cargo notice.
"#;

// -- what the templates are -------------------------------------------------

/// The templates and the bridge to them: what `rsx` adds to
/// `src/pages/mod.rs`, written into [`Slot::PagesRenderers`].
const PAGES_RSX_RS: &str = r##"/// Every template in this application.
///
/// The `.rsx` files sit next to the pages they render -- `index.rsx` beside
/// `index.rs` -- and `load_dir!` compiles the tree while this crate is being
/// compiled. Nothing is read from disk when a request arrives, and a template
/// that does not parse is a compile error on its own line.
///
/// A module of their own, because `load_dir!` emits a `pub mod index` for
/// `index.rsx` and `pages!` emits one for `index.rs`: unnested they collide.
/// The path is relative to the package root and not to this file, because a
/// proc macro cannot learn where it was written on stable Rust.
///
/// A file whose name is not an identifier gets the nearest one: `[id].rsx` is
/// `views::users::_id_`.
pub mod views {
    rsx::load_dir!("src/pages");
}

/// Renders a page inside the layouts that cover it.
///
/// `layout.rsx` wraps every page in its directory and in every directory
/// below it, and they stack from the root down. A page never names one,
/// because which layout covers a page is a property of where the page is --
/// the rule Crystal's page_router uses for `layout.cr`.
///
/// The macro reads that off the directory tree at compile time: it knows
/// which file it was written in, walks up to `src/`, and wraps the page in
/// every `layout.rsx` it passes. Add one to a directory and every page under
/// it is wrapped, with nothing to register and no chain to keep in step.
///
/// Re-exported here so a page imports it from the same place as everything
/// else it uses, and so the layout rule lives beside the route table rather
/// than in a crate name.
pub use brocanth_pages::html;

/// The URL prefix a layout covers, for a layout under a parameter.
///
/// `html!` passes a layout the prefix it wraps, which is the marker dp-swap
/// reads to work out how much of a page two URLs share. A directory named
/// after a parameter has no prefix of its own until a request arrives, so
/// the macro hands this function the template and the request fills it:
/// `/{section}` under `/alpha/card-2` is `/alpha`.
///
/// Called only from the expansion, and only for a layout that sits under a
/// parameter. A marker reading `/[section]` would be the same string on
/// every section, and the client would conclude that two pages share a
/// layer they do not.
/// `allow(dead_code)`: `html!` emits a call to this only for a layout that
/// defines an `Oob` component, and no scaffolded layout does. It is here
/// for the first one that needs it, which is the same reason the request
/// readers on `Ctx` carry the attribute.
#[allow(dead_code)]
pub fn prefix(ctx: &Ctx, template: &str) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let Some(close) = rest[open..].find('}') else {
            break;
        };
        // A parameter the router did not match cannot happen: this template
        // is built from the directory the route was read out of, so the
        // name is one the pattern declares.
        out.push_str(ctx.param(&rest[open + 1..open + close]).unwrap_or_default());
        rest = &rest[open + close + 1..];
    }
    out.push_str(rest);
    out
}

/// A partial, and the replacements for the chrome it left behind.
///
/// A layout the client keeps is a layout this answer does not contain, which
/// is the point of asking for a partial and the reason its chrome goes
/// stale: the sidebar still marks the section you came from. A layout that
/// has something to correct defines `Oob` beside its `Layout`, and `html!`
/// renders one per skipped layer and passes them here.
///
/// They lead, because the static version of this writes them that way. The
/// client reads the whole body before it swaps anything, so the order is a
/// convention rather than a requirement, and one convention is better than
/// two.
/// `allow(dead_code)`: `html!` emits a call to this only for a layout that
/// defines an `Oob` component, and no scaffolded layout does. It is here
/// for the first one that needs it, which is the same reason the request
/// readers on `Ctx` carry the attribute.
#[allow(dead_code)]
pub fn render_with(
    out_of_band: Vec<String>,
    content: impl rsx::Template,
) -> Result<Response, Error> {
    let mut body = out_of_band.concat();
    body.push_str(&content.render_to_string()?);
    Ok(page_response(body))
}

/// One skipped layout's replacement chrome, rendered on its own.
///
/// `html!` calls this once per layer it left out, and `render_with` puts
/// the results in front of the page. A function here rather than a call to
/// `rsx::Template` inside the macro: the other two renders already come
/// back through this file, and the macro naming one engine was the reason
/// a project could have only that engine.
/// `allow(dead_code)`: `html!` emits a call to this only for a layout that
/// defines an `Oob` component, and no scaffolded layout does. It is here
/// for the first one that needs it, which is the same reason the request
/// readers on `Ctx` carry the attribute.
#[allow(dead_code)]
pub fn render_oob(content: impl rsx::Template) -> Result<String, Error> {
    Ok(content.render_to_string()?)
}

/// A page with no layout at all: a fragment, a partial, an htmx swap.
///
/// What `html!` expands into, once it has wrapped the page, so this is also
/// the escape hatch -- name a layout by hand and pass it here.
///
/// It returns the handler's own `Result` rather than a value, so a template
/// that bails propagates with `?` instead of turning into a blank 200. For
/// another status or a header, compose with the forms above:
/// `Ok((html!(ctx, tpl)?, 404))`, or `Ok(html!(ctx, tpl)?.with_header("x-kind", "page"))`.
///
/// Deliberately a function and not `impl<T: rsx::Template> IntoResponse for T`.
/// `()`, `Option<T>` and `Vec<T>` are templates, so a blanket impl overlaps
/// the ones above and does not compile -- and an `into_response` that cannot
/// fail would have to swallow a render error. A blanket impl could not apply
/// a layout either, since it would not know which page it was rendering.
pub fn render(content: impl rsx::Template) -> Result<Response, Error> {
    // `render_to_string` builds into its own String, so a page that fails
    // half way through its layout leaves nothing behind. There is no partial
    // body to take back, which is the property the rest of this file is
    // built on.
    Ok(page_response(content.render_to_string()?))
}
"##;

fn layout_rsx(p: &Project) -> String {
    let mut head = String::new();
    if p.has("rsx-tailwind") {
        // `assets::url`, never the path by hand: the published name carries
        // a content hash, so writing it would be writing a name that changes
        // every time the stylesheet does.
        head.push_str(
            "            <link rel=\"stylesheet\" href={crate::assets::url(\"css/site.css\")}>\n",
        );
    }
    if p.has("rsx-htmx") {
        head.push_str(
            "            <script src={crate::assets::url(\"dpswap.min.js\")} defer></script>\n",
        );
    }
    // The feed, for a reader that finds it from any page. A path from the
    // root: a reader resolves it against the page.
    if p.has("feed") {
        head.push_str(
            "            <link rel=\"alternate\" type=\"application/atom+xml\" title={TITLE} href=\"/feed.xml\">\n",
        );
    }
    let body_class = if p.has("rsx-tailwind") {
        " class=\"min-h-screen bg-white text-slate-900\""
    } else {
        ""
    };
    let main_open = if p.has("rsx-htmx") {
        // The marker dp-swap walks. It wraps exactly this layout's children
        // and nothing else, which is what lets the client find the deepest
        // layer both documents share.
        "<main dp-layout={layout} id=\"outlet\">"
    } else {
        "<main>"
    };
    // The element the flash hook draws its messages into. Outside `<main>`,
    // so a partial swap of the page leaves it alone.
    let flash = if p.has("flash") {
        "            <div id=\"flash\" role=\"status\"></div>\n"
    } else {
        ""
    };
    let meta = p.has("meta");
    let layout = if meta { LAYOUT_META_RSX } else { LAYOUT_RSX };
    let mut params = String::new();
    if p.has("rsx-htmx") {
        params.push_str("layout: &str, ");
    }
    // `<html lang>` follows the request: `html!` fills `lang` with
    // `ctx.lang()` (docs/i18n-urls.md, U11). With `meta`, the head already
    // carries the language.
    let lang = p.has("i18n") && !meta;
    if lang {
        params.push_str("lang: &str, ");
    }
    // With one URL per locale, the home link carries the locale, and the
    // header offers the same page in each locale.
    let routing = p.has("i18n-routing");
    if routing {
        params.push_str("locale: Locale, switch: &[(&str, String)], ");
    }
    let layout = layout
        .replace(
            "@USE@",
            if routing {
                "use crate::pages::{routes, TITLE};\nuse crate::plugins::i18n::Locale;\n"
            } else {
                "use crate::pages::TITLE;\n"
            },
        )
        .replace("@LANG@", if lang { "{lang}" } else { "\"en\"" })
        .replace(
            "@HEADER@",
            if routing {
                HEADER_ROUTING_RSX
            } else {
                "<header><a href=\"/\">{TITLE}</a></header>"
            },
        )
        .replace("@FLASH@\n", flash)
        .replace("@HEAD@\n", &head)
        .replace("@BODY_CLASS@", body_class)
        .replace("@MAIN@", main_open)
        .replace("@PARAMS@", &params);
    wrap_signature(&layout)
}

/// `pub fn Layout(..)` with one parameter per line when the one-line form
/// passes 100 columns, as rustfmt writes a Rust signature. `html!` reads a
/// parameter list over several lines.
fn wrap_signature(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        let wrapped = line
            .strip_prefix("pub fn Layout(")
            .filter(|_| line.trim_end().len() > 100)
            .and_then(|rest| rest.split_once(") -> Element {"));
        let Some((params, after)) = wrapped else {
            out.push_str(line);
            continue;
        };
        out.push_str("pub fn Layout(\n");
        let (mut depth, mut start) = (0usize, 0usize);
        let mut split = Vec::new();
        for (at, c) in params.char_indices() {
            match c {
                '(' | '[' => depth += 1,
                ')' | ']' => depth = depth.saturating_sub(1),
                ',' if depth == 0 => {
                    split.push(params[start..at].trim());
                    start = at + 1;
                }
                _ => {}
            }
        }
        split.push(params[start..].trim());
        for param in split.into_iter().filter(|p| !p.is_empty()) {
            out.push_str(&format!("    {param},\n"));
        }
        out.push_str(&format!(") -> Element {{{after}"));
    }
    out
}

/// The root layout's header with `i18n-routing`: the home page in this
/// locale, and a language switcher. Plain links, not `<Link>`: a switch
/// changes `<html lang>` and the header itself, which a partial swap keeps.
const HEADER_ROUTING_RSX: &str = r#"<header>
                <a href={routes::root::path(locale)}>{TITLE}</a>
                <nav aria-label="Language">
                    for (tag, href) in switch {
                        <a href={href} hreflang={tag} lang={tag}>{tag}</a>
                    }
                </nav>
            </header>"#;

const LAYOUT_RSX: &str = r#"// The document every page in this directory, and every directory below it,
// is rendered inside. A page never names it: which layout wraps a page is a
// property of where the page is, which is the rule the Crystal page_router
// uses for layout.cr.
//
// A layout is an ordinary component with a parameter of type `Element`.
// `html!` fills `children`, and the few values of the request a layout may
// declare (`layout`, `lang`, `locale`, `switch`); it cannot know what any
// other parameter would mean. A value every page shares comes from a const,
// as the title does here; a value belonging to one request belongs on the
// page component, which the handler builds and which already has the
// context.

@USE@
pub fn Layout(@PARAMS@children: Element) -> Element {
    <!DOCTYPE html>
    <html lang=@LANG@>
        <head>
            <meta charset="utf-8">
            <meta name="viewport" content="width=device-width, initial-scale=1">
            <title>{TITLE}</title>
@HEAD@
        </head>
        <body@BODY_CLASS@>
            @HEADER@
@FLASH@
            @MAIN@{children}</main>
        </body>
    </html>
}
"#;

/// The root layout with the `meta` module: the page's head, not one title.
const LAYOUT_META_RSX: &str = r#"// The document every page in this directory, and every directory below it,
// is rendered inside. A page never names it: which layout wraps a page is a
// property of where the page is, which is the rule the Crystal page_router
// uses for layout.cr.
//
// `meta` is the page's head, which `html!` fills with `ctx.head()`: the
// title, the description and the share tags the page set with
// `ctx.meta()`, and the `[meta]` settings for what it left out. `{! meta }`
// writes the tags unescaped because they are markup; every value inside
// them is escaped already. Only the layout that writes `<head>` asks for
// `meta`.

use brocanth_meta::Head;

@USE@
pub fn Layout(@PARAMS@meta: &Head, children: Element) -> Element {
    <!DOCTYPE html>
    <html lang={meta.lang_tag()}>
        <head>
            <meta charset="utf-8">
            <meta name="viewport" content="width=device-width, initial-scale=1">
            <title>{meta.title()}</title>
            {! meta }
@HEAD@
        </head>
        <body@BODY_CLASS@>
            @HEADER@
@FLASH@
            @MAIN@{children}</main>
        </body>
    </html>
}
"#;

/// `<Link>`: an anchor that swaps instead of reloading.
///
/// An ordinary `<a href>` first, enhanced second. With JavaScript off, with
/// a crawler, or on the first load of any page, it is a link and the browser
/// does what it always did. dp-swap turns it into a partial navigation only
/// where it can.
///
/// `to` takes what the route helpers return, so a link to a route that does
/// not exist does not compile -- `routes::users::id::path(7)`, never a
/// string. That is Crystal page_router's `UserPage.path(123)`.
const LINK_RSX: &str = r#"// An anchor that swaps instead of reloading the document.
//
// Written as a real <a href> and enhanced afterwards. With JavaScript off,
// to a crawler, and on the first load of any page it is a link and the
// browser does what it always did -- which is why `to` is required and why
// there is no version of this that renders a <span> with a click handler.
//
// `to` takes what the route helpers return:
//
//     <Link to={routes::users::id::path(7)}>User 7</Link>
//
// never a string. A route that does not exist is then a compile error
// rather than a 404 somebody finds later.

pub fn Link(to: &str, children: Element) -> Element {
    <a href={to} dp-boost>{children}</a>
}
"#;

/// The layout one directory down, to show that they stack.
fn users_layout_rsx(p: &Project) -> String {
    let mut params = String::new();
    let mut mark = "";
    if p.has("rsx-htmx") {
        params.push_str("layout: &str, ");
        mark = " dp-layout={layout}";
    }
    // With one URL per locale, the home link carries the locale: `html!`
    // fills `locale` with `ctx.locale()`.
    let (uses, home) = if p.has("i18n-routing") {
        params.push_str("locale: Locale, ");
        (
            "use crate::pages::routes;\nuse crate::plugins::i18n::Locale;\n\n",
            "{routes::root::path(locale)}",
        )
    } else {
        ("", "\"/\"")
    };
    USERS_LAYOUT_RSX
        .replace("@USE@", uses)
        .replace("@HOME@", home)
        .replace("@PARAMS@", &params)
        .replace("@MARK@", mark)
}

const USERS_LAYOUT_RSX: &str = r#"// Wraps every page under src/pages/users/, inside the root layout rather
// than instead of it. Nothing declares the stacking: `html!` reads it off
// the directory tree.
//
// `layout` is the URL prefix this layout covers, filled in by `html!`, and
// `dp-layout` is the marker dp-swap walks to find the deepest layer two
// pages share. It goes on the element wrapping exactly the children and
// nothing else: anything inside it is replaced along with them, so a
// sidebar in here would lose its scroll position on every navigation.

@USE@pub fn Layout(@PARAMS@children: Element) -> Element {
    <section class="users">
        <nav><a href=@HOME@>home</a></nav>
        <div@MARK@>{children}</div>
    </section>
}
"#;

fn index_rsx(p: &Project) -> String {
    let htmx = p.has("rsx-htmx");
    let mut uses = String::new();
    if htmx {
        uses.push_str("use crate::pages::views::link::Link;\n");
    }
    // With one URL per locale, a link is built by the route helper, which
    // takes the locale first: a link that forgets it does not compile.
    let routing = p.has("i18n-routing");
    if routing {
        uses.push_str("use crate::pages::routes;\nuse crate::plugins::i18n::Locale;\n");
    }
    if !uses.is_empty() {
        uses.push('\n');
    }
    let (about, user) = match (htmx, routing) {
        (false, false) => (
            "<a href=\"/about\">/about</a>",
            "<a href=\"/users/7\">/users/7</a>",
        ),
        (true, false) => (
            "<Link to=\"/about\">/about</Link>",
            "<Link to={&crate::pages::routes::users::id::path(7)}>User 7</Link>",
        ),
        (false, true) => (
            "<a href={routes::about::path(locale)}>{routes::about::path(locale)}</a>",
            "<a href={routes::users::id::path(locale, 7)}>{routes::users::id::path(locale, 7)}</a>",
        ),
        (true, true) => (
            "<Link to={&routes::about::path(locale)}>{routes::about::path(locale)}</Link>",
            "<Link to={&routes::users::id::path(locale, 7)}>User 7</Link>",
        ),
    };
    INDEX_RSX
        .replace("@USE@", &uses)
        .replace("@PARAMS@", if routing { ", locale: Locale" } else { "" })
        .replace("<a href=\"/about\">/about</a>", about)
        .replace("<a href=\"/users/7\">/users/7</a>", user)
}

const INDEX_RSX: &str = r#"@USE@// The page, and only the page. The document around it is layout.rsx, and
// this file does not know it exists.

pub fn Index(title: &str@PARAMS@) -> Element {
    <h1>{title}</h1>
    <p>
        This file is <code>src/pages/index.rsx</code>, beside the handler
        in <code>index.rs</code>, and it is compiled into the binary. Edit it
        and cargo rebuilds; break it and the build stops on the line you broke.
    </p>
    <p>
        An interpolated value is escaped on the way out, always. Writing
        markup verbatim needs a different and greppable hole, so an injection
        is something you can search for rather than something you have to
        remember.
    </p>
    <ul>
        <li><a href="/about">/about</a></li>
        <li><a href="/users/7">/users/7</a></li>
    </ul>
}
"#;

const ABOUT_RSX: &str = r#"// The parameters are this page's contract with its handler. Rename one and
// src/pages/about.rs stops compiling, which is the point.

pub fn About(title: &str, verb: &str, path: &str) -> Element {
    <h1>About</h1>
    <p>
        You asked for <code>{verb} {path}</code>. This page answers GET
        and nothing else, so a DELETE to it is a 405 carrying
        an <code>Allow</code> header rather than a 404.
    </p>
    <p>The shell around this is <code>src/pages/layout.rsx</code>, which {title} shares with every page.</p>
}
"#;

const USER_RSX: &str = r#"// Two layouts wrap this one: the root, and users/layout.rsx beside it.
// Neither is named here or anywhere else -- `html!` reads the directory
// tree. Delete users/layout.rsx and this page is wrapped in one.

pub fn User(id: u64) -> Element {
    <h1>User {id}</h1>
    <p>
        The <code>id</code> came out of the path. A component takes typed
        parameters, so this one is a <code>u64</code> the whole way
        from <code>src/pages/users/[id].rs</code>, never a string that
        might not be a number.
    </p>
}
"#;

// -- tailwind ----------------------------------------------------------------

/// `src/assets.rs`: two directories, embedded.
const ASSETS_RS: &str = r#"//! Every static file this binary serves.
//!
//! Two directories, two rules. `assets/` is **fingerprinted** -- `site.css`
//! is published at `/css/site.<hash>.css`, so it can be cached forever and a
//! new build invalidates it by having a different name. `public/` is served
//! **verbatim**, because `robots.txt`, `favicon.ico` and anything linked to
//! from outside must keep the name they were given.
//!
//! Write a reference with `assets::url`, never by hand:
//!
//! ```ignore
//! <link rel="stylesheet" href={assets::url("css/site.css")}>
//! ```
//!
//! A name nothing publishes panics there rather than 404ing in a browser.
//!
//! Embedded, like the templates and the route table, so `serve` works from
//! any directory and nothing can go missing after the build passed. A file
//! added where there was none needs `touch src/assets.rs`, because nothing
//! referenced it yet.

brocanth_assets::assets!("assets", "public");
"#;

/// dp-swap, the client half of partial navigation.
///
/// Embedded rather than fetched: `brocanth create` has to finish on a
/// machine with no network, and a scaffold that sometimes leaves a file out
/// is worse than a binary a few kilobytes larger. See `vendor/README.md`.
const DPSWAP_JS: &str = include_str!("../../vendor/dpswap.min.js");

/// The input of the CSS build. Never published: the leading underscore is
/// the mark `assets!` reads for a file that is bundled into another.
const TAILWIND_CSS: &str = r#"/* The input of the CSS build. Never published.
 *
 * The leading underscore marks an input: a file that is bundled into another
 * and that `assets!` must not publish on its own. The build reads this file
 * and writes assets/css/site.css, which is the one that ships:
 *
 *     brocanth css          # once, minified
 *     brocanth css -W       # again on each change
 */

@import "tailwindcss";

/* Where the class names are.
 *
 * Tailwind resolves each path against this stylesheet and keeps its automatic
 * detection on as well. These are explicit for two reasons: `.rsx` is not an
 * extension Tailwind knows, and an explicit glob states the contract.
 */

/* The templates. A .rsx file is Rust with an HTML-shaped body. */
@source "../../src/pages/**/*.rsx";

/* Plain Rust holds class names too -- a helper that builds a class string,
 * or a handler choosing one. */
@source "../../src/**/*.rs";
"#;

/// Written so the first `cargo build` works before anyone has run node.
///
/// Without it `assets::url("css/site.css")` names a file nothing publishes,
/// and a brand-new project would fail on its first request with a message
/// about an asset rather than about node. depoth's build script writes
/// placeholders for the same reason.
const SITE_CSS_PLACEHOLDER: &str = "/* Written by `brocanth create` so the \
                                    first build works.\n   `brocanth css` \
                                    replaces it with the real one. */\n";

/// `src/commands/css.rs`: the CSS build, as a subcommand of this project.
///
/// A shell script was the obvious thing and the wrong one. The project
/// already has a command line whose subcommands register themselves at link
/// time, so the build belongs there: it gets `--help` for free, it is found
/// by `brocanth --help` beside `serve`, and it is Rust that a reader can
/// change without leaving the language the rest of the project is in.
const CSS_RS: &str = r##"//! `css` -- build assets/css/site.css from assets/css/_tailwind.css.
//!
//!     brocanth css          once, minified
//!     brocanth css -W       again on each change
//!
//! Ordinary project code, like `serve`: rename it, give it more flags, or
//! delete it. It is here rather than in a shell script because this project
//! already has a command line, and a second way to run things is a second
//! thing to keep in step.
//!
//! The Tailwind CLI comes out of `node_modules` and there is no fallback to
//! `npx`. A fallback downloads some other version and hides the one fact
//! worth knowing, which is that nobody ran `npm install`.

use std::path::Path;
use std::process::Command as Child;

use brocanth_command::{anyhow, clap, cmd, Command, Context};

/// Build the stylesheet from the Tailwind input.
#[cmd]
#[derive(clap::Args)]
pub struct Css {
    /// Rebuild on each change instead of once.
    #[arg(short = 'W', long)]
    pub watch: bool,
}

const INPUT: &str = "assets/css/_tailwind.css";
const OUTPUT: &str = "assets/css/site.css";
const CLI: &str = "node_modules/.bin/tailwindcss";

impl Command for Css {
    fn run(self, ctx: &mut Context) -> anyhow::Result<()> {
        // The project root and not the working directory: `brocanth css`
        // runs from wherever you happen to be, and every path below is
        // written relative to the project.
        let root = ctx.root();
        let cli = root.join(CLI);
        if !cli.is_file() {
            anyhow::bail!(
                "the Tailwind CLI is absent at {}\n       run `npm install` in {} first",
                cli.display(),
                root.display()
            );
        }

        let mut child = Child::new(&cli);
        child
            .current_dir(root)
            .args(["--input", INPUT, "--output", OUTPUT]);
        if self.watch {
            child.arg("--watch");
        } else {
            child.arg("--minify");
        }

        let status = child.status()?;
        if !status.success() {
            // No message beyond this: the CLI has already written its own
            // on the stderr this process inherited.
            anyhow::bail!("the Tailwind CLI failed");
        }

        // `--watch` only ever returns when it was interrupted, and the
        // output it leaves behind is whatever the last change produced.
        // Checking it, or touching the module below, would both be about a
        // build that is over.
        if self.watch {
            return Ok(());
        }

        let written = root.join(OUTPUT);
        let bytes = std::fs::metadata(&written)?.len();
        if bytes == 0 {
            anyhow::bail!("the build wrote no CSS to {}", written.display());
        }

        touch(&root.join("src/assets.rs"))?;
        println!("built {OUTPUT} ({bytes} bytes)");
        Ok(())
    }
}

/// Make cargo notice a stylesheet it has already compiled in.
///
/// The CSS is embedded at compile time, so a new one is a new binary, and
/// nothing rebuilds until the module that embeds it looks newer than the
/// artefact. Rewriting its own bytes is the portable way to say so: there is
/// no `utimes` in `std`, and a dependency for one call is not worth it.
fn touch(path: &Path) -> anyhow::Result<()> {
    let same = std::fs::read(path)?;
    std::fs::write(path, same)?;
    Ok(())
}
"##;

/// The two `[tasks.*]` tables the CSS build adds to `mise.toml`.
const MISE_CSS_TASKS: &str = r#"[tasks.css]
description = "build assets/css/site.css from _tailwind.css"
run = "cargo run -- css"

[tasks."css:watch"]
description = "the same, again on each change"
run = "cargo run -- css --watch"
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_template_names_its_own_shell() {
        // The Crystal page_router's rule: which layout wraps a page is a
        // property of where the page is. `html!` reads that off the
        // directory tree, so a chain written down anywhere would be a
        // chain that can disagree with the tree.
        for template in [INDEX_RSX, ABOUT_RSX, USER_RSX] {
            assert!(
                !template.contains("<Layout"),
                "a page names its own shell:\n{template}"
            );
        }
    }

    #[test]
    fn a_boosted_click_asks_the_page_itself_with_dp_partial() {
        // dp-swap sends `DP-Partial` only in header mode; in its default
        // suffix mode it asks for `<url>/_fragment.html`, which no route
        // answers.
        assert!(
            DPSWAP_JS
                .contains(r#"fragmentMode==="header"&&l.partialDir===null&&(r[l.partialHeader]"#),
            "the vendored script changed how it sends the header"
        );
        let served = dpswap_js();
        assert!(served.starts_with(DPSWAP_JS));
        assert!(
            DPSWAP_JS.ends_with('\n')
                && served[DPSWAP_JS.len()..]
                    .starts_with("dpswap.configure({fragmentMode:\"header\"});\n"),
            "header mode, on its own line after the script"
        );
        let morph = &served[DPSWAP_JS.len() + DPSWAP_HEADER_MODE.len()..];
        assert!(
            morph.starts_with(brocanth_middleware::scaffold::DP_MORPH),
            "dp-morph, after dp-swap"
        );
        let query = &morph[brocanth_middleware::scaffold::DP_MORPH.len()..];
        assert!(
            query.starts_with(brocanth_middleware::scaffold::DP_QUERY),
            "dp-query, after dp-morph"
        );
        assert_eq!(
            &query[brocanth_middleware::scaffold::DP_QUERY.len()..],
            brocanth_middleware::scaffold::DP_WINDOW,
            "dp-window last, after dp-query"
        );
        // And the server reads it, and says the answer varies on it.
        assert!(PARTIAL_DEPTH_HEADER.contains(r#"self.header("dp-partial")"#));
        assert!(PARTIAL_DEPTH_HEADER.contains(r#""vary", "DP-Partial""#));
        assert!(!PARTIAL_DEPTH_NONE.contains("vary"));
    }

    #[test]
    fn the_renderer_block_declares_the_views_module() {
        // What a second engine copies. The `pub mod` is the whole seam:
        // `load_dir!` emits a `pub mod index` for `index.rsx` and `pages!`
        // emits one for `index.rs`, so unnested they collide.
        assert!(PAGES_RSX_RS.contains("pub mod views {"), "{PAGES_RSX_RS}");
        assert!(
            PAGES_RSX_RS.contains("rsx::load_dir!(\"src/pages\");"),
            "{PAGES_RSX_RS}"
        );
    }
}
