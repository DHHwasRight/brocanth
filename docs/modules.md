# What a module is, and where it attaches

A reader arrives here with a crate and one question: *where does it plug in?*
Today the answer is "read `create.rs` and guess". This document is the answer
written down.

It does three things. It names the **kinds** of module brocanth has, by the
seams each kind touches. It lists **every seam** that exists, every one that
is declared and unread, and every one that is missing. And it checks the
list against Rails, Django and Laravel, which have solved this three times.

The occasion is `jt`: compile-time JSON templates, a sibling of `rsx`. A
`.jt` file belongs in `src/pages` exactly as an `.rsx` file does. **There is
nowhere to say so.** `rsx` is not a module in brocanth; it is a special case
written into the generator by hand, and the second renderer is the one that
proves it.

To write a module, read `docs/module-authoring.md`. It covers the
contract, a walkthrough, every hook, and the tests a module must pass.
`docs/module-map.md` lists the modules that exist and how they depend on
each other.

---

## 1. The two planes brocanth already has

A module attaches at two different times, and the two have nothing in
common except the word "hook".

**Build time.** `brocanth create` writes a project. A module implements
`brocanth_scaffold::Module`, declares a `Manifest`, and writes text into
named `Slot`s of files the generator owns. The output is source code. The
compiler checks it afterwards, and nothing is dynamic.

**Run time.** A project runs. A plugin implements `brocanth::plugin_api::Plugin`,
is handed its own config value, and passes through a recorded lifecycle.
`AppBuilder` carries the installed provider set and the installed hook set in
the application's *type*, so asking for a plugin nobody registered does not
compile.

These are genuinely separate. A module may use one, the other, or both.
`logging` uses both: it writes `src/plugins/logging/mod.rs` at build time,
and that file registers a plugin with one request hook at run time.

```text
brocanth create            cargo build             a request
      │                         │                      │
  Module::contribute   ──▶  the written source  ──▶  Plugin lifecycle
  Slot::*                    pages! / html!          hooks, context, routes
  (17 slots, 16 read)        (macros read the tree)  (5 stages + 5 seams)
```

**The gap is the middle column.** The macros that read `src/pages` know one
file extension, `.rsx`, and they know it as a literal. No module can add a
second. That is the renderer seam, and §5 is about it.

---

## 2. How the other three do it

| | Rails | Django | Laravel |
| --- | --- | --- | --- |
| **The unit** | `Railtie` / `Engine` | app in `INSTALLED_APPS` | `ServiceProvider` |
| **Discovery** | gem on the load path | written list in settings | `composer.json` `extra.laravel.providers`, with `dont-discover` to opt out |
| **Two phases** | `initializer` blocks, ordered `:before`/`:after` | `AppConfig.ready()`, after the registry is full | `register()` then `boot()` |
| **Config** | `config.*` keys, `config.app_generators.orm` | settings module | `mergeConfigFrom`, `publishes` |
| **A renderer** | `ActionView::Template.register_template_handler :ext, Handler` | `TEMPLATES[].BACKEND`, a dotted path to an engine class | `View::addExtension($ext, $engine)`, `loadViewsFrom` |
| **Middleware** | `config.middleware.use` / `insert_before` | `MIDDLEWARE`, an ordered list | kernel groups and aliases |
| **Routes** | `Engine` mounts at a prefix the app chooses | `include()` in the URLconf | `loadRoutesFrom` |
| **CLI** | `rake_tasks`, `generators`, `console`, `runner`, `server` | `management/commands/` found by convention | `$this->commands([..])` |
| **Deferred work** | `ActiveSupport.on_load(:active_record)` | `ready()` | deferred providers |

Three findings worth keeping.

**All three have a renderer registry, and all three keep it tiny.** It is one
call taking an extension and a handler. Rails and Laravel key on the file
extension; Django keys on a backend class and lets it own a directory. None
of them makes the template engine a special case of the framework, and all
three shipped a second engine (Haml, Jinja2, Blade-then-Twig) because of it.

**All three separate "declare" from "use".** Rails has `initializer` order,
Django has `ready()` after the registry is full, Laravel has `register` then
`boot`. brocanth already has this and goes further: `configure`, `register`,
`after_config`, `configure_router`, `before_start`, each completing for every
instance before the next starts.

**Only Laravel's publishing has no brocanth equivalent, and brocanth does
not need one.** `vendor:publish` copies a package's files into the app so the
developer can edit them. brocanth writes the file once, at `create`, and the
developer owns it from then on. The generator *is* the publish step.

---

## 3. The inventory

Twenty-seven crates and two outside engines. Twenty-three offer a module;
thirteen keep it beside the crate behind an off-by-default `scaffold`
feature, which is the pattern. `rsx` and `jt` are in the CLI, because
neither has a crate in this workspace to host one.

The CLI links the scaffold side of each crate and nothing else. It takes
each module crate with `default-features = false, features = ["scaffold"]`.
A crate with a heavy runtime keeps it behind a default `runtime` feature:
`brocanth-cache`, `brocanth-db`, `brocanth-auth`, `brocanth-jobs`,
`brocanth-client`, `brocanth-input`, `brocanth-observe`,
`brocanth-admin`, `brocanth-rls` and `brocanth-filters`. `brocanth-resource` and `brocanth-schema` split theirs
more finely (`plugin`, `pages`, `derive`, `pattern`), and the CLI takes
none of those. The rest (`middleware`, `openapi`, `robots`, `policy`,
`storage`, `realtime`) have no default features and a runtime of small,
pure crates. So `brocanth create` links no driver, no TLS stack, no async
runtime and no template engine. `crates/brocanth-cli/tests/lean.rs` fails
if one comes back. A generated project that turns a crate's defaults off
asks for `runtime` by name (`brocanth-admin`, `brocanth-observe`).

| Crate | Kind (§4) | Build-time seams | Run-time seams |
| --- | --- | --- | --- |
| `brocanth-cache` | service | `ConfigSections`, `AppPlugins` | `Plugin`, `Services` |
| `brocanth-db` | service | `ConfigSections`, `AppPlugins`, `AppContext`, `PagesItems` (`ctx.db()`) | `Plugin`, `Services`, `ProvidesContext`, readiness, shutdown |
| `brocanth-storage` | service | `ConfigSections`, `GitIgnore` | `Plugin`, `Services` |
| `brocanth-model` | service + lifetime | `PagesItems` (`ctx.orm()`), `CommandsMod` | `Plugin`, `Services` (`Orm`, after `Db`), `ProvidesContext`, `ModelDispatch` |
| `brocanth-config` | service | `ConfigSections`, `AppPlugins` | `Plugin` |
| `brocanth-jobs` | lifetime | `ConfigSections`, `CommandsMod` | `Plugin`, both shutdown phases |
| `brocanth-realtime` | lifetime | `ConfigSections`; `realtime-sse`: `PluginsMod`, `PagesRoutes`, `AgentsSections`, a page file | `Plugin`; the SSE transport is generated into the project (`realtime-sse`) |
| `brocanth-middleware` | edge | `PluginsMod`, `PluginsLayers`, `AppSetup` | `MiddlewareCatalog`, `HookSource` |
| `logging` (in-CLI) | edge | `PluginsMod`, `ConfigSections`, a hooking registration (`configurable_hooking`) | `Plugin` (`Provides = NoContext`), `HookSource`: one request hook (`after_dispatch`), no layer |
| `sessions` (in-CLI) | edge | `PluginsMod`, `AppContext` | `ProvidesContext` |
| `brocanth-auth` | edge + bundle | `ConfigSections`, `AppContext` | `Plugin`, `ProvidesContext` |
| `brocanth-policy` | edge | a file, `src/plugins/policy/mod.rs`; `PluginsMod`, `AppPlugins`, `PluginsInstalled`, `AppUses`, `AppContext` | `Plugin`, `ProvidesContext<Rules>` |
| `brocanth-rls` | tooling | two files, `src/plugins/rls/mod.rs` and `src/commands/rls.rs`; `PluginsMod`, `CommandsMod`, `AgentsSections` | none: `rls make` writes migrations, and a request runs `transact_as` from `brocanth-db` |
| `brocanth-filters` | boundary | `PagesItems` (`ctx.filters()`), `AgentsSections` | none: a library that pages call |
| `brocanth-input` | boundary | `PagesItems` | the page signature |
| `brocanth-schema` | boundary | `PagesItems` | — |
| `brocanth-openapi` | boundary + bundle | page file at `/openapi.json` | `RouteSource` (unmounted) |
| `brocanth-client` | boundary + tooling | `CommandsMod` | reads `pages::described()` |
| `brocanth-resource` | bundle | `RouterMounts`, `PluginsMod` | `pages::mount` into the one table; `RouteSource` for other hosts |
| `brocanth-admin` | bundle | `RouterMounts`, `PagesRoutes`, `AgentsSections` | a page-shaped `mount` the project owns; `RouteSource` for other hosts |
| `brocanth-admin-model` | service | a file, `src/plugins/admin/models.rs`; `admin` adapts | `AdminData` over SeaORM, on the `Orm` from the context |
| `brocanth-backoffice` | edge + tooling | `backoffice`: `Scaffold::app_binary` (`src/bin/backoffice.rs`), a file, `PluginsMod`, `AppPlugins`, `ServerWrap`, `AdminPanels`, `MiseTasks`, `AgentsSections` | `Plugin`, `Services` (the `Gate`), `TabData` between the admin and its source |
| `brocanth-events` | service | — | `RowChange` carrier: the `ChangeSink` trait and `FanOut` |
| `brocanth-assets` | **renderer-like** | written by hand in `create.rs` | — |
| `rsx` | **renderer** | `PagesRenderers`, five template files | — |
| `rsx-tailwind` | tooling | `CommandsMod`, `NodeDependencies`, `MiseTasks` | — |
| `rsx-htmx` | renderer + edge | written by hand | `partial_depth` on `Ctx` |
| `commands` (in-CLI) | tooling | `CommandsMod`, `binary` | — |
| `brocanth-test` | tooling | dev-dependency only: `Dep::for_dev` from a module whose generated tests read pages (`content`) | — |
| `brocanth-observe` | edge + service | `observability` and its children `observability-logs`, `-health`, `-metrics`, `-tracing`: `ConfigSections`, `PluginsMod`, `AppPlugins`, `ServerWrap` (`src/plugins/observability/serving.rs` wraps the handler with the `Observer`); each child is a cargo feature or a pair of paths | `Plugin`, `Services`, reads `Readiness`; with `jobs`, the queue's events and depth |
| `brocanth-flags` | service | `flags`: `ConfigSections`, `PluginsMod`, `AppPlugins`, `AgentsSections`; with `admin`, `AdminPanels` | `Plugin`, `ProvidesContext<Flags>`, readiness (the table read) |
| `jt` | renderer | `PagesRenderers`, `PagesRoutes`, two files | — |

Three rows say "written by hand". `rsx::Rsx::contribute()`, `Tailwind::contribute()`
and `Htmx::contribute()` are each one comment: *"Still written by `create.rs`.
Moving here next."* The templates module is the oldest thing in the generator
and the last one that is not a module.

---

## 4. Seven kinds

A kind is not a category somebody invented. It is a recurring set of seams,
and naming it is useful only because the set recurs.

### 4.1 Renderer

**Turns a file under `src/pages` into part of a response.** `rsx` makes HTML.
`jt` makes JSON. `brocanth-assets` is close enough to share the seam: it
reads a directory at build time and embeds what it finds.

What it needs to declare: an extension, a loader line, whether it has
layouts and what one is called, and a content type. What it must *not* need:
a change to `brocanth-pages`.

**Seam: `Slot::PagesRenderers`.** §5.

### 4.2 Edge

**Wraps the request, takes config, and usually publishes a value onto the
per-request context.** The user's own example: a request logger. Also
sessions, auth, CSRF, the five Gorilla hooks in `brocanth-middleware`.

Seams: `MiddlewareCatalog` to *offer* a layer, `Slot::PluginsLayers` to make
the offer findable by name, `Slot::AppSetup` to mount it at a pattern, and
`ProvidesContext<T>` to publish a value.

**All four work.** §6. What a provider still cannot do is read the
request it is providing for.

### 4.3 Service

**Takes config, publishes a value, and is called by handlers.** The cache is
the clean case: a config section, a `Plugin` that builds one, a `Services`
entry, and nothing else. Storage and config itself are the same shape.

Seams: `Slot::ConfigSections`, `Plugin::register`, `Services`. All work.

### 4.4 Subsystem with a lifetime

**A service that owns a thread, a pool or a queue, and so owns a shutdown.**
Jobs is the reason `ShutdownPhase` has two phases: a runner told "stop" must
first stop *taking* work and only then finish what it holds.

Seams: `Plugin::before_start`, `ShutdownPhase::Begin`, `ShutdownPhase::Drain`.
All work, and the ordering is reverse-registration, which is dependency
order.

### 4.5 Boundary

**Reshapes what arrives or what leaves, and describes itself.** `zod` through
`brocanth-input` checks a body; `brocanth-openapi` publishes what the check
requires; `brocanth-client` turns the same table into a command line.

Seam: the page's signature, read by `pages!`, emitted as `pages::described()`.
This one is new and it works. It is also the template for the others: **one
declaration, several readers, no author.**

### 4.6 Route bundle

**Ships screens the application mounts at a prefix it chooses.** The admin
has twelve, OpenAPI has two, `brocanth-resource` has five per entity.

Seam: **`Slot::RouterMounts`**. A module offers one function,

```rust
pub fn mount(routes: &mut RouterBuilder<Handler>, prefix: &str) -> Result<(), BuildError>;
```

and writes one line that calls it into the generated `pages::mounted`. The
prefix is on that line, so it is the application's decision. The pages, a
module and a `routes!` file fill one `RouterBuilder`, so a path two sources
claim is a `BuildError` at startup. `dispatch` consults that one table.

`RouteSource` plus `App::mount_routes::<T>("/admin")` is the core's other
bundle seam, and a generated project does not use it. Its handlers are
async, take a `RouteCx` over a `Context<E>`, and answer an
`http::Response`; a generated table holds the project's own `Handler`
over its own `Ctx`, and the generated `Ctx` does not lend out its context.
Both kinds are async now, so the wall is the context and the response
type, not the handler's kind.
`brocanth-resource` measured those walls (`c50fc1e`) and answered with a
page-shaped `pages::mount`. The admin answers the same way, with the
adapter written into the project: `src/plugins/admin/mod.rs` registers
four routes that call `Admin::dispatch`. Both crates keep their
`RouteSource` for a host that mounts one.

### 4.7 Tooling

**Adds a subcommand, a task, or a dev dependency.** `brocanth css`, the jobs
worker, migrations, `api` from `brocanth-client`.

Seams: `Slot::CommandsMod`, `Slot::MiseTasks`, `Slot::NodeDependencies`,
`Scaffold::binary`. All three slots are read. The generator writes
`package.json` from `NodeDependencies`.

---

## 5. The renderer seam

### What is hardcoded

Four places named `rsx` as a literal when this section was written. The
line numbers were dropped: the first three moved (see "What was built"
below), so a number would point at the wrong line.

| Where it was | What it said | Where it is now |
| --- | --- | --- |
| `brocanth-pages/src/lib.rs`, the layout walk | `root.join(current).join("layout.rsx")` | `layout_in(dir, LAYOUT_EXTENSIONS)`, with `LAYOUT_EXTENSIONS = ["rsx"]` |
| `brocanth-pages/src/lib.rs`, the `html!` expansion | `rsx::Template::render_to_string(..)` | `crate::pages::render_oob(..)` |
| `brocanth-cli/src/commands/create.rs` | `pub mod views { rsx::load_dir!("src/pages"); }` | `crates/brocanth-cli/src/modules/rsx.rs`, through `Slot::PagesRenderers` |
| `brocanth-pages/src/table.rs` | which extensions are pages and which are views | still there: a page is a `.rs` file, and every other extension is ignored |

`brocanth-pages/src/naming.rs` even reimplements rsx's `[id]` → `_id_` rule
by hand, with a comment saying the two have to agree. That comment is the
seam, written as a warning instead of as an interface.

### What `jt` needs, and what it already has

`jt` and `rsx` have the **same build-time shape**, which is the whole reason
this is cheap:

```rust
rsx::load_dir!("src/pages");   // a tree of pub mods, one per file
jt::load_dir!("src/views");    // a tree of pub mods, one per file
```

Both are proc macros. Both read a directory relative to `CARGO_MANIFEST_DIR`.
Both `include_bytes!` each file so cargo rebuilds. Both turn `[id]` into
`_id_`. The difference is only what a template *is*: `rsx` makes an `Element`,
`jt` makes a value with a `ToJson`, and `jt` has no layouts because JSON has
no document to wrap.

### What was built

**`Slot::PagesRenderers`**, and no new type. The sketch here proposed a
`Render` declaration carrying an extension, a loader and a content type.
Writing it showed the extension and the content type have no reader: the
route table in `table.rs` already takes `.rs` files and ignores every other
extension, so a `.jt` file beside a `.rs` page needs nothing said about it,
and the content type is the page handler's. What was left was the line
itself, which is what every other module already writes into a slot. A
second mechanism for one line would be a second mechanism.

So `rsx` writes its own half of `src/pages/mod.rs`:

```rust
// crates/brocanth-cli/src/modules/rsx.rs
fn contribute(&self, p: &Project, s: &mut Scaffold) {
    s.at(Slot::PagesRenderers).block(format!(
        "pub const TITLE: &str = {:?};\n\n{PAGES_RSX_RS}\n", p.title
    ));
    s.file("src/pages/layout.rsx", layout_rsx(p));
    // ...
}
```

and the generator reads the slot where it used to write `rsx` by hand:

```rust
for block in built.slot(Slot::PagesRenderers) {
    out.push_str(block);
}
```

Two renderers in one project is two blocks and not a conflict.

**The two literals in `brocanth-pages` are gone.**

`layout.rsx` became `layout_in(dir, LAYOUT_EXTENSIONS)`: the layout is the
file named `layout` with an extension in `LAYOUT_EXTENSIONS`, which holds
`rsx` alone. An early version took any extension that was not `.rs`. That
was wrong twice: `layout.css` beside `layout.rsx` made every page in the
directory fail with "holds two layouts", and so did an editor backup,
`layout.rsx~`. `.rs` stays out because `layout.rs` would be a page at
`/layout`. A second entry is not only an entry: `html!` resolves a layout
under `views`, the module `rsx::load_dir!` writes, so another engine's
layout needs `module_path_from` to learn which engine owns which
extension. Two layouts in one directory is an error that names both,
through the macro's own error path rather than a panic.

`rsx::Template::render_to_string(..)` became `crate::pages::render_oob(..)`.
The other two renders in the expansion already came back through the
project's own `crate::pages::render` and `render_with`; the out-of-band one
reached past them and named the engine. It was the only place the macro knew
which engine made the page.

### What the move cost, measured

Every file a generated project gets is **byte-identical**, across all five
golden shapes, except two:

- `brocanth.toml`, the receipt, which lists files in the order they were
  written. A module's files now sort by path instead of by the order they
  were pushed.
- `.gitignore` and `src/commands/mod.rs` each lost a stray blank line.
  `Writer::line` ends the line it writes, and both readers added a second
  newline. Nobody saw it until a second module wrote into those slots.

`create.rs` lost 558 lines and 15 of its 31 `rsx` branches.

### The part worth more than the seam

**A `.jt` template is an output schema.** `jt-core` holds the AST: it knows
the keys, the nesting, which fields are `?:`, and which values are loops.
Step 4 of the surface work derives a page's `gives` from
`Result<Json<T>, _>` and a `zod::Node`. A `.jt` page could produce the same
`Node` from the template itself.

That closes the last hand-written line in the document: today a response
schema needs a `#[derive(Entry)]` struct *and* the code that fills it. With
`jt`, the template that writes the JSON is the thing that describes it.

This is a second step and not a condition of the first. A `.jt` page
appears in the OpenAPI document today with no response schema.

### `jt` attached, and the seam held

The test of §5 was whether a second renderer costs a manifest and a
dependency. It did. `crates/brocanth-cli/src/modules/jt.rs` is one
`Manifest`, one `Dep`, one block into `Slot::PagesRenderers` and two files,
plus one line in `ALL`. **Nothing in `brocanth-pages`, `create.rs` or the
route table knows it exists.**

```rust
fn contribute(&self, _project: &Project, s: &mut Scaffold) {
    s.at(Slot::PagesRenderers).block(PAGES_JT_RS);
    s.file("src/pages/status.rs", STATUS_RS);
    s.file("src/pages/status.jt", STATUS_JT);
    s.at(Slot::PagesRoutes).line("/status");
}
```

Two renderers in one project is two `pub mod`s over one tree:

```rust
pub mod views   { rsx::load_dir!("src/pages"); }   // compiles .rsx
pub mod payload { jt::load_dir!("src/pages"); }    // compiles .jt
```

and a real request:

```
$ curl -i localhost:3000/status
HTTP/1.1 200 OK
content-type: application/json

{"name":"api","version":"0.1.0","ok":true,"parts":["pages","router"]}
```

Three things the attachment cost that the sketch did not predict.

**`jt` named modules by a different rule.** It replaced `-` and `.` and
nothing else, so `[id].jt` would have panicked in `format_ident!`. A page
tree holds `users/[id].rs`, and a route and its template have to land on
the same module path. `jt` now uses rsx's rule, which `brocanth-pages`
already reimplements. Three implementations agree on purpose.

**`sibling()` could not find a workspace.** `--brocanth-path` resolves a git
dependency to a checkout beside the repository. `rsx` and `zod` are one
package at their root; `jt` is a workspace whose package is `crates/jt`,
which is how this repository is laid out too. Cargo's error for a path
pointing at a virtual manifest names neither the flag nor the fix.

**`Slot::PagesRoutes` had to exist.** A route is a file, so a module that
writes a page adds a route, and `src/pages/mod.rs` carries a test asserting
the whole table. §6b.

## 6b. The bug `jt` found

`brocanth create --with openapi` has been writing projects whose own test
suite fails, since the day that module landed.

```
---- pages::tests::the_table_is_the_shape_of_the_directory ----
  left: ["/", "/about", "/openapi.json", "/openapi.yaml", "/users/{id}"]
 right: ["/", "/about", "/users/{id}"]
```

The generated test lists every route the project has, because a route is a
file and the list is the only other record of it. The list was a literal.
`openapi` writes two pages, so from its first day a project that chose it
did not pass `cargo test`.

Nothing caught it because **`the_scaffold_compiles` ran `cargo build`**. A
generated project carries a test suite and the generator never ran it.

Both are fixed: `Slot::PagesRoutes` carries a module's routes into the
list, and the compile test runs `cargo test`.

A second one, found by reading the response `jt` produces:

```
HTTP/1.1 200 OK
content-type: text/html; charset=utf-8
content-type: application/json
```

`sent()` seeds `text/html` and its comment says a page's own header "is
applied after and therefore wins". `with_header` appends, because
`set-cookie` has to repeat, so both went on the wire and the client picked.
`brocanth-input`'s `Json<T>` had the same bug and its test passed, because
the header was present — twice. `Response::without_header` now exists and
`sent` drops the seeded type when the page set one.

Both bugs are the same shape: **a claim in a comment that no test read
back.**

## 6. The context seam, which reaches a handler now

The user's second kind — *"middleware which needs config and injects into
context, such as a request logger"* — did not work end to end. The failure
was quiet.

`plugin_context.rs` was already good work: the installed provider set lives
in the application's type, so `cx.get::<RequestId, _>()` either compiles or
names the missing type. What was missing was the last hop. The generated
`Ctx` was a plain struct — verb, path, query, body, params, headers — and
the `Slot::AppContext` lines landed inside `plugins::announce!`, which runs
**once at startup**. Five generated modules told the developer to call
`cx.extract()` from a handler, and that line did not compile.

### What it took

`App` cannot name the builder's type, and `Ctx` has to. So the generator
writes the provider list out, once, from the same ordered list `register!`
uses:

```rust
// src/plugins/mod.rs, written
type WithLogging = After<crate::plugins::logging::Logging, Base>;
type WithSessions = After<crate::plugins::sessions::Sessions, WithLogging>;
pub type Installed = WithSessions;
```

`After<P, E>` is new in `brocanth::plugin_context`, and it exists for
legibility: spelled out, one entry is
`<<P as Plugin>::Provides as Provided>::Install<E>`, and three of those
nested is a 200-character type whose rustfmt wrapping a generator would
have to reimplement. One alias per plugin keeps every line short.

The list cannot drift from the chain, because one call writes both:

```rust
// brocanth_scaffold::snippet
pub fn plugin(s: &mut Scaffold, key: &str, ty: &str) {
    s.at(Slot::AppPlugins).block(plugin_line(key, ty));
    s.at(Slot::PluginsInstalled).line(format!("crate::plugins::{key}::{ty}"));
}
```

Eleven modules call it. If the two lists ever disagree the project does not
compile, which is the right failure.

`App` then keeps a factory rather than a context, because `App::context()`
is per-request by design:

```rust
type ContextFor = Box<dyn Fn() -> Context<plugins::Installed> + Send + Sync>;
```

The built application moves into that closure at the end of `build()`.
Nothing else needs it, and it is what keeps the providers reachable once
`build` has returned a struct that cannot name their type.

### What a handler writes

```rust
let session = ctx.provided::<Session, _>().expect("a dispatched request");
```

Ask for a type nothing installs and the build stops:

```text
error[E0277]: the trait bound `Base: Has<NobodyProvides, _>` is not satisfied
  --> src/pages/about.rs:62:32
   |
62 |         let _ = ctx.provided::<NobodyProvides, _>();
   |                                ^^^^^^^^^^^^^^ the trait `Has<NobodyProvides, _>`
   |                                               is not implemented for `Base`
```

**Why `Option` and not `&T`.** The compile-time claim is untouched: the
`Has` bound is the whole check, and it fires on the type. The `Option` is
about where the `Ctx` came from, not about `T`. A request dispatched by
`src/app.rs` always carries a context, so it is always `Some`; a `Ctx`
built by hand in a test has no application behind it and therefore no
providers, and `None` says that rather than panicking. Returning `&T` would
have meant a panic on exactly the path the module exists to make safe.

`the_scaffold_compiles` appends both assertions to the generated `about.rs`
and runs them, so the claim is checked from inside a real project.

### What is still a provider and not a layer

`Plugin::provide(&self, &mut ContextBuilder)` does not see the request.
`Plugin::provide_for_request(&self, &Request, &RequestState, &mut
ContextBuilder)` does. `App::context_for` calls it after the request hooks,
so a value that depends on the request — a locale from a header, a session
an async hook loaded into the state — reaches `ctx.provided` with the
compile-time check. Its default calls `provide`, and `provide` still gives
the value a context with no request gets.

The alternative was a request hook and `ctx.hooked`. It works today, but it
answers `Option` for a value every page reads, and a removed hook shows up
as a `None` at run time, not as a build error.

A value a *layer* writes is a different thing again, and it cannot have
this guarantee: a layer is mounted at a pattern, so a type it publishes is
present on some paths and not others. `try_get` is the honest reader for
that, and it answers `Option` for a reason that is about the path.

---

## 6c. What five reviewers found

Steps 1 to 3 were reviewed by five independent agents with identical
briefs, so agreement would mean something rather than be a product of how
the work was split. Eleven findings reached three or more votes and were
fixed; the rest are listed here rather than dropped.

**Unanimous (5/5), and each reproduced before it was changed.**

| Finding | What it was |
| --- | --- |
| the rustfmt width | `pages_mod_rs` gated the one-line route list on `max_width` (100). rustfmt breaks a macro call on the width of its **arguments** (60). Every list in the gap was emitted one-line and reformatted — and `--with openapi` lands in it, so that project failed `cargo fmt --check` on day one |
| `layout_in` took any non-`.rs` file | `layout.css` beside `layout.rsx` broke every page in the directory with "holds two layouts", naming a stylesheet. So did an editor backup, `layout.rsx~` |
| the layout seam was half-built | `layout_in` accepted any extension and `expand` resolved it under `views`, which is **rsx's** module. A `layout.jt` was detected and then unresolvable |
| `With{Ty}` collided | the alias was named after the plugin's type, not its key. Two modules whose types share a final segment emitted `type WithCache` twice |
| `provided` panicked | it returned `Option` and called `Context::get`, which **panics** when a provider declares `T` and inserts nothing — the shape every plugin template teaches (`if let Some(..) { cx.insert(..) }`) |

**Three or four votes.** An unused `After` import in six of the twelve
shapes, `--core-only` among them. `render_oob` (and the pre-existing
`prefix`, `render_with`) dead in every rsx project. Nothing stopped a
module writing `Slot::AppPlugins` without `PluginsInstalled`. The crate's
own doc example still taught that unpaired form, and `plugin_line` had
lost its doc to a splice. A handler composing `with_header` could still
put two `content-type` values on the wire. A 5xx kept a `content-type`
describing a body that had been replaced.

**Raised and not acted on, because the reviewers disagreed or it is out of
scope.** The per-request cost of `(app.context)()` — one `HashMap` and one
box per provider, on every matched request, read or not — was flagged by
four and called sound-but-costly by three. It is a real design cost and a
`OnceCell` in `Ctx` would remove it; it is not a defect, and changing the
eager/lazy semantics is a decision rather than a fix. Two single-vote
items are open: the `jt-rsx` golden snapshots a module order the CLI
re-sorts away, and two renderers writing one slot rely on array order the
scaffold says must never be load-bearing. A third, `/openapi.yaml` listed
in the document it serves, is closed: the generated builder hides
`YAML_ROUTE` beside `ROUTE`.

**The two that matter most are not in the table.** `--with openapi`
shipped a project failing `cargo fmt --check`, and `--with openapi`
shipped one failing its own `cargo test` (§6b) — both for the same reason:
the generator never ran what it writes. A ten-shape sweep now checks
`cargo fmt --check`, `cargo check` warnings and `cargo test` on real
generated projects, and all ten are clean.

## 7. Every seam, and its state

### Build time — `Slot`, 21 variants

| Slot | State |
| --- | --- |
| `AppUses`, `AppPlugins`, `AppSetup`, `AppContext` | read |
| `PluginsMod`, `PluginsLayers` | read |
| `PluginsInstalled` | read — the provider list, §6 |
| `PluginsHooks` | read — the hook record: one `Both` per plugin registered with `plugin_hooking`, written with `snippet::hooking` |
| `PagesItems`, `CommandsMod`, `ConfigSections` | read |
| `GitIgnore`, `AgentsSections` | read |
| `CargoExtra`, `AppItems`, `AppBeforeRouter` | **deleted**: no module had a use. `src/app.rs` is the developer's file, so a module writes its own file under `src/plugins/<key>/`; an answer before the router is a route in the one table |
| `MiseTasks` | read — `rsx-tailwind` was its first customer |
| `NodeDependencies` | read — the generator writes `package.json` from it; `rsx-tailwind` is its first customer |
| `PagesRenderers` | read — the renderer seam, §5 |
| `PagesRoutes` | read — a module's page joins the table's own test, §6b |
| `RouterMounts` | read — a module's `mount`, called from `pages::mounted` (§4.6). `resource` and `admin` are its customers |
| `AdminPanels` | read — the body of the generated `plugins::admin_panels`, in a project with `admin`. Written with `snippet::integration`, behind the guest's `integrate.admin`. `analytics` is its first customer (`docs/module-config.md` §2.2) |

A module that writes into an unread slot is recorded and discarded in
silence. That has already happened once, with a `.gitignore` line.

### Run time — the plugin API

| Seam | State |
| --- | --- |
| `Plugin` lifecycle, five stages | works |
| `Services`, typed cross-plugin lookup | works |
| `MiddlewareCatalog`, offer-not-mount | works |
| `HookSource`: request, response, error | works, and costs nothing unregistered. A generated project runs every request through `App::begin_async` and `App::finish`, and a page reads hook state with `Ctx::hooked` |
| `ModelEvent` / `ModelHook` | works |
| `plugin_order`, declared `after`/`before` | works |
| `ShutdownPhase::Begin` / `Drain` | works |
| `Lifecycle::ready_when`, `Readiness` | works; `App::shutdown` fails it before `begin_shutdown`. See `docs/observability.md` |
| `ProvidesContext<T>` | works, and reaches a handler through `Ctx::provided` (§6) |
| `Plugin::provide` seeing the request | `Plugin::provide_for_request`, called by `App::context_for` after the hooks |
| `RouteSource` + `mount_routes` | works; not generated, by decision: a generated project mounts page-shaped routes through `Slot::RouterMounts` (§4.6) |
| A renderer registry | **does not exist** (§5) |

### Settings and flags — `Setting`, `snippet::configurable`

A module declares each setting once. The declaration writes the
`[section]` block with `config`, and a flag `--<section>.<key>` on the
binary either way. With `config` the flags are off until
`src/modules/brocanth.rs` turns them on for the project, or a module's own
file turns them on for that module. The module file also renames and
hides them (`docs/module-config.md`). Every module
with settings is converted, the admin included. The hooking modules
(`csrf`, `security-headers`, `rate-limit`) are not: their config is still
a literal. See `docs/module-flags.md`.

### Static output — `outside_runtime` and `static_output`

A first cut, to be redesigned. A manifest that says `static_output()`
compiles the project to files (`static`). With one chosen, every other
choice must say `outside_runtime()`: it adds nothing that only a running
server uses. Today that is `config`, `commands`, `rsx`, `rsx-tailwind`,
`rsx-htmx`, `jt`, `ci` and `ci-github`. `create::exclusive` enforces the
rule for the flags and for `brocanth add`; the chooser takes the other
side off and says so. Both ask `brocanth_scaffold::clash`, the same
function that answers declared conflicts (below).

The module writes a thin `export` command and depends on
`brocanth-static`, which does the work. The rule lives in the module, not
in the crate: an application that calls the crate directly decides for
itself. See `docs/static-export.md`.

### Manifest rules — `category`, `conflicts`, `adapts_to`, `recommends`

Four relations that were implicit are now declared, each for the same
reason: a module from another repository must be able to state it
without editing the CLI.

- **`category(Category::X)`.** The five kinds in `docs/module-map.md`.
  A set, because `observability` is middleware, enhancer and routes.
  `Slot::open_to` says which categories may write each slot; a test runs
  every module and fails when it writes outside its categories. So the
  category is checked against the code, not chosen as a label. Plugin
  registration is open to every runtime category, because a middleware, a
  route source and a service are all plugins; settings, `.gitignore` and
  `AGENTS.md` are open to all.
- **`conflicts(key, why)`.** Replaces the `EXCLUSIVE` list in
  `create.rs`. Declared on one side, read from both by
  `brocanth_scaffold::clash`. The static-site rule stays a rule over two
  flags, not a list, and `clash` answers it too: `create`, `add` and the
  chooser therefore ask one function and cannot disagree.
- **`adapts_to(key, what_changes)`.** The optional dependency, beside
  `needs` (required) and `after` (order). `Project` records every `has`;
  a test runs each module beside every module and with only its needs,
  and fails on a question the manifest does not declare, or a declaration
  nothing asks. `brocanth.toml` lists the present ones as `adapted_to`,
  for the `remove` that will need to know which modules to rewrite.
- **`recommends(key, why)`.** Advice, the weakest relation. `docker`
  recommends `observability-logs` and `observability-health`, because the
  image sets `<APP>_ENV=production` and its `HEALTHCHECK` calls `/up`.
  Nothing refuses. After a run driven by flags, `create` and `add` warn
  about each recommended module the selection lacks; `brocanth check`
  warns too (`check/recommended`); `--questions` lists the edges. Why not
  a hard-coded list of "what a service needs": a list in the CLI cannot
  know about a module from another repository, and an edge on the
  manifest can. A recommendation that clashes with a static site is
  dropped; one that conflicts with a chosen module says it replaces it.

### Kinds — `provides`, `requires`, `uses`

A module names what it needs by the thing, not by the module that gives
it (`docs/module-capabilities.md`). A Kind is a marker type in
`brocanth_scaffold::kind`, so a typo does not compile. Stage 1 has one:
`PgPool`, the project's one shared Postgres pool, which `db` provides.

- **`provides::<K>(what)`.** This module gives K. `db` is the only
  provider of `PgPool`; no other module opens a pool.
- **`requires::<K>(why)`.** This module cannot be written without K. It
  implies "after the provider". `requires_unless::<K>(&[children], why)`
  lifts it while a child that replaces the backend is chosen: `jobs`
  requires `PgPool` unless `jobs-memory`.
- **`uses::<K>(what_changes)`.** The Kind form of `adapts_to`.
  `contribute` asks `project.provider::<K>()`, never `has("db")`;
  `check_module` holds the two to each other, as it does for `adapts_to`.

The resolver (`crates/brocanth-cli/src/resolve.rs`) runs at the front
doors, before `selection`. A requirement with no chosen provider and one
provider in the registry that is not `development_only` adds that
provider and prints why: `added db: jobs requires PgPool (a Postgres
pool)`. Several providers, or only development-only ones, is an error
whose `help:` line lists them. Two chosen providers is a conflict.
`remove db` is refused while a staying module requires `PgPool`. The
binding is written as a comment over the provider's line in the plugin
chain and in `brocanth.toml`:

```toml
[bindings]
PgPool = { provider = "db", why = "jobs requires PgPool" }
```

The `why` is derived from the selection, so `add` and `remove` re-resolve
it and keep no state of their own.

**One check for a selection.** `create::selection` runs the rules in
order: not available, a child without its parent, a module without what it
`needs`, a Kind with no provider or two, and a clash. `create` (flags and
chooser), `add` and `create::scaffold` itself call it. A missing parent or
need is refused, never added: a flag that quietly adds a module is a flag
nobody can read. A Kind is the one exception, and the front doors make it
before `selection` runs: there is one provider to add, and the output says
so.
The `help:` line names what to type at the door the selection came in
through (`--with …` or `brocanth add …`). Before this, `scaffold` trusted
its caller, and a caller that skipped the flag checks wrote a
`middleware-csrf` project with no `middleware`, which did not build.

### Adding to a project — what `add` may rewrite

`brocanth add` generates the whole project again with one more module,
compares it with what the generator wrote before, and writes the
difference. Three rules decide what it may touch:

1. **Every module runs again.** A module that adapts to the new one
   writes its adaptation, as `create` would have: `admin` gets its
   `admin eject` command when `commands` arrives, and `ci-github`
   rewrites the workflow when `jobs` arrives. Nothing extra was needed
   for this; a test holds it.
2. **An unedited file is the generator's.** A file of the developer's
   (`src/pages/mod.rs`, `.github/workflows/ci.yml`, a plugin's
   `mod.rs`) that still holds, byte for byte, what the generator wrote
   is rewritten: the text `brocanth.lock` records for it, or what this
   brocanth writes for the recorded modules. Nobody edited it, so nothing is
   lost. Before this rule, `add admin`, `add openapi` and `add resource`
   were refused on a new project, because each changes
   `src/pages/mod.rs`, and `add jobs` was refused on a default project,
   because of the workflow.
3. **An edit is never overwritten.** When the file was edited, `add`
   prints the change and writes nothing. When the developer has made the
   change by hand around their own lines, the next run finds every added
   line present and every removed line gone, and goes through.
4. **A module file is written once.** `src/modules/<key>.rs` is the
   project's from the day it lands. `add` writes it when it is missing,
   also for a module that was already there, and never rewrites it.
   `brocanth upgrade` does rewrite it while it holds the text
   `brocanth.lock` records, so a new option arrives with a new revision
   (`docs/module-versions.md`, MV21); an edited one stays.
   `src/modules/mod.rs` and `src/plugins/shape.rs` are the generator's,
   rewritten whole. A project from before `src/modules/` has a
   `src/flags.rs`: the next `add` moves its `WITH_CONFIG` and `RENAMES`
   into the new module files and deletes it. A line it did not write
   stops the add, with the lines to move by hand
   (`docs/module-config.md` §6).
5. **A deleted file stays deleted.** A file the generator wrote before
   this add, and that is gone, was deleted by the developer: an example
   page they did not want. `add` does not write it again, and says so.
   Only a file that is new with this add is written when absent.
6. **The shared files are edited, never rewritten.** `Cargo.toml` goes
   through `toml_edit`: a dependency already there keeps its spec, and
   only a feature the new module needs is added to it. The same holds
   in `[build-dependencies]` and `[dev-dependencies]`. A new git
   dependency takes the `branch`, `rev` or `tag` of a dependency the
   project already takes from that repository, because cargo reads one
   repository at two refs as two sources. In the receipt above
   `[dependencies]`, only the line of the module that arrived goes. A
   new `config/<env>.toml` section is appended as text at the end of the
   file. Inserted through the document, it landed before the file's
   trailing comments, which belong to the section above.

**`src/commands/mod.rs` has a part of the developer's.** The file is
owned: its `mod` lines follow from the module list. But a command of the
developer's needs a `mod` line too, and Rust declares a module only in
its parent. So the file ends with a line, `// Your commands: ...`, below
the digest. The lines below it are the developer's: the digest does not
cover them, and `add` carries them into the file it rewrites (minus a
line the generator now writes itself). Before this, the generated
`AGENTS.md` told an agent to add a `mod` line, and the next `add`
refused the edited file.

Two other designs were weighed. A user file beside it (`yours.rs`)
cannot declare a sibling module without `#[path]`, which every reader
then has to decode. A `commands!` macro that reads the directory, as
`pages!` does, removes the list altogether, and costs a proc macro for
one `mod` line per command. The region keeps the file plain Rust and the
rule visible in the file itself.

Why refuse, rather than finish the add and leave the proposed file
beside the real one (`<file>.brocanth-new`)? Every change the generator
makes in a developer's file is a wiring line the new module needs: a
`mod` line, a route, a derive. Without it the project does not compile,
or compiles and silently does not run the module. Half an add is worse
than none, and the refusal already shows the exact edit. `src/app.rs`
stays the exception: its line is a middleware mount, a decision whose
absence leaves a working project, so an edited `app.rs` gets the line
printed and the add goes on.

"Unedited" is measured against `brocanth.lock`, which records the hash
of the text the generator wrote into each file. A file that still holds
it is unedited, whichever brocanth wrote it, so a template that changed
since does not turn an untouched file into an edit. A file with no row
(a project from before the lock) falls back to the text the installed
generator writes for the recorded modules. Before the lock, that was the
only test, and after an upgrade that changed a template an untouched file
read as edited (`docs/module-versions.md`, phase 2, closed this hole).

### Removing from a project — what `remove` may delete

`brocanth remove` is `add` in the other direction, and the same machine.
It generates the project with the module and without it, and writes the
difference. It does not read the `files` list in `brocanth.toml`: the
generator is the one source of what a module wrote, so `add` and
`remove` cannot disagree about it.

1. **Every module runs again.** A module that adapted to the one leaving
   writes its code without it: `ci-github` rewrites the workflow when
   `jobs` leaves.
2. **An unedited file goes.** A file of the developer's that only the
   module needed is deleted while it holds, byte for byte, what the
   generator wrote: the text `brocanth.lock` records, or what this
   brocanth writes. Then the directories it leaves empty go.
3. **An edit is never deleted.** An edited file that would go or change
   stops the command, with the edit as a diff and a `help:` line. Nothing
   is written. `src/app.rs` is no exception here: a mount of a middleware
   that has left references a crate that is gone, so the project does not
   compile until the line goes.
4. **The shared files lose only the module's part.** In `Cargo.toml`, a
   dependency the generator wrote before and does not write now goes, a
   feature it no longer asks for goes, and so do its `[[bin]]` and
   `default-run`. The same holds in `[build-dependencies]` and
   `[dev-dependencies]`, and a table left empty goes. The receipt above
   `[dependencies]` gets the module's line again. In `config/<env>.toml`, a section (or a key in a parent's
   section) goes while its values are the generator's. A changed value is
   refused, because it is the developer's: copy it, delete the section,
   and run again. A comment is not a value.
5. **What stays must stand.** A module that a remaining module `needs`,
   or the parent of a remaining child, is refused. The `help:` line names
   all of them in one command: `brocanth remove model db`.

Three kinds of state must survive a remove and a re-add. Each has its own
rule, and the reason for it:

- **An edited module file stays.** `src/modules/<key>.rs` holds the
  module's renames, hooks, integrations and options. `remove` deletes it
  while it is what the generator wrote, and keeps it once it is edited:
  `kept src/modules/jobs.rs: your choices return with brocanth add jobs`.
  `src/modules/mod.rs` loses its `pub mod` line, so nothing compiles it.
  `add` writes a module file only when it is missing, so a re-add finds
  the old choices. A staying module's file that names a `Key` the remove
  takes away (`observability` without `observability-health` has no
  `Key::LivePath`) stops the remove, with the line to delete.
- **Ejected admin screens stay.** The copies under
  `src/plugins/admin/screens/` and `ejected.rs` are the developer's work,
  and an eject is often hours of it. `remove admin` deletes the plugin
  when it holds what the generator wrote plus the two edits `eject` makes,
  and leaves the copies. Without the plugin's `mod` line nothing compiles
  them. `add admin` writes the plugin and makes the eject's edits again
  from the copies on disk. The other choice, refusing `remove admin` while
  a screen is ejected, makes the developer delete their work to remove a
  module they may want back.
- **`migrations/` stays.** It is the history of a database that still has
  the tables. `remove model` does not delete it, and `add model` writes
  around the list the `migrate` tool has rewritten since.
- **The tables stay.** `remove` drops no data. A module declares the
  tables it alone creates (`Manifest::tables`), and `remove` prints one
  `DROP TABLE IF EXISTS` statement for them, with a `help:` line. In a
  project with `model`, it also writes the statement into
  `migrations/m<UTC>_drop_<key>_tables.rs`, commented out. That migration
  is not in `migrations/mod.rs`, so `migrate up` refuses to run until the
  developer runs `migrate sync` or deletes the file; once listed, its `up`
  fails while the statement is still commented out. Decision (2026-11):
  never drop. Reason: a dropped table cannot come back, a remove is often
  followed by an add, and the rows may be the only copy (audit history,
  consent, accounts). Dropping is the developer's act, made on purpose.
  Shared tables (the `queue_*` tables of `jobs` and `webhooks-out`) are
  not listed: another module may still use them.

### Module versions — which code wrote the project

`brocanth.toml` records `version` under `[modules.<key>]`, and `add` and
`remove` write it again on every run. The number is the crate version of
the code that writes the module:

- A module of the brocanth workspace does not declare one. Every crate
  in the workspace takes the workspace version, so its version is the
  CLI's (`CARGO_PKG_VERSION` of `brocanth-cli`). A declaration on each of
  forty manifests would be forty copies of one number.
- A module from another repository declares
  `Manifest::version(env!("CARGO_PKG_VERSION"))`. The macro runs in the
  module's crate, so the number is that crate's.
- `admin` declares it, though it is in the workspace. `brocanth admin
  eject` writes `Ejected from brocanth-admin <version>` into each copy,
  from the same `CARGO_PKG_VERSION`. So the record and the eject header
  name one number by construction, and an upgrade that changes the
  shipped screens shows in both.

The version does not say what changed. Between two commits with one
workspace version, a template can change and the number does not. So the
tools compare a **revision**, and `docs/module-versions.md` is the
design; this is the summary:

- **The record.** `revision` under `[modules.<key>]`, and under
  `[project]` for the core, is which output of the module the project
  holds. A module declares it with `Manifest::revision(n)`, the core with
  `CORE_REVISION`. `brocanth.lock` holds the hash of the text the
  generator wrote into each file of the developer's, so a later run can
  tell an edit from a change of brocanth. `create`, `add`, `remove` and
  `upgrade` write both. Neither is edited by hand.
- **A bump is forced.** Each module crate's `tests/revisions.toml` holds
  a fingerprint of each of its modules' output, and
  `crates/brocanth-cli/tests/revisions.toml` those of the core and of the
  modules without a crate test of their own. An output that changes at
  the same revision fails the test, with `help: bump .revision() and add
  Upgrade::to(n, ..)`. A module crate outside this repository gets the
  same test through `brocanth_scaffold::testing::revisions`.
- **What a regeneration cannot find is declared.**
  `Upgrade::to(n, why)` on the manifest, with `run`, `default_changed`,
  `moved` and `manual` steps, each optionally `.only_with(<module>)`. The
  module page's "Upgrading" section is generated from it.
- **`brocanth upgrade`** brings a project to what the installed brocanth
  writes: a report by default, `--apply` to write what is safe, `--merge`
  to three-way merge an edit whose base git holds, `--json` for an agent,
  `--check` for CI, `--done <module>@<rev>` to clear a step recorded in
  `[pending]`. `add` and `remove` refuse a project that is behind, with
  `help: run brocanth upgrade first`.
- **`brocanth check`** warns (`check/module-version`) when the installed
  CLI writes another revision, and (`check/upgrade-pending`) while a step
  is pending. Warnings, because the project builds and runs.

---

## 8. What to do, in order

1. ~~**Make `rsx` a real module.**~~ **Done.** `Slot::PagesRenderers`, the
   three `contribute()` bodies filled, and `brocanth-pages` no longer names
   `rsx`. `Slot::MiseTasks` and `Slot::GitIgnore` got their first real
   customer on the way, and `Slot::CommandsMod` its second.

   **Three `rsx` branches remain in `create.rs`**, down from sixteen: the
   starter pages `index.rs`, `about.rs` and `users/[id].rs`. The others
   moved behind slots the `rsx` modules write:

   | What | Now |
   |---|---|
   | `partial_depth` and the `@DEPTH_*` markers in `Ctx` | an `impl Ctx` in `Slot::PagesRenderers`; it reads `DP-Partial` from the headers `Ctx` already has |
   | `holding()` and `.holding(..)` in `src/app.rs` | gone: `partial_depth` reads the header itself |
   | `serve_asset` and the dispatch around it in `src/app.rs` | a server wrap, `Slot::ServerWrap` |
   | `mod assets;` in the three shapes of `src/main.rs` | `Slot::MainMods` |
   | the `brocanth-assets` dependency | the manifests of `rsx-tailwind` and `rsx-htmx` |
   | the `AGENTS.md` views, static files, partial and CSS sections | `Slot::AgentsSections`, which now lands where the views sections were |

   The starter pages stay. Each path has one writer, and the scaffold
   refuses a second: that check is what turns two modules writing one
   file into an error that names both. A renderer that replaced the
   generator's page would need a "file a module may replace" rule, and that
   rule would weaken the check for every path. The cost is small: three
   pages, written once, that the developer owns.
2. ~~**Add `jt` as the second renderer.**~~ **Done.** A manifest, a
   dependency, one block and two files. It cost three things the sketch did
   not predict, all of them written up in §5: `jt` named modules by its own
   rule, `sibling()` could not resolve a workspace checkout, and
   `Slot::PagesRoutes` had to exist. It also found two live bugs (§6b).
3. ~~**Give `Ctx` the plugin context and an extractor.**~~ **Done.**
   `Ctx::provided::<T, _>()`, bounded by `Has`, over a provider list the
   generator writes from the same ordered list `register!` uses. A
   provider sees the request through `Plugin::provide_for_request`.
4. ~~**Add a mount slot and emit a mount.**~~ **Done.** `Slot::RouterMounts`
   (`244b603`), and now two customers: `resource` writes the page triple
   and an empty list of resources at `/api`; `admin` mounts the backoffice
   at `/admin`, locked. `admin-model` reads its rows through the
   `brocanth_model::Orm` the model plugin builds on the `db` pool.
5. ~~**Read the unread slots, or delete them.**~~ **Done.**
   `MiseTasks` and `NodeDependencies` are read. `CargoExtra`, `AppItems`
   and `AppBeforeRouter` are deleted.

Steps 1 and 2 are one piece of work and should be one branch. Step 3 is
independent. Step 4 is independent. Step 5 is small and can ride with any of
them.

**The claim this document makes is falsifiable:** after step 2, adding a
third renderer should be a manifest and a dependency. If it is not, the seam
is in the wrong place.
