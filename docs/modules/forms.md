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
| Adapts to | [`middleware-csrf`](middleware-csrf.md): every form the request draws carries the CSRF field, and the example's tests check the 403 without it; [`meta`](meta.md): a refused page's title starts with `Error: `; [`i18n-routing`](i18n-routing.md): the example's tests open `/forms/signup` under the locale segment |
| Contributes | `AgentsSection` `forms`: how a page draws and reads a form |
| Collects | none |
| Exports | none |
| Hooks | none |
| Options (build time) | none |
| Settings (run time) | none |
<!-- end generated: capabilities -->

## What it writes

- `src/pages/mod.rs`: `Submitted<T>` (`Good`, `Refused`), `ctx.form::<T>()`,
  `ctx.form_input()`, `ctx.refused_after::<T>(errors)`, and
  `impl brocanth_forms::Chrome for Ctx`, which gives `T::blank_in(ctx)`
  and `T::edit_in(ctx, &value)` the request's CSRF field.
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

## Decisions

- **`ctx.form` reads through the `input` entrance.** A urlencoded, a
  multipart (its text fields) or a JSON body. An unreadable body is a 400,
  413 or 415 through `?`, never a 500.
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

## Read more

- [The form builder](../form-builder.md), §11 phase 2 and "Phase 2 as
  built"
- [The entrance](../input.md)
- Source: [`crates/brocanth-forms/src/scaffold.rs`](../../crates/brocanth-forms/src/scaffold.rs)
