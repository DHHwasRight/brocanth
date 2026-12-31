# `forms`

Forms drawn from the struct they read: the markup, the 422 re-render with what was typed, the test.

The wizard calls it: *Forms drawn from the struct they read, with the 422 re-render*.

| | |
|---|---|
| Categories | **Renderer**, Enhancer, Routes |
| Wizard question | Doors |
| Default | off |
| Presets | none |
| Part of | nothing |
| Conflicts | [`static`](static.md): this module needs a running server |
| Outside the runtime | no |
| Crates | `brocanth-forms`, `brocanth-test` (dev) |
| Without it | no form builder; a page writes each `<label>`, `<input>` and error by hand |

<!-- generated: capabilities -->
## Capabilities

Generated from the manifest; do not edit. `docs_check` compares it. After a manifest change, run `BROCANTH_BLESS=1 cargo test -p brocanth-cli --bin brocanth -- docs_check`.
An option is set at build time in `src/modules/forms.rs`. A setting is read at run time from these layers, lowest first: the default, the module file, the config file (with a `ConfigSource`), the environment, the flags.

| | |
|---|---|
| Needs | [`input`](input.md): `ctx.form` reads the body through the entrance `input` writes; [`rsx`](rsx.md): the shipped components and the example page are rsx templates |
| After | [`input`](input.md), [`rsx`](rsx.md) |
| Provides | none |
| Requires | none |
| Uses | none |
| Adapts to | [`middleware-csrf`](middleware-csrf.md): every form the request draws carries the CSRF field, and the example's tests check the 403 without it; [`meta`](meta.md): a refused page's title starts with `Error: `; [`i18n-routing`](i18n-routing.md): the examples' tests open their pages under the locale segment; [`model`](model.md): `brocanth-forms` gets its `model` feature: `#[form(model = Entity)]` writes `from_model` and `apply`, and AGENTS.md says how to use them; [`i18n`](i18n.md): a form's labels, messages, summary, row buttons and `Error: ` title come from the `[forms]` keys of the catalogs in the request's locale, and the examples' tests check French pages |
| Contributes | `AgentsSection` `forms`: how a page draws and reads a form |
| Collects | none |
| Exports | none |
| Hooks | none |
| Options (build time) | none |
| Settings (run time) | none |
<!-- end generated: capabilities -->

## What it writes

- `src/pages/mod.rs`: `Submitted<T>` (`Good`, `Refused`, `Changed`;
  `brocanth_forms::Submitted`, re-exported), `ctx.form::<T>()`,
  `ctx.form_locked::<T>(&lock)`, `ctx.form_input()` (the entrance's form
  path: dotted names read as paths), `ctx.refused_after::<T>(errors)`,
  and `impl brocanth_forms::Chrome for Ctx`, which gives
  `T::blank_in(ctx)` and `T::edit_in(ctx, &value)` the request's CSRF
  field.
- `src/pages/forms/order.rs` and `order.rsx`: `/forms/order`, the example
  of a nested struct and rows (phase 3), with its own tests: a good order
  redirects and its blank line is dropped; add and remove redraw the rows
  with 200 and keep what was typed; an error stays on its line after a
  blank line is dropped; a missing city is refused inside its fieldset;
  no line at all is refused on the lines; "Add line" is not drawn at the
  cap; a name no form draws is a 400 and a huge index a 413.
- `src/pages/forms/profile.rs` and `profile.rsx`: `/forms/profile`, the
  example of a lock (FB32), with its own tests: a locked field is an
  `<output>` with its value and no name, a good form redirects, and a
  body that names a locked field is a 422 that keeps the input.
- With `model`: the `model` feature of `brocanth-forms`, so
  `#[form(model = Entity)]` compiles, and two more rules in `AGENTS.md`.
- With `i18n`: `form_text` and `form_number` on the `Chrome` impl, which
  read the `[forms]` keys the `i18n` module writes into
  `locales/en.toml` and `locales/fr.toml`. A form's labels, help,
  choices, submit text, messages, summary and `Error: ` title follow the
  request's locale. The examples get French tests: a French page's words,
  a French message that never says the secret, a locked field in French,
  and rows whose buttons and summary speak French.
- `src/pages/forms/signup.rs` and `signup.rsx`: `/forms/signup`, the
  example form, with its own tests: a good form redirects, a refused one
  is a 422 that keeps what was typed and links each field from the
  summary, a secret is never echoed, an unknown key and the chrome never
  reach the struct, a strict struct refuses the unknown key; with
  `middleware-csrf`, a post without the token is a 403; with `meta`, the
  refused page's title starts with `Error: `.
- `AGENTS.md`: `## Forms`, the rules for an agent.

No plugin and no setting: a form needs nothing started at boot.

## Settings

None.

<!-- generated: upgrading -->
## Upgrading

Generated from the manifest's `Upgrade` declarations; do not edit. `brocanth upgrade` prints these steps for a project at an older revision, and records them in `brocanth.lock` until `brocanth upgrade --done forms@<revision>`. This module writes revision 4; revision 1 covers a project from before revisions.

- **Revision 4**: a form's labels and messages follow the request's locale with `i18n`; `ctx.refused_after` takes a model rule's message, which `brocanth_forms::model::messages` gives.
  - **By hand**: in `src/pages/mod.rs`, change the `errors` parameter of `Ctx::refused_after` to `impl IntoIterator<Item = (&'a str, impl Into<brocanth_forms::message::Said<'a>>)>`, as a new project writes it. Why: a model's own messages come back translated through `brocanth_forms::model::messages`; `pairs` still works, in English.
  - **By hand** (only with [`i18n`](i18n.md)): copy `form_text` and `form_number` of `impl brocanth_forms::Chrome for Ctx` in a new project's `src/pages/mod.rs` into yours. Why: they read the `[forms]` keys the `i18n` module writes into the catalogs; without them every form stays English.
- **Revision 3**: nested structs (`#[nested]`) and rows (`#[form(rows)]`): `ctx.form` reads dotted names (`lines.0.qty`), and `Submitted` is `brocanth_forms::Submitted` with a third arm: add `Submitted::Changed(form) => page(ctx, &form, 200)` to each `match ctx.form::<T>()?` and `ctx.form_locked`; `/forms/order` is the example.
- **Revision 2**: `ctx.form_locked::<T>(&lock)` reads a form whose locked fields come from the row; `/forms/profile` is its example; with `model`, `#[form(model = Entity)]`.
<!-- end generated: upgrading -->

## Decisions

- **`ctx.form` reads through the `input` entrance.** A urlencoded, a
  multipart (its text fields) or a JSON body. An unreadable body is a 400,
  413 or 415 through `?`, never a 500.
- **Dotted names are paths on the form path only.**
  `Entrance::form_input` reads `address.city` and `lines.0.qty` as a
  nested value, under caps (1000 pairs, an index under 1000, 8 steps;
  413 past one). `ctx.read`, `ctx.search_params` and the query string
  read as before (FB21, FB53).
- **Three answers.** `Submitted::Changed` is an add or remove button of
  a rows field: no rule ran, and the page draws the form again with 200.
  A page with no rows still matches it (revision 3).
- **An edit row is kept.** Clearing it does not delete it; its remove
  button does (FB56).
- **The chrome never reaches zod.** A name that starts with `_` (`_method`,
  the CSRF field, `_form`) is removed before the parse, so a
  `#[entry(strict)]` struct still reads a body that carries them (FB28).
- **The token comes from the request.** With `middleware-csrf`, the
  `Chrome` impl reads `CsrfToken` from the request state; `<Form>` writes
  it. Without it, `form_csrf` is `None` and the form carries no token.
- **No `dp-post` yet.** The project's `public/dpswap.min.js` (from
  `rsx-htmx`) carries dp-swap, dp-morph, dp-query and dp-window, not
  dp-mutate, so a form posts as a plain form and its 422 is a new page.
  `FormView::enhance(true)` waits for a project that serves dp-mutate.
- **`Error: ` in the title needs `meta`.** Without it, the layout's
  `<title>` is one constant for every page and no page sets it.
- **The lock's example needs no `model` and no `policy`.** Its lock is a
  function and its row a constant, so every project with `forms` builds
  and tests it. A page with both modules builds the lock from the
  policy's masks and the row through a model form (FB49).
- **The catalogs have one writer.** With `i18n`, the `i18n` module writes
  the `[forms]` keys into each catalog (as it writes `[table]`), and
  this module writes the code that reads them. A form's own keys are
  `forms.<struct in snake_case>.<path>.label` (and `help`,
  `placeholder`, `says`, `choices.<value>`, `row`) and
  `forms.<struct>.submit`, the path with no row index;
  a key left out keeps the struct's literal. A message is built from
  the rule's code and limit, never from the value (FB71 to FB78).
- **A model's message is translated by its code.** `ctx.refused_after`
  takes `brocanth_forms::model::messages(&errors)`: a rule's default
  message is translated, words the model's author wrote are not.
- **No model form example in the project.** The `model` module writes no
  table, and a generated project's page tests run with no database. The
  worked example is `crates/brocanth-forms/tests/model.rs`, over a real
  table under a policy (FB50).

## Read more

- [The form builder](../form-builder.md), §11 phases 2, 3, 4 and 7,
  "Phase 2 as built", "Phase 4 as built", "Phase 3 as built" and "Phase
  7 as built"
- [The entrance](../input.md)
- Source: [`crates/brocanth-forms/src/scaffold.rs`](../../crates/brocanth-forms/src/scaffold.rs)
