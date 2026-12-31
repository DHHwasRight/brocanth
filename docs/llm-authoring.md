# Writing brocanth with an LLM

brocanth is meant to be written by a language model as much as by a person.
This document is the contract that makes that work, and it is addressed to
both: a model reading it should be able to write correct brocanth without
reading the other 44,000 lines, and a person should be able to check what the
model relied on.

Everything here is verified against this checkout. Counts were taken on
2026-10-14.

## Why a framework can be good or bad at this

A model writing code has a narrow feedback loop: it sees the source it was
given, and it sees what the toolchain prints. It does not see your running
process, your database, or the thing you meant. So the properties that make a
framework easy for a model are not a separate wish-list — they are the ones
that move failure **into that loop** and out of production:

| What a model needs | Why | What brocanth does |
|---|---|---|
| Mistakes become compile errors | The compiler is the only reviewer always in the loop | 36 proven cases; see below |
| Errors say what to do next | A model iterates on the message, not on intuition | Every CLI diagnostic carries a `help:` |
| Nothing implicit | A model cannot know a convention that is not in its context | A plugin not named in `main` contributes nothing |
| One way to do a thing | Ambiguity is where a model guesses | Routes come from files; middleware is mounted in one place |
| Self-describing state | A model cannot run a debugger | `brocanth --help` inside a project lists the project's own commands, read out of its binary |

Those five were design positions in `PLAN.md` before anyone said "LLM". The
claim here is not that brocanth was retrofitted for models; it is that a
framework that refuses to decide things behind your back is, for the same
reasons, a framework a model can write.

## The verification loop

**Run these after every change. In this order.** They are ordered by how fast
they fail and how cheap the fix is.

```
cargo test -p <crate>                # the crate you touched
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

In a scaffolded application, `brocanth serve` and then a request against it is
the end-to-end check: the route table, the middleware chain and the status
rules are only wired together once something is listening.

For the whole workspace:

```
cargo check --workspace --all-targets
mise run test   # cargo nextest run --workspace, then the doctests
```

A full workspace check also catches a class of failure a per-crate check
cannot: a native-library conflict. Two crates that want different versions
of one `links` library break resolution for *every* crate, and
`cargo check -p <one>` will not show it.

## Decisions that belong to the person

The modules in a project are the person's decisions. A model does not
make them. The chooser asks them one group at a time, and a model that
runs `brocanth create NAME --with ...` skips the chooser. So the model
asks instead.

**The rule.** Before you run `brocanth create --with` or `brocanth add`,
present the questions to the person: each group, its options, the
default, and your recommendation. Wait for the answer. Never choose in
silence, and never drop a default without saying so.

The groups are the chooser's questions. Each module names its group with
`asked_in`:

| Group | What it asks | Modules |
|---|---|---|
| Shape | What the application is. It ticks a starting set. | the presets: HTML application, JSON API, worker, static site, nothing |
| Foundations | The three nobody regrets. | `logging`, `config`, `commands` |
| Data | Where rows and bytes live. | `db`, `model`, `cache`, `storage` |
| Pages | How HTML is made, if any is. | `rsx`, `jt`, `rsx-tailwind`, `rsx-htmx`, `static` |
| Behaviour | What happens that a request did not ask for. | `jobs`, `realtime` |
| Doors | Who gets in, and what they may do. | `sessions`, `auth`, `policy`, `input`, `client`, `middleware` and its children, `openapi`, `validation`, `resource`, `admin` |
| Operations | What it reports, how it ships, what checks every push. | `observability` and its children, `docker`, `docker-kubernetes`, `ci`, `ci-github` |

Do not copy this table into a prompt. Print it from the build you run:

```
brocanth create --questions          # text: groups, options, defaults, edges
brocanth create --questions --json   # the same, for a program
brocanth add --questions             # inside a project: marks what is installed
```

The output reads the same manifests the chooser reads. Each module comes
with its default, what it needs, what it conflicts with and what it
recommends.

**Logs are a decision with a trap.** `logging` is one plain-text line per
response on stderr (`GET /nope -> 404`), for development: no structure,
no request id, no duration. `observability-logs` is the production log:
JSON in production and text elsewhere, with a request id, the duration
and spans. A service that ships with `logging` alone logs text in
production. Ask.

After a run driven by flags, `create` and `add` print a warning for each
module that a chosen module `recommends` and the selection lacks:
`docker` and `config` recommend `observability-logs`; `docker`, `db`,
`cache` and `jobs` recommend `observability-health`. Each warning names
the cost and the command that adds it. Show the warnings to the person.
`brocanth check` repeats them as `check/recommended`.

## After brocanth changes

A newer brocanth can write a project differently. `brocanth upgrade`
brings a project to what the installed brocanth writes, and the
generated `AGENTS.md` carries the same rule as this section.

**The rule.** Run `brocanth upgrade --json` and read every row before
you change code.

- `auto` rows: run `brocanth upgrade --apply`.
- `merge` rows: run `brocanth upgrade --apply --merge`, then resolve each
  conflict marker it leaves.
- `run` and `manual` rows: show them to the person. Do not run a database
  command without them. Mark each one done with `brocanth upgrade --done
  <module>@<rev>`.

Never edit `brocanth.lock` or `brocanth.toml` by hand. Then run the tests.

The JSON has one object per row: `module`, `from`, `to`, `class`, `path`
or `step`, `what`, `why`, `help`, `diff`, and `base` on a `merge` row.
Read the classes, not the prose: the prose may change, the classes do
not. `yours` and `kept` rows need nothing: a file the developer changed
or deleted that brocanth did not change. `pending` rows are steps an
earlier `--apply` recorded and nobody marked done.

`brocanth add` and `brocanth remove` refuse a project that is behind,
with `help: run brocanth upgrade first`. Do the upgrade as its own
change, then the add: a reviewer then reads two diffs, each of one kind.

When you change a module of this repository, what it writes changes too.
Bump its `.revision()` and declare `Upgrade::to(n, why)`
(`docs/module-authoring.md`, "Bumping a revision"); a test fails the
change without it. `docs/module-versions.md` is the design.

## What cannot compile

This is the part to rely on. Each of these is a mistake that fails at build
time, and each has a test that proves it rather than a comment that claims it.

**10 `trybuild` cases** — a whole file that must not compile, with the expected
diagnostic recorded:

| Case | What rustc says |
|---|---|
| A resource with no policy | `E0046` missing `Policy` |
| A resource whose policy is not a policy | `E0277` trait bound unsatisfied |
| A resource using another entity's policy | `E0271` type mismatch |
| Opening a session without consulting the MFA policy | `E0308` expected `Admitted`, found `Verified` |
| Building an `Admitted` by hand | `E0451` fields are private |
| Spending one authentication proof twice | `E0382` use of moved value |
| Asking whether MFA is on without a proof | `E0308` expected `&Verified` |
| Raising privilege by rotating a session | `E0061` takes 1 argument |
| `#[cmd]` on an enum | names what it is, and why a struct |
| `#[cmd]` with an unknown argument | names the only argument it takes |

**And the route table refuses three more**, named here because they are the
mistakes a model makes when it treats `src/pages` like any other directory:
a handler whose name is not a verb, a page file with no handler at all, and
a second registration of a route that is already there.

**26 `compile_fail` doctests**, concentrated where a mistake would be
expensive: `brocanth-schema` (12), `brocanth-policy` (6), `brocanth-jobs` (4),
the core's context (2), the schema plugin (2).

**And three type-level guarantees without a file of their own:**

- **Asking the context for a value whose plugin was never registered does not
  compile.** The provider set lives in the application's *type*
  (`Context<E>::get::<T>()` requires `E: Has<T, I>`), so this is not a runtime
  `Option` you can forget to check.
- **Registering a hooking plugin with `.plugin(p)` instead of
  `.plugin_hooking(p)` fails the build**, naming the call to write. The plugin
  declares `const INSTALLS_HOOKS: bool = true` and `build()` checks it.
- **Two routes with the same path and verb, or two commands with the same name,
  are refused before anything is mutated** — and the command error names *every*
  collision, not the first.

### Write code that leans on this

When there is a choice between a check you could forget and a type you cannot
construct, take the type. The framework already does:

```rust
// Not this -- `is_allowed` is a bool you can ignore.
if policy.is_allowed(&user, &post) { update(post); }

// This. `Verified` has no public constructor, is not Clone, and `update`
// takes it by value, so the check cannot be skipped, reused, or dropped.
// `update` takes the field mask too, and refuses a column outside it.
let verified = admission.resolve(rows)?;
let write = verified.update(dialect, &policy.writable(&user), changes)?;
```

### A page's query string is a struct

A page that reads `?tag=rust&page=2` declares what it reads, once, and the
route helper writes links from the same struct (`docs/tanstack.md`, T16,
T43 on). In a project with the `input` module:

```rust
// src/pages/posts/index.rs
#[derive(zod::Entry, brocanth_input::SearchParams, Clone, Default, PartialEq)]
pub struct PostsParams {
    #[text(max = 64)]
    pub tag: Option<String>,
    #[int(min = 1, max = 10_000)]
    pub page: Option<u64>,
}

pub type SearchParams = PostsParams;   // `pages!` reads this line

pub fn handle(ctx: &mut Ctx) -> Result<impl IntoResponse, Error> {
    let params: PostsParams = ctx.search_params()?;   // a bad value is a 400
    let next = PostsParams { page: Some(params.page.unwrap_or(1) + 1), ..params.clone() };
    let next = routes::posts::with(&next);            // "/posts?tag=rust&page=2"
    ..
}
```

- **Never format a query string by hand.** `routes::<page>::with(..,
  &params)` takes the route's arguments (the locale first, under
  `i18n-routing`), then the struct. It writes the keys in declaration
  order and leaves a field equal to its default out, so two equal values
  give one URL. A struct of another page is a type error.
- **A bad value is a 400 with a `help:` line.** Do not catch it and use the
  default. An unknown key is ignored; a missing or empty key takes the
  default.
- **Give every field a bound** in its zod rule. A query string is input from
  anyone.
- **Do not use `#[entry(strict)]`** on a search params struct: campaign keys
  (`utm_source`, `fbclid`) arrive on any URL.
- **A route in `routes!` declares its struct** with `search:`:
  `get "/posts" => posts::index, search: PostsParams;`. It gets the same
  `with` and `SEARCH_KEYS`. Do not write `search:` on a resource; give
  the page its own line.
- **Hand the struct to `meta`** for the canonical URL:
  `ctx.meta().search_params(&params)`. The canonical URL then keeps the
  declared keys only, in declared order, without defaults. Do not pass a
  URL with a query to `.canonical(..)` for this.
- **A route cache rule names the keys**: `.search_keys(routes::posts::SEARCH_KEYS)`,
  so a random key cannot make a new entry. A page that also reads keys of
  its own (a table's `sort`, `page`, filters) adds them, or keeps the whole
  query in the key.
- `src/pages/greeting.rs` in a project with `input` and `rsx` is the
  worked example, with its tests.

### A form is a struct

A form is one struct: it gives the parse, the rules, the markup, the 422
re-render and the test (`docs/form-builder.md`). In a project with the
`forms` module:

```rust
// src/pages/forms/signup.rs
#[derive(zod::Entry, brocanth_forms::Form, Debug)]
#[form(submit = "Create the account")]
pub struct Signup {
    #[text(min = 3, max = 16, slug)]
    #[label("Handle")]
    #[form(help = "Shown on your profile", autocomplete = "username")]
    pub handle: String,
    #[text(min = 8, max = 128)]
    #[form(secret, autocomplete = "new-password")]
    pub password: String,
}

pub fn handle(ctx: &mut Ctx) -> Result<impl IntoResponse, Error> {
    let form = Signup::blank_in(ctx);              // carries the CSRF field
    page(ctx, &form, 200)
}

pub fn handle_post(ctx: &mut Ctx) -> Result<impl IntoResponse, Error> {
    match ctx.form::<Signup>()? {                  // 400/413/415 through `?`
        Submitted::Good(signup) => { /* write */ Ok(Response::empty(303).with_header("location", "/")) }
        Submitted::Refused(form) => page(ctx, &form, 422),
        Submitted::Changed(form) => page(ctx, &form, 200), // an add or remove button
    }
}
```

```rust
// src/pages/forms/signup.rsx
pub fn SignupPage(form: &FormView<Signup>) -> Element {
    <Form form={form}>
        <ErrorSummary form={form} />
        <Field field={form.handle()} />            // a typo does not compile
        <Field field={form.password()} />
        <Submit form={form} />
    </Form>
}
```

- **Read with `ctx.form::<T>()?`.** Do not parse the body by hand, and do
  not write `T::parse(..)?`: `?` on a `zod::Faults` answers 500.
- **Draw the GET with `T::blank_in(ctx)` or `T::edit_in(ctx, &value)`.**
  `T::blank()` has no CSRF field, and its post is a 403.
- **A refused form re-renders from its view, with 422,** through the same
  render function as the GET. Never rebuild it from the row or from the
  parsed value: it holds what was typed (` 013`, `12a`). After a write
  refuses a value every rule passed, use
  `ctx.refused_after::<T>([("handle", "is taken")])?`.
- **Do not write an `<input>` for a field the struct has.** Use `<Field>`,
  or spread `form.<field>().attrs()` into your own markup.
- **Never type the CSRF field, `_method`, `enctype` or `novalidate`.**
  `<Form>` writes them. Never name a field with a leading `_`: the read
  removes such keys as the form's chrome, and the derive refuses one.
- **`<ErrorSummary>` goes first inside `<Form>`.** It is the only
  `role="alert"`; a field's error has no role.
- **A key the struct does not declare is dropped;** `#[entry(strict)]`
  refuses it in the summary.
- **A `hidden`, `readonly` or locked field is not a security check.** The
  person controls the body; the write checks what may change.
- **A secret (`#[form(secret)]`) is never drawn again,** and no message
  holds its text or its length.
- **A test submits the page's own form** and checks that a refused form
  keeps the typed values, the summary links each field, and a secret is
  not echoed. `src/pages/forms/signup.rs` is the worked example.
- **Read a field's messages in a test with `page.field_errors(name)`**
  and the summary with `page.error_summary()`: they follow the
  accessible links, not a class name.

#### A nested struct and repeated rows

A struct inside a form is `#[nested]`; repeated rows are a `Vec` of a
struct with `#[form(rows)]` (`docs/form-builder.md` §4.4 to §4.6, §14).
Both inner structs derive `Entry` and `Form`.

```rust
#[derive(zod::Entry, brocanth_forms::Form, Debug)]
#[form(submit = "Place the order")]
pub struct Order {
    #[nested]                                      // zod reads it too
    pub address: Address,                          // names `address.city`
    #[list(min = 1, max = 5)]                      // the count is zod's rule
    #[form(rows, extra = 1, row = "Line")]         // not `#[nested]` on a Vec
    pub lines: Vec<Line>,                          // names `lines.0.qty`
}
```

```rust
// src/pages/forms/order.rsx
<Field field={form.address().view()} />            // the fieldset, whole
<Fieldset field={form.lines().view()}>
    for line in form.lines().rows() {
        <Row field={line.view()}>                   // legend, marker, remove button
            <Field field={line.qty()} />            // a typo does not compile
        </Row>
    }
    <AddRow field={form.lines().view()} />
</Fieldset>
```

- **Match `Submitted::Changed`.** "Add line" and "Remove line 2" are
  submit buttons (`_form`); the server redraws the form with 200 and runs
  no rule. Never add a row with script, and never write a row's name or
  index by hand.
- **A row nobody filled is dropped** before the rules run; the later rows
  move up with their text and their messages, so an error never lands on
  the wrong row. A row of an edit form is kept: clearing it does not
  delete it, and its rules refuse it. Its remove button deletes it.
- **The caps are the entrance's.** 1000 fields, an index under 1000 and
  8 steps; past one is a 413, and a name no form draws (`lines.01.qty`,
  `a=1&a.b=2`) is a 400. Past `#[list(max)]` is a 422 beside the rows.
- `src/pages/forms/order.rs` is the worked example.

#### A form over a model, and the fields it may not change

A form that edits a row names the model, and lists only the columns the
screen edits (`docs/form-builder.md` §4.9, §4.10). The project needs
`model`; the lock reads `policy`'s masks.

```rust
#[derive(zod::Entry, brocanth_forms::Form, Debug)]
#[form(model = crate::models::post::Entity, submit = "Save the post")]
pub struct PostForm {
    #[text(min = 3, max = 120)]
    pub title: String,
    #[form(widget = "textarea")]
    pub body: String,
    pub published: bool,                          // locked for an author
}

// GET and POST build the same lock: the write mask for this subject
// (`writable_on_create` on a create page), and the read mask.
let current = PostForm::from_model(&row);
let lock = Lock::new(&PostPolicy.writable(&who), &current)
    .readable(&PostPolicy.readable(&who));

let form = PostForm::edit_in(ctx, &current).lock(&lock);              // GET

match ctx.form_locked::<PostForm>(&lock)? {                           // POST
    Submitted::Good(form) => {
        let mut post = Tracked::load(row);       // the row under the Verified admission
        form.apply(&mut post, &lock);            // this struct's columns, no locked one
        PostPolicy.writable(&who).check(post.changed())?;  // the enforcement
        match post.save(db).await {
            Ok(_) => Ok(Response::empty(303).with_header("location", "/posts")),
            Err(e) if e.is_invalid() => {
                let errors = brocanth_forms::model::pairs(e.errors().unwrap());
                page(ctx, &ctx.refused_after::<PostForm>(errors)?.lock(&lock), 422)
            }
            Err(e) => Err(e.into()),
        }
    }
    Submitted::Refused(form) => page(ctx, &form, 422),
    Submitted::Changed(form) => page(ctx, &form, 200),
}
```

- **A model form names only the columns the screen edits.** A field that
  is not a column does not compile; rustc lists the model's fields.
- **Write with `form.apply(&mut active, &lock)`.** It sets the form's
  columns and no other, so a key the body adds (`author_id=99`) never
  reaches a column. Never copy the body onto the model by hand.
- **The model's `#[validates]` rules run on the save.** A rule the form
  and the model both need is written twice. A refused save comes back
  with `ctx.refused_after` and `brocanth_forms::model::pairs`: each
  message beside its column's field, any other in the summary.
- **A field the subject may not change is locked, not hidden.** Build the
  `Lock` from `policy.writable(&who)` and `.readable(&policy.readable(&who))`,
  draw with `.lock(&lock)`, read with `ctx.form_locked`. A locked field
  is an `<output>` with no name; an unreadable one is not drawn at all.
  A body that names a locked field is a 422 that keeps the input.
- **The lock is not the enforcement.** The write checks
  `mask.check(tracked.changed())` with the `Verified` witness the handler
  holds. `src/pages/forms/profile.rs` is the lock's example;
  `crates/brocanth-forms/tests/model.rs` is the model form's, over a real
  table under a policy.

## What can still go wrong

The honest other half. **These need a human or a test, because the compiler
will not catch them**, and a model should flag them rather than assume them.

1. **A policy that compiles but permits everything.** `Pred::Always` is a legal
   policy. `pred.is_always()` exists so a test can assert against it — write
   that test.
2. **An absent value given the permissive reading.** `Bound::or_allow(None)`
   really is "allow", and it is spelled out in the diff on purpose. It compiles
   and it is sometimes right; read it every time.
3. **A command in a third-party crate that the linker drops.** Nothing references
   the crate, so nothing keeps it, and the command is silently absent from
   `--help`. The fix is `use their_crate as _;` and it is the one failure in
   the command system that is silent.
4. **Values in a cache or a blob store are bytes.** No schema, no versioning.
   Put the format version in the key.
5. **Adding a file under `src/pages` does not rebuild on its own.** Nothing
   referenced it yet, so cargo cannot see it — a new page does not route and
   a new `layout.rsx` does not wrap. `touch src/pages/mod.rs`. Editing or
   deleting an existing one is noticed, because every file the macros used is
   `include_bytes!`d by the expansion. A file added under `assets/` or
   `public/` is the same case, and the fix is `touch src/assets.rs`.
6. **Test suites that need a database skip themselves.** They say so loudly on
   stderr, but a green run is not a run — check whether
   `BROCANTH_TEST_DATABASE_URL` was set before believing a Postgres suite
   passed.

## The shape of the framework

Only what a model needs to place code correctly.

**The core is a router handing a request and a context to a handler.** It has
exactly three dependencies and a test that fails the build if a fourth kind
arrives. It has no logger, no database, no sessions, no templating and no TOML.

**Everything else is a plugin that must be named in `main`.** A plugin that is
not named is not compiled, not linked, and contributes nothing: no dependency
in the tree, no field on the context, no bytes in the binary. So when asked
"where does X come from", the answer is always a line in `main` — and if it is
not there, X is not in the binary.

**A plugin offers middleware; the application mounts it.** A plugin never
mounts itself, and the mount is a line in the application's own `src/app.rs`.

**A route is a file, and nothing else says so.** `src/pages/about.rs` is
`/about`; `src/pages/users/[id].rs` is `/users/{id}`. Adding a route is
writing the file: `brocanth_pages::pages!("src/pages")` in `src/pages/mod.rs`
reads the directory while the crate compiles and emits the `mod` lines and
`router()`. There is no list, so a table that disagrees with the filesystem is
not a state the project can be in. **Do not add a `mod` line or a
`routes.file(..)` row** — the first is a duplicate module, the second a
duplicate route, and both are build errors.

The verb comes off the handler's name — `handle` is GET, then `handle_head`,
`handle_post`, `handle_put`, `handle_patch`, `handle_delete`,
`handle_options`. The page's source is parsed to find them. A `pub fn
handle_*` outside that list is a build error naming the list; a page with no
handler is a build error; a private `fn handle_*` is a helper.

**A handler may be `async`.** `pub fn handle` and `pub async fn handle` are
both handlers, and so are the other verbs; `pages!` reads `async` off the
signature and awaits that one. Write `async` when the page waits on
something — a database, another service — so the wait holds no thread:

```rust
pub async fn handle(ctx: &mut Ctx) -> Result<impl IntoResponse, Error> {
    // `ctx.db()` is the shape `brocanth-db` will give; any future works.
    let rows = ctx.db().json(query).await?;
    Ok(render(rows))
}
```

A page that waits on nothing stays a plain `fn`. Both kinds share one
table, one `Handler` type and one middleware chain. The future must be
`Send`: do not hold an `Rc`, a `RefCell` borrow or a non-`Send` cursor
across an `.await`. The compiler error points at the `Box::pin` in the
`pages!` expansion, not at the value.

**An async handler can be cancelled at any `.await`.** A future is
droppable, so a client that disconnects can abandon the page mid-request,
and the code after that `.await` never runs. A sync handler could not be
stopped; an async one can. So do not leave state half-written across an
`.await` unless it is correct to stop there. The hard case is cleanup that
is itself a future: a transaction whose rollback is async does not roll
back when its future is dropped. Commit or roll back before the next
unrelated `.await`, or make the cleanup synchronous (`Drop`). A panic in an
async handler is the same case: a cancellation at the last `.await`, plus
an unwind. `docs/async-handlers.md` §13.7 has the argument.

**A page may stream, and only when it must.** A page answers with a whole
body by default, so a failure is a clean 500. `Response::events(stream)`
(server-sent events) and `Response::stream(status, content_type, stream)`
answer with a body that is written after the handler returns. A failure
halfway is then a truncated body, not a 500. Build the stream with
`brocanth_server::sse::channel`, not with a hand-written `poll`:

```rust
pub async fn handle(_ctx: &mut Ctx) -> Result<impl IntoResponse, Error> {
    let (events, stream) = brocanth_server::sse::channel(16);
    tokio::spawn(async move {
        // `Err`: the client left or the server is stopping. Stop producing.
        while events.send(Event::new("tick").with_event("clock")).await.is_ok() {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    });
    Ok(Response::events(stream.heartbeat(Duration::from_secs(15))))
}
```

Give a long-lived stream a heartbeat: the server learns that a client left
only when a write fails. The response hooks see the headers of a stream and
never its body. A layer that rewrites `response.body` sees an empty string
for a stream; leave `response.stream` alone.

**A middleware layer is async too.** A generated project mounts its layers
on an `AsyncMiddlewareStack`. A layer is a function with a named lifetime.
It lends the context to the rest of the chain with `next.run(&mut *ctx)`
and has it back after the `.await`. `src/plugins/logging/mod.rs`, when that
module is chosen, is the example to copy.

**A command is a struct.** `#[cmd]` on a `clap::Args` struct makes it a
subcommand of the project's own binary, registered at link time. There is
no list to add it to.

**A view is a `.rsx` file beside the page it renders**, when the project asked
for one. `--with rsx` writes `src/pages/index.rsx` next to `src/pages/index.rs`
and `rsx::load_dir!("src/pages")` compiles the tree into the binary, so a
template needs no registration: the directory is the registry. A component is a
function returning `Element`; its parameters are struct fields at the call
site, so a wrong one is a build failure naming the right ones. One macro
reaches them from a handler: `html!(ctx, views::index::Index { title })`,
which returns the handler's own `Result`. It takes the context because the
request can ask for part of a document; see `rsx-htmx` below.

**A page never names its layout, and neither does anything else.**
`layout.rsx` wraps every page in its directory and below, as `layout.cr` does
in Crystal's page_router. `html!` reads that off the directory tree while the
crate compiles: it knows which file it was written in, walks up to `src/`, and
wraps the page in every `layout.rsx` it passes. Layouts stack root to leaf,
there is no chain to keep in step, and deleting a `layout.rsx` removes exactly
that layer. A layout takes `children: Element`, and may also take
`layout: &str`, which `html!` fills with the URL prefix that layout covers.
Those two are the only parameters it fills. `render` is the same thing with no
layout, for a fragment.

Without `--with rsx` there is no `html!`, no `views` module and no template
engine in the tree — check `Cargo.toml` before writing markup.

**Two choices sit inside rsx, and are named for it**: `rsx-tailwind` and
`rsx-htmx`. Either one brings `src/assets.rs`, where
`brocanth_assets::assets!("assets", "public")` embeds every static file —
`assets/` fingerprinted and cached for a year, `public/` verbatim with an
ETag. Reference one with `assets::url("css/site.css")`, never by hand, and
never add a `.css` to a page by writing a path. A basename starting with `_`
is an input and is not published.

**`rsx-htmx` makes a layout skippable.** `<Link to={routes::…::path(7)}>`
renders a plain `<a href dp-boost>`, so `to` takes a route helper and a dead
link does not compile. A layout marks what a swap may replace with
`dp-layout={layout}` on the element wrapping exactly the children — nothing
else, or that element is replaced too. A request carrying `DP-Partial: n`
drops the outermost `n` layouts, which `html!` resolves as a `match` over the
chain it already knows. A handler never reads the header.

**A swap replaces; `dp-swap="morph"` merges.** Replace is the default and is
right for navigation. Write `dp-swap="morph"` on a form that re-renders its
errors, a search box above live results, or a panel with open `<details>`:
focus, the caret, typed values and scroll positions survive. Give each row or
card that can move an `id`. `dp-morph-reset` on a field makes the server's
value win; `dp-morph-skip` leaves a widget's subtree alone. The handler sends
the same HTML either way (docs/middleware.md §9). In a `dp-post` response,
`Oob::morph` (`dp-swap-oob="morph"`) merges an out-of-band element into the
element with its id, in a GET response as well.

**A region that must stay fresh is a `Region`; a write names its keys.**
`dp::Region::new("inbox", url).key(..).refetch(Refetch::FOCUS)` writes the
attributes dp-query reads: spread `region.attrs()` on the element. A write
answers with `Oob` when it knows the regions it changed, and with
`brocanth_cache::dp::invalidate(cache, tags)` when it cannot know the page:
the helper drops the stored pages, then writes `DP-Invalidate`, and the
browser refetches each region whose `dp-key` holds a key. Without a route
cache, `Directive::swap().invalidate(key)`. Never poll under 5 s
(`Region::every` refuses it), and add no JSON endpoint for a region: it is
HTML from its own handler. A `dp-get` on a `<form>` sends its fields, as a
GET form does (docs/tanstack.md §5).

### The crates, and what each is for

| Crate | Reach for it when |
|---|---|
| `brocanth` | the core: routing, context, plugins, hooks |
| `brocanth-config` | TOML/JSON/YAML/env config, with provenance per value |
| `brocanth-policy` | a typed predicate: row-level authorization, as SQL or in memory |
| `brocanth-resource` | typed CRUD routes derived from an entity and a policy |
| `brocanth-events` | publishing row changes; the model↔realtime seam |
| `brocanth-realtime` | broadcasting changes to subscribers by audience |
| `brocanth-auth` | OAuth2, passwords, sessions, MFA, impersonation |
| `brocanth-storage` | blobs, content-addressed, local disk or Postgres |
| `brocanth-cache` | a cache in Postgres on an unlogged table |
| `brocanth-jobs` | a persistent queue and cron |
| `brocanth-model` | the model layer: SeaORM, validations, migrations |
| `brocanth-command` | the `#[cmd]` attribute and the command runner |
| `brocanth-admin` | a Django-shaped backoffice over the schema |
| `brocanth-backoffice` | the admin as a service of its own: the tab data contract and the second binary |
| `brocanth-schema` | zod-shaped validation, feeding OpenAPI |
| `brocanth-forms` | a form drawn from the struct it reads: markup, 422 re-render, `ctx.form` |
| `brocanth-server` | the HTTP server, and its bridge to the core |
| `brocanth-pages` | `pages!` and `html!`: the route table and the layouts, read off `src/pages` |
| `brocanth-assets` | `assets!`: static files embedded, fingerprinted or verbatim |
| `brocanth-i18n` | translations: catalogs checked at build time, locale negotiation, CLDR plurals, numbers and dates |

`rsx` is the one dependency in this list that is not a brocanth crate. It has
its own repository, so `--brocanth-path` does not reach it and the generated
manifest fetches it by git.

**Postgres only (2026-11-11): RLS and one database keep the framework
simple.** There is no SQLite backend, feature or test path. Do not add one.

## Conventions that are not in the code

A model cannot infer these from the source, so they are written here.

- **Never `cargo fmt` the whole workspace.** It is not fmt-clean, and doing so
  buries a real change in hundreds of unrelated whitespace lines. Format only
  the files you wrote.
- **A comment explains *why*, next to the decision.** This codebase does not
  write `// increment i`. It writes the reason a choice was made and what was
  chosen against, because that is the thing a reader cannot recover.
- **A test name is a sentence describing the guarantee.**
  `a_stalled_subscriber_does_not_stall_the_broadcaster`, not `test_broadcast`.
- **A limit gets written down rather than discovered.** If something cannot be
  done, say so in the docs where someone would look for it, with what it would
  take.
- **A test submits the page's own form.** Do not type a form's action URL,
  its CSRF token or its hidden fields into a test. Use
  `brocanth_test::TestResponse::form` (or `Form::from_page` on markup),
  then `fill`, `check`, `select`, `attach` and `submit`. The form reads
  the action, the method, the hidden fields and the defaults from the
  page, so the test fails when the page is wrong. See
  `crates/brocanth-test/README.md`.
- **Assert on work done, not on wall-clock time.** A test that measures
  elapsed milliseconds flakes on a loaded machine. Count reads, count
  allocations, use a barrier so the test deadlocks instead of flaking.

## When you are stuck

Read, in this order:

1. `PLAN.md` — the argument the project is built on. §8 is modularity and
   governs everything; §9 is authorization; §10 is realtime.
2. The crate's own `src/lib.rs` doc comment. Every crate opens with what it is
   for and what it refuses to do.
3. `docs/getting-started.md` for the CLI, `docs/async-handlers.md` for how a
   route awaits, `docs/pocketbase-surface.md` for what brocanth is measured
   against and what it declines.

If a seam you need does not exist, **that is a gap in the core to be widened,
not a plugin to special-case** — `PLAN.md` §8 says so explicitly. Say that
rather than working around it.
