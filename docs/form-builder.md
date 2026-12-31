# Form builder: one struct, one form

Status: accepted 2026-12-30; phases 0–2 (flat) and 4 first. Phase 0
(`Choice` only) is built in zod; phase 1 is built: `crates/brocanth-forms`
and `crates/brocanth-forms-macros`; phase 2 (flat structs) is built: the
`forms` module and `ctx.form` (§12); phase 4 (flat structs) is built:
model forms, `Lock` and `ctx.form_locked` (§13); phase 3 is built: nested
structs, rows and the dotted unflatten (§14); phase 6 is built: the
admin on the shared view (§15); phase 7 is built: a form's labels and
messages in the request's locale (§16). The decisions number
FB1 on. The owner answered §10 on 2026-12-30 (FB19–FB27),
after four independent reviews (design fit, rollout, correctness, skeptic);
their findings are FB28–FB37. No question stays open.

Read first: `docs/input.md` (the entrance, `Sent`, the 422),
`crates/brocanth-input/src/rerender.rs` (`FieldErrors`, `rerender`),
`crates/brocanth-input/src/described.rs` (the route table names "a form
builder" as one of its readers), zod's `src/node.rs` (`Node`, `Field`,
`Pick`), `src/choice.rs` (`Choice`, `OneOf`) and `src/give.rs` (`Give`),
`crates/brocanth-forms/README.md`, `crates/brocanth-admin/src/form.rs` and
`templates/form.rsx`, `crates/brocanth-admin/src/inline.rs`,
`crates/brocanth-test/src/form.rs`, `crates/brocanth-policy/src/mask.rs`,
`docs/attachments.md` (A8, A11, A12; on its branch until it merges).

## 0. Decisions, one line each

| # | Decision |
|---|---|
| FB1 | "Form builder" means a typed form: one Rust struct gives the parse, the rules, the markup, the 422 re-render and the test. It does not mean a form designed at run time and stored in the database. |
| FB2 | The struct that derives `zod::Entry` is the one source of fields, rules, labels and messages. The builder reads `T::describe()` (`zod::Node`). It adds no second rule language. |
| FB3 | A second derive, `brocanth_forms::Form`, carries what zod cannot know: widget, help, placeholder, `autocomplete`, `accept`, submit text. It writes one accessor method per field, on `{Struct}Fields`, which `FormView<T>` dereferences to. |
| FB4 | The builder owns state and attributes, not looks. A `FieldView` gives the name, id, value, errors and every `aria-*` and constraint attribute. A component library spreads them. The crate ships one plain set of rsx components. |
| FB5 | A refused form keeps the submitted text, never a value rebuilt from the parse or the row. |
| FB6 | A field's name is its dotted path: `address.city`, `lines.0.qty`. The entrance (brocanth-input, on the `ctx.form` path) unflattens a flat form by dots before zod reads it (amended by FB21). The name, the `FieldErrors` key and the fault path are one string. |
| FB7 | `ctx.form::<T>()` returns `Submitted::Good(T)`, `Refused(FormView<T>)` or `Changed(FormView<T>)`, and `?` answers an unreadable body with 400, 413 or 415. |
| FB8 | Repeated fields render their rows plus `extra` blank rows. Add and remove are submit buttons; the server re-renders with 200. No script is needed. |
| FB9 | The `<Form>` component writes the CSRF field, the `_method` field and the `enctype` itself. The struct's field types decide `multipart/form-data`. |
| FB10 | A policy `FieldMask` locks fields: a locked field renders read-only, the parse does not read it, and `apply` does not write it. A body that names a field the mask locks at POST time is a 422 that keeps the input (amended by FB32; it was a 403). The lock is for the screen; the write still checks the mask against the changed columns. |
| FB11 | A model form is an explicit struct with `#[form(model = post::Entity)]`. The derive checks at compile time that each field is a column of a compatible type, and writes `from_model` and `apply`. |
| FB12 | The admin keeps its runtime descriptor and builds the same `View` value. One view layer, one `FieldErrors` (in `brocanth-input`, FB19), one set of attributes serve typed forms and the admin. |
| FB13 | A file field holds an `Upload`. With `attachments`, a refused form has already put the file in the indexed store, unclaimed, and the re-render carries a signed token for it in the chrome field `_upload:{path}` (FB31). Without `attachments`, the re-render asks for the file again. |
| FB14 | Labels and messages go through `brocanth-i18n` when the project has it. A message is built from the fault's code and numbers, not parsed from English. |
| FB15 | `dp-post` is an attribute on the same form. The form works with no script; with the script, a 422 swaps the form in place. |
| FB16 | Tests need no new client. `brocanth_test::Form` already submits the page's own form; it learns dotted names, rows and an assertion that finds a field's error through `aria-describedby`. |
| FB17 | ~~jt (JSON) gets a form description only in the last phase.~~ Dropped by FB23. |
| FB18 | The work lands as a new crate, `brocanth-forms`, and a `forms` module behind its `scaffold` feature. The module needs `input`. |
| FB19 | §10 Q1: a separate crate `brocanth-forms` (and its derive crate `brocanth-forms-macros`) and a module `forms`. `FieldErrors` stays in `brocanth-input`; `brocanth-forms` re-exports it. The other way round is a cycle (input → forms → input). The admin will need the view without zod: a `brocanth-forms` feature for that, like `brocanth-table`'s `runtime`, is planned for phase 6 and not built now. |
| FB20 | §10 Q2: forms read zod only. No `Valid<T>` bridge. Whether `validation` (`brocanth-schema`) retires is a separate decision: it is in the JSON API preset and in the CLI registry. |
| FB21 | §10 Q3: `Choice`, `Node::OneOf` and the refusal of a dot or a leading digit in `#[name]` go in zod. The dotted unflatten and its caps go in brocanth-input's entrance, on the `ctx.form` path only, for a urlencoded and a multipart body. Never inside zod's `Input::form` or `Input::query`: they share `pairs`, so the change would also change how query strings and `ctx.search_params` read, and it would reach generated projects silently through a `cargo update` of zod's git main. A cap answers 413 at the entrance; a count past `#[list(max)]` is zod's `too_big`, a 422. |
| FB22 | §10 Q4: a rule both the form and the model need is written twice. `refused_after` brings the model's `Errors` back beside each field. It takes the raw submitted input, not the parsed value (a parse normalises ` 013` to `13`, and FB5 keeps ` 013`). A model error on a column the form does not draw goes to the summary as `Column: message`. |
| FB23 | §10 Q5: no JSON form description. Phase 8 is dropped; jt keeps the `application/problem+json` 422 it has. |
| FB24 | §10 Q6: the admin keeps Django's `{model}-{n}-{column}` names. `FieldView` takes its `name` string from the builder, so the typed derive and the admin fill one view with two naming rules. Phase 6 writes no `required` on an admin inline row: a blank extra row would then block the submit. |
| FB25 | §10 Q7: `<Form>` always writes `novalidate`. The constraint attributes stay, as hints for assistive technology and for a script. Only the error summary has `role="alert"`; a field's error element has no role. `View::title` puts `Error: ` before the page title when the form has a message. After a 422 swap, dp-mutate moves the focus to `[data-error-summary]` (docs/middleware.md M14). |
| FB26 | §10 Q8: forms designed at run time are out. A survey module would be a separate design. The view keeps no derive-only assumption: `View` and `FieldView` are plain values with public fields, which the admin builds from its runtime descriptor. |
| FB27 | §10 Q9: plain semantic markup with `data-` hooks and no class, also in a project with rsx-tailwind (as T27 for tables). brocanth-ui is opt-in: a project spreads `attrs()` into its components. `FieldErrors::render` keeps `class="field-error"` and `role="alert"` byte for byte: it is the contract of hand-written pages with no summary (its README, the admin, the dp tests). The forms components do not call it; they write `data-field-error`. |
| FB28 | An unknown key (`is_admin=1`) is dropped by zod's read and never reaches the value: the struct has no field to hold it. A `#[entry(strict)]` form refuses it instead, in the summary. A name that starts with `_` is the form's chrome (`_method`, `_form`, the CSRF field, `_upload:`), the derive refuses a field with one, and the read removes such keys before zod sees the body. A `hidden` or `readonly` field is still input the person controls. |
| FB29 | Widgets keep FB5: a whole number is `type="text" inputmode="numeric"` (a number input clears `12a`), a decimal `inputmode="decimal"`; a date is `type="date"` while its text is `YYYY-MM-DD` or empty, else `type="text"`. A `bool` is never `required`; an unticked box reads as `false` and an unticked group as an empty list. |
| FB30 | A select whose held value is outside its choices (forged or stale) draws a leading empty option, chosen, and no other; so does a blank required select and every optional one. Radios with such a value check none. |
| FB31 | A refused upload's token lives in the chrome field `_upload:{path}` (no dot after the prefix is read as a path, and the `_` keeps it out of zod). It binds the storage key, the owner, the expiry, the form struct's name and the field's path, all signed with the application's key. |
| FB32 | A locked field has no control and posts nothing, so the read must not require it and `apply` must not write it. `ctx.form_locked::<T>(&lock)` takes a `Lock` (the mask and the current value): a locked field is read from the current value, not from the body. A body that names a field the mask now locks is a 422 that keeps the input and says the field can no longer be changed: the mask may have changed between the GET and the POST. |
| FB33 | A secret (`#[form(secret)]`, `widget = "password"`) is never drawn again, in an edit form or a refused one, and no message holds its text. zod's messages carry counts, never the text; phase 7's `{found}` is never filled for a secret and is off by default. |
| FB34 | Rows (phase 3) keep each error on its own row: when blank rows drop and gaps close, the read re-indexes the body, and the re-render uses the same new indexes for the text and for the faults. Index syntax, duplicates and conflicts are in §4.4. |
| FB35 | `testing::round_trip` cannot cover a field the form never draws back: a secret, a file, a locked field. It panics with a `help:` line that names the field; a page test covers those. |
| FB36 | `FormView`'s builder methods are `at`, `verb`, `csrf`, `enhance`, so an accessor named after a field cannot be hidden behind `method` or `action`; the derive refuses a field named after one of them. |
| FB37 | Phases in the owner's order: 0 (`Choice` only), 1, 2 (flat structs), then 4. Phases 3, 5, 6 and 7 wait for a real form that needs them. Phase 8 is dropped. |
| FB38 | Phase 2: `ctx.form::<T>()` returns `Result<Submitted<T>, Error>` with two variants, `Good(T)` and `Refused(FormView<T>)`. `Changed` comes with phase 3: only an "add a row" or "remove" button sends `_form`, and no form has rows before then. An unreadable body is the `Error` (400, 413, 415). |
| FB39 | The request's chrome reaches a form through a trait, `brocanth_forms::Chrome` (`form_csrf`), which the generated `Ctx` implements. `T::blank_in(ctx)`, `T::edit_in(ctx, &value)`, `read_in` and `refused_after_in` use it. No new public method on `FormView`: it would hide a field accessor of the same name (FB36). |
| FB40 | Messages are English built from the fault's code and limit, in one function, `brocanth_forms::message::message`, which phase 7 replaces with the catalog lookup. A field with `#[says]` speaks with those words for every fault. A message never holds the value or the number zod found: for a secret that number is its length (FB33). |
| FB41 | Focus without script: the error summary carries `autofocus`. It is drawn only on a refused form, so a first visit never jumps; a refused page that loads whole lands on the summary, as GOV.UK's script does; after a swap, dp-mutate focuses it (M14). Nothing (the other option) leaves a keyboard user at the top of a page whose problem is further down. |
| FB42 | `Error: ` in the page title needs the `meta` module: the example page calls `ctx.meta().title(form.view().title(..))`. Without `meta`, the layout's `<title>` is one constant for every page and no page sets it; the summary with `role="alert"` and `autofocus` is then the signal. |
| FB43 | Phase 2 turns `enhance` (`dp-post`) on nowhere. A generated project's `public/dpswap.min.js` (`rsx-htmx`) carries dp-swap, dp-morph, dp-query and dp-window, not dp-mutate, so nothing would read `dp-post`. When a project serves dp-mutate, the success answer to a `dp-post` must be `DP-Redirect`, not 303: fetch follows a 303 and dp-mutate would swap the next page into the form. |
| FB44 | Two §4.7 checks are not built: a startup error for a PUT, PATCH or DELETE form without `MethodOverride`, and a debug panic for a POST form with no token in a project with `middleware-csrf`. A form's verb is chosen per request, after startup, and the rsx components cannot see the project's modules. The rule is in AGENTS.md (`blank_in`, never `blank`), and the example's test posts without the token and gets the 403. |
| FB45 | brocanth-forms has a `runtime` feature (on by default through `rsx`; zod, the derive, the input entrance) and a `scaffold` feature (off). The CLI takes `scaffold` alone with `default-features = false`, as for `input` and `table`, so `brocanth create` links no form runtime. |
| FB46 | Phase 4: `Lock<T>` takes the policy's `FieldMask<C>` (`Policy::writable`, or `writable_on_create` on a create page) and the current value, or `Lock::from_fn(writable, &current)`. A field matches a column by its name in the struct (`Hint::column`), which in a model form is the model's column and `Column::name`. A field that names no column of the mask's entity panics with a `help:` line: the form and the mask are about two tables, and a guess either way is wrong (as `MaskViolation::UnknownField`). `brocanth-policy` joins the `runtime` feature; it links `thiserror` and nothing else. |
| FB47 | `Lock::readable(&policy.readable(&who))` (T126): a column the read mask refuses is withheld, that is locked and not drawn at all, and the form never writes it. An open control for it would be empty, and a submit would write the empty value over one the subject cannot see. So a column that is writable but not readable cannot be edited through a form. |
| FB48 | `FormView::lock(&lock)` is a builder method, so `lock` joins the names a field cannot take (FB36). A locked name in the body puts `message::locked()` ("Can no longer be changed") on the field, and the summary reads `Title: Can no longer be changed`; phase 7 translates it with the rest. A locked field's current value goes through the form's rules too: a stored value that breaks them refuses the form on a field the person cannot change. Accepted: the form's rules hold for the stored rows it edits. |
| FB49 | The `forms` module adapts to `model` (the `model` feature of `brocanth-forms`, two AGENTS.md rules) and not to `policy`: the lock takes a mask as a value, so a project with `policy` needs no other code. The lock's example, `/forms/profile`, uses `Lock::from_fn` and a constant row, so every project with `forms` builds and tests `ctx.form_locked`. |
| FB50 | No generated model form example. The `model` module writes no table, and a generated project's page tests run with no database; an example table would be a migration every project with `forms` and `model` carries. The worked example is `crates/brocanth-forms/tests/model.rs`: Postgres, a schema of its own, a policy, and the write a page makes (the admission, the `Verified` witness released to a row lock taken under its condition, `apply`, `mask.check(tracked.changed())`, the save through the model's hooks), as `brocanth-admin-model`'s `update_locked_of` writes under its scope. |
| FB51 | The column check is the field access itself: `model.<field>` in `from_model` and `active.<field>` in `apply`, spanned on the form's field, so rustc names the field and lists the model's. The type check is `Into` both ways. trybuild pins the missing column only: rustc's message for a wrong type lists every `From` impl in the dependency graph, and its text changes with a `cargo update`. |
| FB52 | `from_model` and `apply` are inherent methods the derive writes, not a trait: a page calls them with no import (as the accessors, §8). The derive's code names `::brocanth_forms::model::sea_orm`, so a project names one crate. `apply` sets each open field's column, even to the same value: `Tracked::changed()` counts only a different value, so the mask check sees real changes. `refused_after` matches a name by wire name, then by the name in the struct, so a model `Errors` lands on its field; `brocanth_forms::model::pairs(&errors)` turns one into pairs, with no change to `brocanth-model`. |
| FB53 | Phase 3: the caps of §4.4 are confirmed and are `brocanth_input::PathLimits` (`Entrance::with_paths`): 8 steps in a name, an index under 1000, 1000 `name=value` pairs per body, chrome included, a repeated name once per value. 1000 pairs is PHP's `max_input_vars` and Django's `DATA_UPLOAD_MAX_NUMBER_FIELDS`; 1000 rows is Django's formset `absolute_max`; 8 steps is twice what a form drawn from structs nests (`order.lines.0.parts.0.qty` is 6). A urlencoded body's pairs are counted before a byte is decoded, so a forged body of a million pairs costs one pass. The cap is 413; a name no form draws is 400. |
| FB54 | The unflatten's odd cases, defined and tested (`brocanth_input::paths`): one index named by two leaves is one row; a leaf named twice is a list of its values (a scalar refuses it, 422); the first step is always a key (the root is a struct); an all-digit step under what the struct reads as an object (`address.0=x`) is a list, and zod refuses it with `wrong_type` (422) on the field, because the entrance does not know the struct; but a name that makes one place both a list and a map (`address.city` and `address.0`) is 400; a name that starts with `_` is never split (FB28, FB31). `Entrance::form_input` is the one way in; `input`, `asked` and zod's `Input::form`/`Input::query` do not change (FB21). |
| FB55 | Rows are `#[form(rows)]` on a `Vec` of a struct, not `#[nested]`: zod's derive reads `#[nested]` on a `Vec<Line>` as `zod::nested::<Vec<Line>>()`, which does not compile, and zod must not change for this. `#[nested]` stays the marker of one nested struct, and both derives read it. §4.1's example is corrected. `extra` is 1 by default (Django's formset default), `row = "Line"` names one row (`Row` by default) for the legend `Line 2` and the buttons `Add line`, `Remove line 2`, so each button says which row it acts on. A model form refuses a nested field or rows at compile time: they are not columns. |
| FB56 | Clearing an edit row keeps it. A row drawn from the value (`edit`) posts the marker `{row}._kept=1`; a kept row is never dropped as blank, so a cleared one is refused by its rules beside its fields, and its remove button is the one way to delete it. Django does the same (`empty_permitted` only on extra forms): a delete by clearing fields is a loss the person cannot see. A marker inside the row moves with its row through the unflatten and every re-index; a count of the initial rows (Django's management form) would not. |
| FB57 | A blank row is one whose every field holds, after the unflatten, what the row type's blank view draws: no text (an empty text is no text), an unticked box, the empty option. The comparison is with that view, not with "empty", so a row drawn with a default later stays right. With rows, `<Form>` draws a default submit button first, `hidden`: a browser's Enter presses a form's first submit button, which would otherwise be the first row's remove button. |
| FB58 | `_form=add:{path}` and `_form=remove:{path}.{n}` resolve against the struct (a rows field at any depth). One that names no open rows field (`add`, `add:name`, a locked rows field) is ignored and the body reads as a submit: a forged chrome value is dropped as an unknown key is (FB28). An add at the cap or a remove of a row that is not there changes nothing and still answers `Changed`. `Changed` draws the rows as they were sent and no `extra` row, or each press would add `extra` more; `Refused` draws them again. |
| FB59 | `Submitted` moves into `brocanth-forms` with its three arms, and the generated `src/pages/mod.rs` re-exports it. `submitted`, `submitted_in`, `submitted_locked`, `submitted_locked_in` read a body into it. `read`, `read_in`, `read_locked` and `read_locked_in` stay as `Result`s, a `Changed` form as `Err`. The module's revision 3 says to add the `Changed` arm: a `match` without it no longer compiles, and rustc names the arm. |
| FB60 | A field inside a group is reached by a typed accessor: the derive writes `{Struct}Part<'a>` (the GAT `Form::Part`) with the same accessors over a nested struct's or a row's `FieldView`, and `Rows<'a, T>` for a rows field (`.rows()`, `.view()`). `view` is the name of the group itself, as `FormView::view` is. `<Field>` draws a group whole; `Fieldset`, `Row` and `AddRow` are its parts for a page that lays the fields out. §4.5's `<Fields form={form.address()}>` is not built: `Fields` takes a `View`, and a nested struct is a `FieldView`. |
| FB61 | `field_errors` and `error_summary` are on `brocanth_test::Html`, and `TestResponse` calls them: a generated project's page tests hold an `Html`, not a `TestResponse`. `field_errors(name)` follows the control's `aria-describedby`; a radio or checkbox follows its group's `<fieldset>` (the innermost one whose controls all have that name); a field with no control (a nested struct, rows, a row) follows the element whose `data-field` or `data-row` is the name. The error element is the id that ends in `-error` or carries `data-field-error`, one message per `<p>`, so a hand-written `FieldErrors::render` paragraph is read too. The summary is `data-error-summary`, else `role="alert"`. |
| FB62 | A message inside a group is named after it in the summary: `Address, City: Enter a value`, `Line 2, Quantity: Enter a whole number`; a rows field's own label is not said again before a row's legend. A nested struct's own rule links to its first control. `refused_after` drops blank rows as the read did, so a dotted name it is given (`lines.1.product`) names the row the read named. |
| FB63 | Phase 6: brocanth-forms has a `view` feature: `View`, `FieldView`, `attrs`, `options`, the summary and the chrome, and with `rsx` the plain components. No zod, no derive, no input entrance, no policy. It takes the core `brocanth` for `routing::Verb`; the admin's tree already holds it through `brocanth-table`, so the admin gains one crate and no zod. `FormView<T>` stays in `runtime`: it is generic over a zod `Entry`. `runtime` and `rsx` each take `view`, and `rsx` no longer takes `runtime`, so the default is `runtime` and `rsx` (amends FB45). The admin takes `view` alone. |
| FB64 | The shared `Widget` gains `Time` and `DateTime`, with the date's rule (FB29): `type="time"` while the text is `HH:MM` or `HH:MM:SS`, `type="datetime-local"` while it is `YYYY-MM-DDTHH:MM` with or without seconds, else `type="text"`. Reason: the admin draws time and date-time columns, and an instant it writes as RFC 3339 with an offset (`…Z`) shows as an empty `datetime-local` input, which then posts the empty text and clears the column. The derive picks neither (no zod node is a time) and its `widget` names do not change. The admin's widgets map onto the shared ones: a number is `Number` or `Decimal` by the column (FB29: `type="text"` and an `inputmode`, not `type="number"`), an enum and a foreign key are `Select` (FB30's empty option), JSON is `Textarea`, and `ReadOnly` is a locked field, an `<output>` with no name. |
| FB65 | The admin keeps its builder: `form::Form`, `Field`, `Widget`, `Choice`, with `accept`, `validate`, `reject` and `values`. It builds the shared view from them (`Field::view`, `Field::view_named`, `InlineRow::view`, `FormCtx::view`); §5's table had the shared types replace them. Reason: the admin's `Widget` says what the shared one has no use for (a foreign key apart from an enum, JSON, a column read-only by configuration), it is public in `ModelAdmin::widget`, in ejected templates and in tests, and `Field` carries the column kind and the box state that `values` reads to write. The gain FB12 names, one set of attributes and one error contract, is in the drawing, and that is now shared. |
| FB66 | `FieldErrors` stays `brocanth_admin::data::FieldErrors`; it does not become `brocanth_input::FieldErrors` (FB12 and §5 said it would). Reasons: `brocanth-input`'s `runtime` links zod and `brocanth-server`, which the admin must not; and the admin's `FieldErrors` is serde data that crosses the backoffice wire, so a change of type is a wire change. `Form::reject` folds it into the fields as before, and the view reads the fields. No wire change: version 6 stays. |
| FB67 | The admin draws its own markup from the view and does not call the shared rsx components: they have no class (FB27), and the admin's stylesheet is built from its own templates. It spreads `attrs()` and `OptionView::attrs()` and writes the same ids and hooks (`f-{name}`, `{id}-help`, `{id}-error`, `data-field`, `data-field-help`, `data-field-error`, `data-error-summary`, `data-form`). It keeps its visual order, label, control, help, messages; `aria-describedby` links them whatever the order. The summary has the attributes of the shared one: `role="alert"`, `tabindex="-1"`, `autofocus`, `aria-labelledby`. |
| FB68 | A control's id is `id_for(name)`: `f-title` on the parent's form, `f-post-0-title` on an inline row. It was the bare column (`title`) on the parent's form and nothing on an inline row; the summary needs a target on both. The names a form posts do not change (FB24). An inline row's controls carry no `required` (FB24) and keep their `aria-label`, the column header being their visible label; the parent's keep `required` as a hint. `maxlength` now comes from the column's length, and `novalidate` keeps it a hint. |
| FB69 | One summary for the whole screen. `FormCtx::view` holds the parent's fields, then every inline row's, in drawing order, so the summary links to a refused child field as to a parent's. A row's own messages (a vanished child, a forged key) go in the summary as `{row label}: message` (`New post: …` for a blank row), with no link, and stay in the row's first cell. The page title gets `Error: ` (FB25). The admin's form posts without `dp-post`, so `autofocus` brings the focus to the summary (FB41); `tabindex="-1"` keeps M14 working if a screen enhances it. |
| FB70 | `brocanth-admin-model`'s attachments page (`file_page`) is not drawn through the view in phase 6. It is a panel body of hand-written HTML with no field message: its messages are about the whole form, in its one `role="alert"` paragraph. Its names `{field}-{n}-pk`, `{field}-{n}-delete` and `{field}-new` stay. It moves with phase 5, when a file field has a `FieldView`. |
| FB71 | Phase 7: the request's words reach a form through `Chrome` (FB39), which gains `form_text(key)` and `form_number(key, n)`, both `None` by default. A generated `Ctx` with `i18n` answers the first by name (`Locales::message`) and the second with the typed `t::forms::error::*` functions, one arm per key of `message::NUMBER_KEYS`. A library cannot name `Locale`; a key with no argument is read by name, the door `docs/i18n.md` §3 gives a library; a key with a number stays a function the compiler checks, because a lookup by name cannot check the argument. Decided without the owner. |
| FB72 | The keys: `forms.error.<code>.<kind>` for a fault (`too_small.text`, `missing.choice`, `bad_shape.email`), `forms.error.<code>` for a model rule, `forms.<form>.<path>.label` (and `help`, `placeholder`, `says`, `choices.<value>`, `row` on rows), `forms.<form>.submit`, and `forms.summary_title`, `error_prefix`, `separator`, `yes`, `no`, `add`, `remove`, `error.locked`. `<path>` is the field's path with no row index (`address.city`, `lines.qty`): a nested struct's keys sit under the form that holds it, since a view does not know the nested type, and every row shares one set. `<form>` is the struct's name in `snake_case`: the catalog compiler makes each segment a Rust module, and `Signup` would be a `non_snake_case` warning under `clippy -D warnings`. A plural's number is `{count}`, the compiler's rule, not §4.12's `{limit}`. A struct or field named `error`, `one` or `other` collides with a key or a CLDR category; the catalog build then fails, loudly. Decided without the owner. |
| FB73 | No build step adds every `Form` struct's keys to the default catalog (§4.12 planned one). A key a catalog lacks keeps the struct's literal, or the English message: the literal is already the default locale's text, and a build step that reads Rust structs is a second parser. A translation that lacks a key falls back to `en.toml` (the catalogs' own rule); `en.toml` that lacks a number key fails the build, since the project's adapter calls it. The `i18n` module writes the examples' keys (`forms.signup`, `forms.profile`). Decided without the owner. |
| FB74 | The title prefix and the summary's separator are keys with no argument (`forms.error_prefix` = `Error: `, `Erreur : `; `forms.separator` = `: `, ` : `), not patterns with `{title}` and `{label}`: the page gives its title at render time, after the view is built, and a view holds plain strings (FB26). A language that puts the word after the title is not served by a prefix. Decided without the owner. |
| FB75 | A model rule's message is translated from its code and number, never from its English (FB14). `brocanth_model::Entry` gains `count` (the length a rule carries, serde default), `Errors::add_counted`, `errors::default_message` and `Entry::is_default`. `brocanth_forms::model::messages(&errors)` gives `Said::Rule` for a default message and `Said::Words` for words the model's author wrote, which stay as written. `pairs` stays, in English, so an old project compiles. Decided without the owner. |
| FB76 | `refused_after` takes each message as `impl Into<Said>`: a `&str` (words, as before) or a `Said::Rule`. A call with `&str` pairs compiles unchanged; the generated `ctx.refused_after` changes its parameter, an Upgrade step of `forms` revision 4. Decided without the owner. |
| FB77 | Translated: labels, help, placeholders, `#[says]`, choice labels, the submit text, the summary's heading, the title prefix, the separator, a locked box's Yes and No, the locked message, every fault message but `Code::Custom` (the author's own words, no key), and a model rule's default message. Not translated: what the page writes itself (the example's `<h1>` and its title "Sign up"). FB40 holds in every locale: no key takes the value or the count found, only the rule's limit; a limit past `i64`, or a negative count, keeps the English text. Phase 3's words are translated too: a rows field's `row` (the legends `Line 2`), and the buttons as `forms.add` and `forms.remove` before the row's name (`Ajouter ligne`, `Retirer ligne 2`); the summary's group prefix (`Line 2, Quantity`) follows from the translated labels and separator. A locked group drawn again from the current value keeps the words its request gave. Decided without the owner. |
| FB78 | Without `i18n`, or with no request (`blank`, `read`, `refused`), every word is English, as before. `message::message(field, fault)` keeps its signature and gives the English text; `message::message_in(request, form, field, fault)` is the request's. Phase 7 is the forms module at revision 4 and the i18n module at revision 7, each with its Upgrade steps. Decided without the owner. |

## 1. What exists

The parts of a form are all built. Phase 1 ties them together.

| Part | Where | What it does |
|---|---|---|
| Parse | `brocanth-input`, `zod::Entry` | A urlencoded, JSON or multipart body becomes `T`, or every fault at once. `Sent::Good`, `Faulty` (422), `Unreadable` (400/415). |
| Describe | `zod::Node`, `zod::Field` | A struct describes itself: field names, labels, `says`, required, text and number bounds, lists, nested objects, and (phase 0) `OneOf` for a unit enum. |
| Give | `zod::Give` | A struct becomes a `zod::Value`. This is the prefill of an edit form. |
| Re-render | `brocanth_input::rerender`, `FieldErrors` | The 422 path for a hand-written page: the same render function, given the errors. `FieldErrors::render` writes `{field}-error` with `class="field-error"` and `role="alert"` (FB27). |
| Rules at build | `zod::accepts!` | A literal is checked against a rule by the compiler. |
| Second vocabulary | `brocanth-schema` (`validation`) | `Valid<T>`, a typed witness. Not bridged (FB20). |
| Model rules | `brocanth_model::validates` | Presence, length, format, uniqueness, run in the `ActiveModel` hooks. `Errors::on(field)`. |
| Admin form | `brocanth-admin` `form.rs`, `inline.rs`, `form.rsx` | A form from a runtime `ModelDescriptor`: twelve widgets, choices, foreign keys, inline rows with Django prefixes, `lock` from the field mask, its own `Submission` and its own `FieldErrors`. |
| Field mask | `brocanth_policy::FieldMask` | `writable` and `writable_on_create`, checked against `Tracked::changed()`. |
| CSRF | `brocanth_middleware::Csrf` | `CsrfToken::hidden_field`, `masked`, `stamp_forms`, the `x-csrf-token` header. |
| Method override | `brocanth_middleware::MethodOverride` | `_method` in a POST body. |
| Enhancement | `brocanth_middleware::dp::SCRIPT` (`dp-post`) | Sends the form, swaps a 422 like a 2xx. |
| Test | `brocanth_test::Form` | Finds a form on a page, fills it as a person can, submits it with the page's cookies. |
| Uploads | `brocanth-input` multipart, `brocanth-storage`, attachments (branch) | Files beside the struct. A1 to A15 attach a stored file to a record. |
| Looks | brocanth-ui (sibling repository) | `Input`, `Textarea`, `Checkbox`, `NativeSelect`, `FieldSet`, `FieldError`: rsx components that take `aria-invalid` from the caller. |
| Typed forms (phase 1) | `brocanth-forms` | `#[derive(Form)]`, `View`, `FieldView::attrs`, `read`, `refused`, `refused_after`, the plain components, `testing::round_trip`. |

Before phase 1 a page wrote each `<label>`, `<input>`, `id`,
`aria-describedby` and error paragraph by hand, once per field, and kept
them in step with the struct by eye. The admin does the same work a
second way, from a runtime descriptor, with a second `FieldErrors`.

PLAN.md §6 already claims the prize: "Forms derived from the schema type,
where Django's `ModelForm` is the best incumbent and is
runtime-reflective." This page is how to collect it.

## 2. What the other frameworks offer

| Framework | The idea worth taking | What we do not take |
|---|---|---|
| Django `Form`, `ModelForm` | One class: fields, widgets, `clean`, `errors`, and three render levels (`{{ form }}`, `{{ form.field }}`, by hand). `ModelForm` with an explicit `fields` list. Formsets with `extra` rows and a `DELETE` box. | Runtime reflection over the model. Widgets that own their HTML and CSS. |
| Rails `form_with` | The URL, the verb and `_method` from `persisted?`. The token injected. `fields_for` for nested records. `accepts_nested_attributes_for`. Direct uploads that return a `signed_id`, so a re-render keeps the file. | Bracket names (`book[title]`). Strong params as a separate list. |
| Phoenix `<.form>`, `<.input>` | The form is data (`Phoenix.HTML.Form`, `FormField`), the look is a component the application owns (`core_components.ex`). `inputs_for` with `sort_param` and `drop_param`. | A changeset as the only source. LiveView's per-keystroke round trip (PLAN.md §5 declines it). |
| react-hook-form + zod | One schema for the client and the server. Errors keyed by path. | Validation in the browser as the main path. A client runtime. |
| Laravel form requests | The request class authorizes and validates before the controller runs. `old()` keeps the input. | A second rule language beside the type. |
| GOV.UK design system | An error summary at the top, each item a link to its field; `aria-describedby` to the hint and the error; `novalidate`; `Error: ` in the title; numbers as text with `inputmode`. | Nothing: it is the accessible pattern, and we copy it. |

The common shape: **the form is a value, the look is a component, the
names are the paths, and the server is the authority.** The design below is
that shape, typed.

## 3. Goals and non-goals

### Goals

1. One Rust type gives the parse, the rules, the form markup, the 422
   re-render with the submitted text, and accessible markup.
2. A typo in a field name in a template is a compile error.
3. Nested structs and repeated rows, with no script.
4. A model form from a model, with the model's columns checked at compile
   time and its write rules folded back into the form.
5. A field the user may not edit is shown read-only and not written.
6. File fields, with attachments, that survive a 422.
7. Progressive enhancement through `dp-post`, with the same markup.
8. Labels and messages in the request's locale.
9. The admin draws its forms through the same view layer.
10. A test submits the page's own form and checks the re-render.

### Non-goals

- **A form designed at run time** (a survey or a contact form a person
  builds in a screen and the database stores). PLAN.md §12 declines
  dynamic collections: runtime schema and compile-time types cannot both
  be the source of truth. A survey module would be a separate design
  (FB26).
- **Client-side validation as a product.** `<Form>` writes `novalidate`
  (FB25). The constraint attributes (`required`, `minlength`) stay as
  hints. The server stays the authority and every rule runs there.
- **A widget library.** brocanth-ui and the admin own looks. This crate
  owns attributes and state (FB4).
- **A wizard (multi-step form) or a field shown only when another has a
  value.** These stay hand-written. §4.14 says how they compose.
- **A new rule language.** zod is the one (FB2, FB20).
- **A JSON form description** (FB23).

## 4. The design

### 4.1 One struct (FB2, FB3)

```rust
use brocanth_forms::Form;
use zod::{Choice, Entry, Int};

#[derive(Choice, Clone, Copy, PartialEq, Debug)]
pub enum Plan {
    Free,
    #[label("Pro, billed monthly")]
    ProMonthly,                // "pro_monthly" on the wire
}

#[derive(Entry, Form)]
#[form(submit = "Create the account")]
pub struct Signup {
    #[check(Text::new().min(3).max(16).slug())]
    #[label("Handle")]
    #[says("Pick 3 to 16 lowercase letters, digits or hyphens")]
    #[form(help = "Shown on your profile", autocomplete = "username")]
    pub handle: String,

    #[text(email)]
    #[label("Email")]
    #[form(autocomplete = "email")]
    pub email: String,

    #[text(min = 8)]
    #[form(secret, autocomplete = "new-password")]
    pub password: String,      // never drawn again (FB33)

    #[check(Int::new().from(13).to(130))]
    pub age: i64,

    #[form(widget = "textarea")]
    pub bio: Option<String>,

    pub plan: Plan,            // a <select>; radios with widget = "radios"

    pub topics: Vec<Topic>,    // a group of checkboxes

    pub newsletter: bool,      // a checkbox; unticked sends nothing

    #[nested]
    pub address: Address,      // phase 3: a <fieldset>, names `address.city`

    #[list(max = 10)]
    #[form(rows, extra = 1, row = "Line")]  // not `#[nested]` (FB55)
    pub lines: Vec<Line>,      // phase 3: rows, names `lines.0.qty`

    #[form(accept = "image/*")]
    pub photo: Option<Upload>, // phase 5: multipart; see §4.8
}
```

`Entry` stays what it is: the parse and the rules. `Form` reads the same
struct and adds three things:

1. **The hints.** `#[form(..)]` takes `widget`, `help`, `placeholder`,
   `autocomplete`, `accept`, `hidden`, `secret`, `readonly`, and on the
   struct `submit`; phase 3 adds `extra`, phase 4 `model` and `choices`.
   Each one is presentation: none changes what the server accepts. A
   `hidden` or `readonly` field is still input the person controls (FB28).
   The derive refuses an unknown hint, an unknown widget, a field whose
   wire name starts with `_` (FB28) and a field named after a builder
   method (FB36), each with a `help:` line.
2. **A widget per field**, from its zod `Node` when no hint names one (the
   table below). It is the admin's `widget_for`, read off a `Node` instead
   of a column. A hint that names a widget the field's type cannot fill
   (radios on a text field) panics on the first render, with a `help:`
   line.
3. **An accessor per field.** `form.handle()` returns a `&FieldView`; in
   phase 3, `form.address().city()` reaches a nested one. The derive
   writes them on `SignupFields`, which `FormView<Signup>` dereferences to.
   A misspelt field is a compile error, and rustc's own message suggests
   the right name (llm-authoring: mistakes become compile errors).

| Node | Widget | Attributes it gets |
|---|---|---|
| `Text`, shape `Email` | `email` input | `type="email"`, `minlength`, `maxlength` |
| `Text`, shape `Digits` | text input | `inputmode="numeric"` |
| `Text`, shape `Date` | `date` input | `type="date"`, or `type="text"` when the text is not `YYYY-MM-DD` (FB29) |
| `Text`, other | text input | `minlength`, `maxlength` |
| `Int` | text input | `inputmode="numeric"` (FB29) |
| `Real` | text input | `inputmode="decimal"` |
| `Bool` | checkbox | `value="on"`, `checked`; never `required` |
| `OneOf` (a `Choice`) | `<select>`, or radios with `widget = "radios"` | one `<option>` per pick; an empty one by FB30 |
| `List` of `OneOf` | checkboxes | one per pick, same name; never `required` |
| `List` of `Object` | rows (§4.6), phase 3 | |
| `Object` (`#[nested]`) | `<fieldset>` with a `<legend>` from the label, phase 3 | |
| `Upload` | `file` input, phase 5 | `accept`; the form gets `enctype` |
| `Optional(..)`, `Defaulted(..)` | the inner widget | no `required` |
| any, `secret` | password input | no `value`, ever (FB33) |
| any, `hidden` | hidden input | `value` only |

`required` comes from zod's `Field::required` and is written only on a
widget that can carry it: never on a checkbox, a checkbox group or a
hidden input.

**Why a second derive and not more attributes on `Entry`.** zod is a
validation crate with its own repository and other users. A widget name in
its derive would make every zod user carry presentation. The two derives
read one struct, so they cannot drift on the fields, and `Form` takes the
rules from `T::describe()` at run time, so they cannot drift on the rules
either.

**A unit enum** needed zod's help: zod had no enum node (`Code::OutsideSet`
existed; no `Node` used it). Phase 0 adds `#[derive(zod::Choice)]` for an
enum of unit variants: `Node::OneOf(Vec<Pick>)` with the wire values (the
variant in `snake_case`, or `#[name]`) and labels (the variant in words,
or `#[label]`), in declaration order, and a read that refuses any other
text with `outside_set`. The derive also writes `Native` (so a field of
the type needs no attribute, and `Option<T>` and `Vec<T>` work) and
`Give`. brocanth-openapi describes a `OneOf` as a string `enum`.

### 4.2 The view (FB4, FB5)

`View` is a plain value with public fields: the fields in drawing order,
the messages that belong to no field, the submit text, and the chrome
(`action`, `verb`, the CSRF field, the override field's name, `enhance`,
the summary's heading). `FieldView` holds, per field: the name, the id
(`f-` and the name, a dot as `-`), the label, the help, the widget, the
held texts, the choices, the required flag, `minlength` and `maxlength`,
the read-only flag and the messages. Neither knows the struct: the admin
fills them from a runtime descriptor (FB26), with its own names (FB24).

`FormView<T>` wraps a `View` with `T`'s accessors. It has these ways in:

| | Values from | Errors |
|---|---|---|
| `Signup::blank()` | nothing: empty text, unticked boxes | none |
| `Signup::edit(&value)` | `value.give()` (`zod::Give`); for defaults, `edit(&Signup::default())` | none |
| `Signup::refused(&input, &faults)` | the submitted text, as it arrived | from the faults |
| `Signup::refused_after(&input, errors)` | the submitted text, as it arrived | the write's `(name, message)` pairs (§4.3) |
| `brocanth_forms::read::<Signup>(input)` | `Ok(T)` or `Err(refused)` | |

A fault goes on the field its path starts with (`topics.1` is on
`topics`). A fault at the root (a whole-struct `rule`), or on a name the
form does not draw, goes to the summary.

**FB5, the admin's first rule, made general.** A refused form holds the
text the person sent, not a value rebuilt from a parse. `age=12a` comes
back as `12a`, not as an empty box and not as `12`. The admin's `form.rs`
says why: a form that loses what was typed is the most-hated bug a form
can have, and the obvious code rebuilds from the row. FB29 keeps the
browser from undoing it: a number input would clear `12a` on the client.

`FieldView::attrs()` is the heart of FB4. It returns every attribute the
control needs, as pairs an rsx spread takes; a boolean attribute has the
empty value:

```text
type="text" name="handle" id="f-handle" value="A"
required="" minlength="3" maxlength="16" autocomplete="username"
aria-invalid="true" aria-describedby="f-handle-help f-handle-error"
```

The pairs depend on the element, because the value is not always an
attribute:

| Control | `attrs()` | The rest |
|---|---|---|
| `<input>` | `type`, `name`, `id`, `value` (not for a password or a file), `inputmode`, the constraints, `placeholder`, `autocomplete`, `accept`, `readonly`, the `aria-` pair | |
| `<textarea>` | the same without `type` and `value` | the text is `field.value()`, after one newline |
| `<select>` | `name`, `id`, `required`, `autocomplete`, the `aria-` pair | `field.options()`: each `<option>`'s `value` and `selected` |
| checkbox (`bool`) | `type`, `name`, `id`, `value="on"`, `checked`, the `aria-` pair | |
| radios, checkboxes | the `<fieldset>`'s `id` and `aria-describedby` | `field.options()`: each input's `type`, `name`, `id` (`{id}-{n}`), `value`, `checked`, and `required` on radios |
| hidden | `type`, `name`, `id`, `value` | |

A component library spreads them: `<Input { ...field.attrs() } />` in
brocanth-ui, the admin's own `<input>` with its Tailwind classes. The
crate's plain components are the default:

```rust
// src/pages/signup.rsx
use brocanth_forms::views::{ErrorSummary, Field, Form, Submit};

pub fn SignupPage(form: &FormView<Signup>) -> Element {
    <Form form={form}>
        <ErrorSummary form={form} />
        <Field field={form.handle()} />
        <Field field={form.email()} />
        <Field field={form.age()} />
        <Submit form={form} />
    </Form>
}
```

Three levels, as Django has: `<AutoForm form={form} />` draws every field
in order; `<Field>` draws one with its label, help and errors; and
`form.handle().attrs()` gives the raw attributes for markup written by
hand. A page mixes the three. Each component takes `&View`; a
`&FormView<T>` coerces to it.

**Accessible markup is not the author's job.** The components and `attrs`
always write:

- a `<label for>` on every control, and a `<fieldset>` and `<legend>` for
  a group of radios or checkboxes (and, phase 3, a nested struct);
- inside a field, GOV.UK's order: label, help, error, control;
- `aria-invalid="true"` on a field with a message, and `aria-describedby`
  to the help and the error ids;
- the error summary at the top, with a heading and one link per message
  to the field's id (to the first box of a group), so a screen reader
  hears the count and can jump. It alone has `role="alert"` (FB25);
- `novalidate` on the form, and `required` and the constraint attributes
  as hints;
- the ids `{id}-help` and `{id}-error`, the error element
  `<div id="{id}-error" data-field-error>` with one `<p>` per message
  and no role.

Hooks for a stylesheet, no class (FB27): `data-form`, `data-field`,
`data-field-help`, `data-field-error`, `data-option`,
`data-error-summary`.

### 4.3 The handler (FB7)

Phase 2 gives the generated `Ctx` the reader. In phase 1, `read` is the
same thing without a request.

```rust
pub fn handle_get(ctx: &mut Ctx) -> Result<impl IntoResponse, Error> {
    Ok(page(ctx, Signup::blank_in(ctx)))
}

pub async fn handle_post(ctx: &mut Ctx) -> Result<impl IntoResponse, Error> {
    match ctx.form::<Signup>()? {
        Submitted::Good(signup) => {
            accounts::create(ctx, signup).await?;
            Ok(Response::empty(303).with_header("location", "/welcome"))
        }
        Submitted::Refused(form) => Ok(page(ctx, form).status(422)),
        Submitted::Changed(form) => Ok(page(ctx, form)),
    }
}
```

`page` is the project's own render function; it is the same for the
first render and the re-render, as `rerender` requires today.
`ctx.form::<T>()` is `ctx.read::<T>()` with the unflatten (§4.4), the
chrome removed (FB28) and the view built in:

- `Good(T)`: every rule passed. The handler writes.
- `Refused(FormView<T>)`: rules failed. The view holds the submitted text
  and the messages. The page renders it with 422, and `View::title` puts
  `Error: ` in the page title.
- `Changed(FormView<T>)`: phase 3, the person pressed "add a row" or
  "remove" (§4.6). No rule ran; the page renders it with 200.
- `?` turns `Unreadable` into 400, 413 or 415 through the same
  `unreadable` answer `docs/input.md` §4 uses. This avoids the trap that
  page names: a bare `?` on `Faults` answers 500.

`ctx.form::<T>()` keeps the raw input beside the value, so the handler can
fold back a rule that only the write can check (uniqueness, a foreign row
that vanished, a model `validates`):

```rust
Err(e) if e.is_invalid() => {
    let form = Signup::refused_after(ctx.form_input(), e.errors().unwrap().pairs());
    Ok(page(ctx, form).status(422))
}
```

`refused_after` takes the RAW submitted input (FB22): every field passed
the struct's rules, but the parse normalised the text (` 013` read as
`13`), and the form must show what was typed. Its errors are
`(name, message)` pairs. A model form (§4.9) maps a column to its field;
a plain form matches by name. A column the form does not draw goes to
the summary as `Column: message`, so it is never lost.

### 4.4 Names: dotted paths (FB6, FB21)

The name of an input is the path of its value: `handle`, `address.city`,
`lines.0.qty`, `tags` (repeated for a checkbox group). Three things already
use this spelling: `FieldErrors` keys (`rerender.rs`: "the name a nested
form field carries"), `Fault::path` and `Faults::by_path`. The fourth, the
parse, does not: `zod::Input::form` builds a flat map, so `address.city`
arrives as one key with a dot in it and `#[nested]` cannot read it.

Phase 3 adds the unflatten, in brocanth-input's entrance, on the
`ctx.form` path only, for a urlencoded and a multipart body (FB21). It
never goes in zod's `Input::form` or `Input::query`: those share `pairs`
with the query string and `ctx.search_params`, and a change there would
reach generated projects silently through a `cargo update` of zod's git
main. Before zod reads the body, a name with a dot becomes a nested map,
and a segment that is an index becomes a list position.
`lines.0.qty=2&lines.1.qty=5` becomes `{lines: [{qty: 2}, {qty: 5}]}`.

The grammar, and what each odd case does:

| Case | Answer |
|---|---|
| a segment `0` or `[1-9][0-9]*` | a list index |
| any other segment | a map key (zod refuses `#[name]` with a dot or a leading digit, phase 0) |
| a leading zero (`lines.01.qty`), an empty segment (`a..b`, `a.`) | 400: a form never draws it |
| one key both a leaf and a map (`a=1&a.b=2`) | 400 |
| one key both a list and a map (`lines.0.qty=1&lines.x=2`) | 400 |
| a leaf named twice (`lines.0.qty=1&lines.0.qty=2`) | a list of two values, as a repeated flat name is; a scalar field refuses it with `wrong_type` (422) |
| a gap in the indexes (a removed row) | closes up, in index order (FB34) |
| deeper than 8 levels | 413, before zod |
| an index of 1000 or more, or more than 1000 keys in the body | 413, before zod (both caps are entrance settings) |
| more items than `#[list(max)]`, within the caps | zod's `too_big`, 422, beside the field |
| a JSON body | unchanged: it is typed and already nested |

The caps are the body's, not the struct's: a flat body that names
`lines.999999999.qty` must not allocate a billion rows, whatever the
struct says. The list's `max` is a rule, so a count past it is a 422 the
person can act on (§4.6 does not draw "add" at the cap).

**Re-indexing keeps each error on its row (FB34).** Dropping blank rows
and closing gaps renumbers the rows. The entrance keeps the map from old
index to new, reads the renumbered body, and the re-render draws each
row's text under its new index, the same index the faults carry. The text
and its message cannot land on different rows, because both come from the
one renumbered body.

### 4.5 Nested structs (phase 3)

A `#[nested]` field renders as `<Field field={form.address().view()} />`
(FB60): a `<fieldset>` with its label as the `<legend>`, and its fields
inside. Its messages are under `address.city`, which the parse already
produces. A root fault of the nested struct (its own `rule`) shows under
the legend.

### 4.6 Repeated rows (FB8, phase 3)

A `Vec<Nested>` field renders one row per item, plus `extra` blank rows.
The rules are the admin's inline rules, which already work without a
script:

- **A blank row that comes back blank is dropped** before zod reads it. A
  row is blank when every one of its fields equals that field in the
  row type's own blank view: empty text, an unticked box, a select's empty
  option. The comparison is with the row's defaults, not with "empty": a
  select with no empty option or a field with a default is never empty.
- **Add a row:** a submit button `name="_form" value="add:lines"`. The
  server reads the body, appends a blank row, runs no rule, and returns
  `Changed` (200). No script is needed; with `dp-post`, only the form
  swaps.
- **Remove a row:** a submit button `value="remove:lines.3"`. The same,
  with that row dropped and the later indexes moved up (FB34).
- **Order:** the order of the indexes. No drag and drop.
- **A cap:** the list's `max` from zod. "Add" is not drawn at the cap, and
  the parse refuses past it (422).

`_form` is chrome (FB28). `brocanth_test::Form::submit_with("Add a
line")` presses the button, as a person does.

### 4.7 CSRF, method override and encoding (FB9)

`<Form>` writes the opening tag and the hidden things the author must
never type:

| | From | Why the component and not the author |
|---|---|---|
| the CSRF field | `FormView::csrf(name, masked)`; phase 2's `Ctx` fills it from `CsrfToken::masked` when `middleware-csrf` is on | `stamp_forms` exists for markup a project did not template. A form the project templates knows it posts. A GET form never carries it. |
| `_method` | `FormView::verb(Verb::Patch)`; the field name from `View::method_field` (`MethodOverrideConfig` in phase 2) | A browser sends only GET and POST. A form that says PATCH renders `method="post"` and the field. In phase 2, without `MethodOverride` in the project, a verb other than GET or POST is a startup error with a `help:` line. |
| `enctype` | the fields: a `File` widget makes it `multipart/form-data` | A file form without it sends the file name and no bytes. |
| `novalidate` | always (FB25) | The server's messages are the one voice. |
| `dp-post` | `FormView::enhance(true)`; phase 2 turns it on when the project has `dp` | §4.11 |

The generated `Ctx` gives the view its chrome: `ctx.form::<T>()` and
`T::blank_in(ctx)` fill the token and the override field name from the
request (phase 2). A `FormView` built outside a request (a test, a static
page) has no token, and in phase 2 `<Form>` with a POST verb and no token
in a project with `middleware-csrf` panics in debug builds with a `help:`
line. A form that posts and lacks the token is a 403 a person finds in
production.

### 4.8 File fields (FB13, phase 5)

`Upload` is a field type the derive knows. It reads the file part of the
same name from `Entrance::multipart()`, under `multipart::Limits`. It
holds one of two things:

- `Upload::Fresh(FilePart)`: the bytes arrived in this request.
- `Upload::Stored(key)`: a file the files index already has, named by a
  signed token in the chrome field `_upload:{path}` (FB31).

The problem is the one attachments A11 names: **a browser cannot refill a
file input.** On the admin edit form, a 422 for another field would lose
the upload. Rails solves it with direct uploads and a `signed_id`. This
design solves it with the parts the attachments work builds:

1. The form is refused. Before the re-render, each `Fresh` upload is put
   through the indexed store, owned by the request's account, unclaimed
   (attachments A8, `Source::upload`).
2. The re-render draws the file input empty, the file's name and a remove
   button beside it, and a hidden `_upload:{path}` (`_upload:photo`) with
   a token: the key, the owner, the expiry, the form struct's name and
   the field's path, signed with the application's key. The name starts
   with `_`, so it is chrome and zod never sees it; the colon is not a
   dot, so the unflatten does not split it.
3. The next submit sends the token. The entrance checks the signature,
   the expiry, that the owner is the same account and that the struct and
   path are this form's and this field's, and gives `Upload::Stored(key)`.
   A token minted for another form's field is refused, even for the same
   account. The handler attaches it with `Source::stored(key)`.
4. If the person leaves, nothing claims the file, and `storage-sweep`
   deletes it after `sweep_after` (attachments A6).

Without `attachments` (no index to hold an unclaimed file), a refused form
cannot keep the file. The re-render then says so beside the field: "Choose
the file again." That is a stated limit, not a silent loss.

The CSRF field of a multipart form reaches the check through the
attachments lift (A12) on the paths it names. A form page with an upload
is one more such path; the `forms` module adds it when it writes the page.

### 4.9 Model forms (FB11, phase 4)

```rust
#[derive(Entry, Form)]
#[form(model = crate::models::post::Entity)]
pub struct PostForm {
    #[text(min = 1, max = 200)]
    pub title: String,
    #[form(widget = "textarea")]
    pub body: String,
    pub published: bool,
    #[form(choices = "authors")]
    pub author_id: i32,
}
```

The struct is the `fields` list Django asks for, made a type. The derive:

- writes, per field, a check the compiler runs: the model has a column of
  that name, and the field's type converts to the column's type. A field
  that names no column fails the build with the column list in the
  message;
- writes `PostForm::from_model(&post::Model) -> PostForm` for an edit form,
  and `PostForm::apply(self, &mut post::ActiveModel, &lock)`, which sets
  only these columns, and never a locked one (FB32);
- maps a model `Errors` key (a column) to its field for `refused_after`; a
  column with no field goes to the summary (FB22).

The model's `#[validates]` rules run in the `ActiveModel` hooks on the
write, as PLAN.md §7 requires. The form's zod rules run on the parse. A
rule in both places is written twice (FB22): presence and length could
translate, format and uniqueness could not, and a half-bridge is a third
place to look.

**Choices from rows** (`author_id`): `form.author_id().choices(list)` at
request time, where `list` comes from a read under the policy's
`condition()` (CLAUDE.md: do not filter after a paginated load). The parse
cannot check that the submitted id is one of them: it has no database. The
write must: a foreign key under its own read rule, or a `Verified` read of
the target row. A forged id is the same attack with or without a form.

### 4.10 Policy (FB10, FB32, phase 4)

```rust
let mask = policy.writable(&subject);          // FieldMask<PostColumn>
let lock = Lock::new(&mask, &PostForm::from_model(&post));
let form = PostForm::edit_in(ctx, &post).lock(&lock);       // GET
match ctx.form_locked::<PostForm>(&lock)? { .. }            // POST
```

`Lock` takes a `FieldMask<C>` (matched by the column's database name, the
names a model form already shares) or any `Fn(&str) -> bool`, and the
current value. On the GET, a locked field renders as `<output>`, with no
input and no name, as the admin's `Form::lock` does.

An `<output>` posts nothing. So on the POST:

- the read does not take a locked field from the body: it takes it from
  the lock's current value. A required locked field does not fail, and a
  locked `bool` does not read as `false`;
- `apply` skips a locked column, so the current value is not written back
  either;
- a body that names a locked field gets a 422 that keeps the input, with
  "Title can no longer be changed" in the summary. It is not a 403: the
  mask may have changed between the GET and the POST (a role revoked),
  and the person must not lose what they typed.

**The lock is not the enforcement.** It hides a control. The write still
runs `mask.check(tracked.changed())` with the `Verified` witness the
handler holds. A form that forgot to lock a field shows a control that
fails on save; it never writes a column the policy refuses. Stated in the
crate doc and in AGENTS.md, because the opposite reading is the hole.

A create form uses `writable_on_create`, an update form `writable`. The
helper takes the mask, not the policy, so the page states which one.

### 4.11 Progressive enhancement (FB15, FB25)

The form is plain HTML: `method="post"`, no script needed, and it works
with JavaScript off. With the `dp` script on the page, `<Form>` adds
`dp-post`. The script sends the form (urlencoded, or multipart with a
file, and the token in `x-csrf-token`), and swaps a 422 in place like a
2xx (G2). "Add a row" and "remove" are submit buttons, so they enhance the
same way.

After a 422 swap, dp-mutate moves focus to the first element with
`data-error-summary` (the `ErrorSummary` component, which carries
`tabindex="-1"`), and a click on one of its `href="#<field id>"` links
focuses that field and scrolls its label into view (`docs/middleware.md`
M14). Without the script, the
page is a new page whose title starts with `Error: ` and whose first
landmark is the summary with `role="alert"`.

`dp::Directive::Redirect` is the success answer to a `dp-post`; a plain
POST gets a 303. The generated page helper picks by `DpRequest`, so a
handler writes the redirect once.

### 4.12 Labels and messages in a locale (FB14, phase 7)

Labels: `#[label("Handle")]` stays the text in the default locale; a field
with no label reads as its name in words (`first_name` is "First name").
With the `i18n` module, the view looks up `forms.<Struct>.<field>.label`
in the request's catalog and falls back to the literal. The `forms` module
adds the keys of every `Form` struct to the default catalog at build, so
the build check of `docs/i18n.md` flags a translation that misses one.

Messages: a `zod::Fault` carries a `Code` (`too_small`, `missing`,
`outside_set`, ..), the limit and the count found. The view builds the
message from the key `forms.error.<code>.<node kind>` with `{label}`,
`{limit}` and `{found}`, and CLDR plurals for counts ("at least 1
character", "at least 3 characters"). `{found}` is off by default and
never filled for a secret (FB33). `#[says("..")]` becomes the key
`forms.<Struct>.<field>.says`, with the literal as the default-locale
text. No message is made by parsing English.

Without `i18n`, the view uses zod's English, as today. The summary line
is `Label: message`.

### 4.13 jt

Dropped (FB23). jt renders JSON; its 422 is the
`application/problem+json` body with one entry per fault, which exists.

### 4.14 What stays hand-written

- **Layout.** Columns, grouping beyond a nested struct, the order of the
  page. The author places `<Field>`s.
- **Looks.** A project spreads `attrs()` into brocanth-ui or its own
  components (FB27).
- **Wizards.** One struct per step, each a form; the state between steps
  lives in the session or in a draft row. The builder draws each step.
- **Conditional fields** ("show the VAT number when the country is in the
  EU"). Render both; a whole-struct `rule` checks the pair on the server;
  `<details>` or a few lines of script hide one.
- **Rich widgets.** A date picker, a rich text editor, a combobox: a
  component from brocanth-ui that takes `attrs()`.
- **A GET search form.** The builder can draw it (`verb(Verb::Get)`, no
  token), but a filter form is often hand-written beside `brocanth-filters`.

## 5. The admin on the same view (FB12, phase 6)

The admin is dynamic: a model and its columns arrive as strings, at run
time, from `ModelDescriptor`. It cannot use a derive. What it can share is
the view: `View` and `FieldView` are plain values (FB26).

| Today in the admin | After |
|---|---|
| `form::Widget`, `Field`, `Choice` | `brocanth_forms::{Widget, FieldView, ChoiceView}`; the admin re-exports them |
| `data::FieldErrors` | `brocanth_input::FieldErrors`, which `brocanth-forms` re-exports (FB19) |
| `widget_for(&ColumnDescriptor)` | stays in the admin, returns the shared `Widget` |
| `templates/form.rsx` `FormField` | spreads `field.attrs()`; keeps its classes |
| `Form::accept`, `lock`, `reject` | `View`'s, with the same rules (FB5, FB32) |
| inline names `{model}-{n}-{column}` | unchanged (FB24): the admin sets `FieldView::name` itself |
| `required` on inline rows | not written (FB24): a blank extra row must not block the submit |

The admin needs the view without zod: phase 6 adds a `brocanth-forms`
feature that leaves the typed side (zod, the derive, `read`) out, as
`brocanth-table`'s `runtime` does (FB19).

The gain is one set of accessible attributes and one error contract. The
admin gets `aria-describedby`, `aria-invalid` and an error summary, which
`form.rsx` does not draw today. The risk is a regression in the screen
with the most forms. The admin's own tests do not change in that phase:
they are the proof that the behaviour did not.

## 6. Tests (FB16)

`brocanth_test::Form` already reads the action, the method, the hidden
fields and the cookies from the page. The builder adds no second client.
Phase 3 adds:

- `Form::fill("address.city", "Lyon")` and `fill("lines.0.qty", "2")`: no
  change; dotted names are names.
- `TestResponse::field_errors("handle") -> Vec<String>`: finds the control
  by name, follows its `aria-describedby` to the error element, and reads
  the text. It asserts on the accessible link, not on a class name
  (CLAUDE.md: assert on behaviour).
- `TestResponse::error_summary() -> Vec<(String, String)>`: each link's
  text and its target id.

And one property every `Form` struct can run, in `brocanth_forms::testing`
(feature `testing`):

```rust
#[test]
fn a_signup_survives_a_round_trip_through_its_own_form() {
    brocanth_forms::testing::round_trip(&example_signup());
}
```

`round_trip` renders `edit(&value)` with `AutoForm`, reads the markup back
with `brocanth_test::Form::from_page`, submits it without a change, reads
the body with `read`, and asserts the value it gets equals the one it
gave. A widget that drops a field, a choice that does not come back
selected or a checkbox that cannot be unticked fails it. It cannot cover a
field the form never draws back (FB35): a secret, a file, a locked field.
It panics with a `help:` line naming such a field; a page test covers
those.

Phase 1's own tests (`crates/brocanth-forms/tests/`): the widget table
row by row; a refused form keeps `12a`; `attrs` links label, help and
error ids; the summary links each field to a real id and is the only
`role="alert"`; a group's error links to its first box; an unticked `bool`
and an unticked group round-trip as `false` and empty; a struct with
every phase-1 widget round-trips; a secret is never drawn; `round_trip`
refuses a secret; an unknown key is dropped, and refused by a strict
struct while the chrome still reads; a forged select value comes back
with nothing chosen; `refused_after` keeps ` 013` and sends an unknown
column to the summary; `<Form>` writes `novalidate`, the token and the
override; the `Error: ` title; the admin's names in a `View` built by
hand. trybuild: a misspelt accessor, a reserved name, an unknown widget
(nextest group `trybuild`).

The page test the generated project gets (phase 2):

```rust
#[test]
fn a_refused_signup_keeps_what_was_typed() {
    let page = client.get("/signup");
    let refused = client.send(page.form("Create the account")
        .fill("handle", "A")
        .fill("email", "ada@example.com")
        .submit());
    refused.assert_status(422);
    assert_eq!(refused.form("Create the account").value("email").as_deref(), Some("ada@example.com"));
    assert!(!refused.field_errors("handle").is_empty());
}
```

## 7. How an LLM author uses it

`docs/llm-authoring.md` gains a section, and the generated `AGENTS.md`
gains the same rules when `forms` is on (phase 2):

- **A form is a struct.** Derive `Entry` and `Form`. Read it with
  `ctx.form::<T>()`. Do not parse the body by hand and do not call
  `T::parse(..)?` (500).
- **Do not write an `<input>` for a field the struct has.** Use `<Field>`,
  or spread `form.<field>().attrs()` into your own markup. The accessor is
  a method, so a misspelt field does not compile.
- **Never type the token, `_method`, `enctype` or `novalidate`.** `<Form>`
  writes them. Never name a field with a leading `_`.
- **A refused form re-renders from the view, with 422.** Never rebuild it
  from the row. After a write refuses, use `refused_after` with the raw
  input.
- **A hidden, read-only or locked field is not a security check.** The
  write checks the mask.
- **A test submits the page's own form** (the existing rule), and checks
  that a refused form keeps the typed values.

What moves into the compiler: a field name in a template, a model form
field that is not a column or has the wrong type, a reserved name
(`_form`), a wire name with a dot or a leading digit, an unknown hint or
widget. What stays a test: the round trip, the 422 page, the locked field.

## 8. Options rejected

- **The form as a builder chain** (`Form::new().text("handle").min(3)`).
  A second place to state the fields, beside the struct the handler
  receives. The two drift on day two, and the builder cannot give the
  handler a typed value.
- **Rules in `#[form(..)]`.** A third rule language beside zod and
  `brocanth-schema`. The derive takes presentation only.
- **Widgets that render themselves** (Django's `Widget.render`). Looks
  belong to the application and to brocanth-ui. A widget that owns HTML
  must be overridden to restyle, which is the work this removes.
- **Bracket names** (`signup[address][city]`, Rails and PHP). A second
  spelling of a path that `FieldErrors` and `Fault` already spell with
  dots. Dots also read better in a test.
- **The unflatten in zod's `Input::form`.** It would change the query
  string's reading too, for every zod user and every generated project at
  the next `cargo update` (FB21).
- **`type="number"` for numbers.** The browser clears what it cannot
  parse, which breaks FB5 on the client (FB29).
- **A 403 for a locked name in the body.** It loses what the person typed
  when the mask changed under them (FB32).
- **A model form generated by an attribute on the model**
  (`#[form(fields(title, body))]` on `post::Model`, which sees the column
  types). It writes a struct nobody can read in the source, and
  llm-authoring's "nothing implicit" forbids that. The explicit struct
  costs a few lines and shows the writable set.
- **The admin moved to the typed derive.** The admin serves every model
  from one screen with runtime names. A derive per model would make the
  admin a code generator. Shared view, separate builders.
- **Validation in the browser first** (react-hook-form). It needs a
  client runtime and a second copy of the rules. The native attributes
  are the free part of that, and the server stays the authority.
- **A stateful form process per connection** (LiveView). PLAN.md §5
  declines it.
- **Keep the file in the session on a 422.** Bytes in a session store are
  a size and a privacy problem. The files index already holds unclaimed
  files and already purges them.
- **Accessors as an extension trait.** A template would have to import a
  trait per form; a struct the view dereferences to needs no import.

## 9. Risks

| Risk | What reduces it |
|---|---|
| Compile time. A second derive on every form struct, and `round_trip` tests. PLAN.md §6 calls compile time the budget. | The `Form` derive writes a table of hints and one accessor per field, no generic code per field. Measured in phase 1 (crate README): about 0.05 s more than `Entry` alone for a 20-field struct. |
| zod is a separate, unpublished repository (`docs/input.md` §7). Phase 0 changes it. | Phase 0 is small and lands in zod first, with its own tests. `Node::OneOf` is a new variant: an exhaustive match outside zod (brocanth-openapi's) had to learn it in the same change. |
| The unflatten changes how a flat body is read. | It runs on the `ctx.form` path only, not in zod (FB21). zod refuses a dot in `#[name]` (phase 0). A golden test covers the old flat case. |
| A stored-upload token reused by another account or another form. | The token holds the owner, the struct and the field path; the read compares all three and refuses. The token expires before `sweep_after`. |
| The lock read as the enforcement. | §4.10, the crate doc and AGENTS.md say it. A test writes a locked column with a forged body and gets the 422, and another posts through a form with no lock and gets the mask violation from the write. |
| An admin regression in phase 6. | The admin's tests do not change in that phase. `mise run standalone` runs before the merge, since the backoffice serves the admin. |
| Two rule languages stay (`brocanth-schema`, zod). | The builder reads zod only (FB20). |
| A row bomb: `lines.999999999.qty`. | The entrance caps depth, index and key count before zod (§4.4), and answers 413. |

## 10. Questions for the owner

All answered on 2026-12-30.

1. ~~**Crate and module name.**~~ Answered 2026-12-30: `brocanth-forms`
   and `forms`; `FieldErrors` stays in `brocanth-input` and the new crate
   re-exports it (FB19).
2. ~~**`brocanth-schema` and `Valid<T>`.**~~ Answered 2026-12-30: forms
   read zod only; retiring `validation` is a separate decision (FB20).
3. ~~**Where phase 0 lands.**~~ Answered 2026-12-30: `Choice` and the
   dot refusal in zod; the unflatten and its caps in brocanth-input's
   entrance, on the `ctx.form` path (FB21).
4. ~~**Model rules written twice.**~~ Answered 2026-12-30: accepted;
   `refused_after` with the raw input brings model errors back (FB22).
5. ~~**jt.**~~ Answered 2026-12-30: no; phase 8 is dropped (FB23).
6. ~~**Admin inline names.**~~ Answered 2026-12-30: the admin keeps
   `{model}-{n}-{column}`; `FieldView` takes its name from the builder
   (FB24).
7. ~~**`novalidate`.**~~ Answered 2026-12-30: `novalidate` always; the
   summary is the only alert; an `Error: ` title (FB25).
8. ~~**Forms designed at run time.**~~ Answered 2026-12-30: out; a survey
   module would be a separate design (FB26).
9. ~~**Default looks.**~~ Answered 2026-12-30: plain markup with `data-`
   hooks and no class, also with rsx-tailwind; brocanth-ui opt-in (FB27).

## 11. Phases

Each phase merges on its own and leaves `main` green. The gate of every
phase is `mise run gate`. A phase that changes the generator also runs
`mise run scaffold`, re-blesses the goldens it changes and reads the
diff, and runs the generated shapes it touches (the scoped run). The order
is the owner's (FB37): 0, 1, 2, then 4. Phases 3, 5, 6 and 7 wait for a
real form that needs them.

| # | Ships | Tests | Extra gates | State |
|---|---|---|---|---|
| 0 | zod: `#[derive(Choice)]` for a unit enum, `Node::OneOf` with `Pick`s, `outside_set`; `#[derive(Entry)]` refuses a dot or a leading digit in `#[name]`. brocanth-openapi writes a `OneOf` as a string `enum`. The unflatten is not here: it moved to phase 3, in brocanth-input (FB21). | zod: an enum reads its variants and refuses others; an `Option` and a `Vec` of one; it describes its picks in order; it gives its wire name back; compile-fail doctests for a dotted and a digit name and a variant with data. | zod's own tests. | Built: zod branch `feat/choice`. |
| 1 | `brocanth-forms`, `brocanth-forms-macros`: `View`, `FormView`, `FieldView::attrs` and `options` for every phase-1 control, the `Form` derive (hints, accessors, widget table), `blank`, `edit`, `refused`, `refused_after`, `read`; `FieldErrors` re-exported; plain rsx components `Form` (with `novalidate`), `Field`, `Fields`, `ErrorSummary` (the only `role="alert"`), `Submit`, `AutoForm`; CSRF and `_method` chrome; the secret widget; `testing::round_trip`. Flat structs only. | §6, phase 1's list. | Compile time of a 20-field struct in the crate README. | Built. |
| 2 | The `forms` module: `scaffold` feature, CLI registry line, `ctx.form::<T>()` with `Submitted` (`Good`, `Refused`) and the raw input kept for `refused_after`, `blank_in` with the token, a generated signup page and its tests, `docs/modules/forms.md`, the AGENTS.md section, the llm-authoring section. Flat structs. | Goldens for `forms` with `rsx`. The generated page test: a good submit redirects, a refused one is 422 and keeps the values, a body with no token is 403. | `BROCANTH_BLESS=1` for the goldens; the scoped generated run of the `forms` shape. | Built (§12). |
| 4 | Model forms and policy: `#[form(model = ..)]`, the compile-time column check, `from_model`, `apply` that skips locked columns, model `Errors` folded in (an unknown column to the summary), `Lock`, `ctx.form_locked`, the 422 on a locked name. | trybuild: a field with no column, a field with the wrong type. Postgres, own schema: edit, uniqueness folded back, a locked required field and a locked `bool` that the read does not take from the body, a locked name in the body is a 422 that keeps the input, a forged body stopped by the write's mask check. | Postgres tests with `BROCANTH_TEST_DATABASE_URL`. | Built (§13); the wrong-type trybuild case is not pinned (FB51). |
| 3 | Nested structs and repeated rows: the unflatten and its caps in brocanth-input's entrance (FB21, §4.4), `Fields` for a nested view, `Rows`, `extra`, blank-row drop against the row's defaults, re-indexing (FB34), `_form` add and remove, `Changed`; `TestResponse::field_errors` and `error_summary`. | Every row of §4.4's table; add, remove, the cap, a blank row dropped, an error that stays on its row after a gap closes, a nested fault under its legend, through `brocanth_test::Form` only; the query string and `ctx.search_params` read as before. | none | Built (§14). |
| 5 | File fields: `Upload`, `enctype`, the `_upload:{path}` token (FB31), the re-render that keeps the file, the lift path for a form page. Needs the attachments work on `main`. | Postgres and the disk store: a refused form keeps the file; the token of another account, or of another form's field, is refused; an expired token is refused; an abandoned upload is swept. A generated page uploads through its own form. | Storage conformance on the disk store; the scoped generated run of the shapes with `attachments`. | Waits for a real form. |
| 6 | The admin on the shared view: `Widget`, `FieldView`, `ChoiceView` shared, `FieldErrors` from `brocanth-input`; the feature without zod (FB19); `form.rsx` spreads `attrs()`; the admin gains the summary and the aria links; no `required` on inline rows (FB24). | The admin's tests, unchanged, pass. New: a refused admin form links each error through `aria-describedby`; a blank extra inline row does not block the submit. | Admin goldens; `mise run standalone` before the merge (the backoffice serves the admin). | Built (§15); the admin keeps its builder and its `FieldErrors` (FB65, FB66). |
| 7 | i18n: label and `says` keys, messages from fault codes with plurals, `{found}` off by default and never for a secret, the default catalog keys written by the module. | A French request gets French labels and messages; a missing key fails the catalog build; plurals for 1 and 3. | Goldens for `forms` with `i18n`. | Built (§16); no `{found}` at all, and no build-time key extraction (FB73, FB77). |

Phase 8 (jt form description) is dropped (FB23).

## 12. Phase 2 as built

Built 2026-12-30, flat structs only. Decisions FB38 to FB45.

**What a generated project gets** with `forms` (it needs `input` and
`rsx`):

| Item | Where | What it does |
|---|---|---|
| `Submitted<T>` | `src/pages/mod.rs` | `Good(T)` or `Refused(FormView<T>)` (FB38). |
| `ctx.form::<T>()` | `src/pages/mod.rs` | The body through `ctx.entrance().input()` (urlencoded, multipart text fields, JSON), the chrome removed (FB28), zod's parse, and the refused view with the request's chrome. `?` answers an unreadable body with 400, 413 or 415. |
| `ctx.form_input()`, `ctx.refused_after::<T>(errors)` | `src/pages/mod.rs` | The raw input, and the form again after the write refused (FB22). |
| `impl brocanth_forms::Chrome for Ctx` | `src/pages/mod.rs` | With `middleware-csrf`, the field name and the masked token from `CsrfToken`; otherwise `None` (FB39). |
| `/forms/signup` | `src/pages/forms/signup.rs`, `.rsx` | The example: a `Signup` with a text, an email, a secret, a number, a choice and a box, drawn with `<Form>`, `<ErrorSummary>`, `<Field>` per accessor and `<Submit>`. With `meta`, the `Error: ` title (FB42). |
| `## Forms` | `AGENTS.md` | The rules of §7 for an agent. |

**The example's tests** run in the generated project
(`mise run generated -- brocanth-forms`, shapes `forms` and
`forms-csrf-meta`). They drive `crate::app::handle` with a cookie jar and
the page's own form (`brocanth_test::Form`), and assert on names, ids,
`aria-describedby` and text, not on markup: a good form is a 303; a
refused one is a 422 that keeps `ab`, `12a` and the email as typed, has one
`role="alert"`, an `autofocus` summary whose links each reach a real
control, and messages under the refused fields only; a short password is
refused and never drawn again; an unknown key and `_form` never reach the
struct (303); a `#[entry(strict)]` struct refuses the unknown key in the
summary and still reads `_method` and the CSRF field. With
`middleware-csrf`, a body without the token is a 403. With `meta`, the
refused page's title starts with `Error: Sign up`.

`TestClient` drives the core application, not a generated project's
pages, so the tests carry a small `Browser` (the jar and `send`), as the
auth screens' tests do.

**In the crate:** `brocanth_forms::message` (FB40); `Chrome`, `blank_in`,
`edit_in`, `read_in`, `refused_after_in` (FB39); `autofocus` on
`ErrorSummary` (FB41); the `runtime` and `scaffold` features (FB45). The
module's goldens are `crates/brocanth-forms/tests/golden/`, its fingerprint
`tests/revisions.toml` (revision 1).

**Not in phase 2, and where it goes:**

- Nested structs, rows, the unflatten and its caps, `_form` add and
  remove, `Changed`, `TestResponse::field_errors` and `error_summary`:
  phase 3.
- `#[form(model)]`, `Lock`, `ctx.form_locked`: phase 4.
- `Upload` and the `_upload:` token: phase 5.
- Labels and messages from the catalogs: phase 7; it replaces the body of
  `message::message` only.
- `dp-post` on the generated forms: when a project serves dp-mutate
  (FB43).
- The two §4.7 checks of FB44.

## 13. Phase 4 as built

Built 2026-12-31, flat structs only. Decisions FB46 to FB52.

**In the crate:**

| Item | What it does |
|---|---|
| `#[form(model = Entity)]` (feature `model`) | Writes `from_model(&Model) -> Self` and `apply(self, &mut ActiveModel, &Lock<Self>)`. Each field must be a column of the model, of a type that converts both ways (FB51). `apply` sets the form's columns and no other, never a locked one: a key the body adds (`author_id=99`) has no field, so it never reaches a column. |
| `brocanth_forms::model::pairs(&errors)` | A model `Errors` as the `(column, message)` pairs `refused_after` takes. A column the form draws gets its message beside the field; any other goes to the summary as `Column: message` (FB22). |
| `Hint::column` | The field's name in the struct: the model's column, which a model `Errors` and a `FieldMask` name. `refused_after` matches by wire name, then by it. |
| `Lock<T>` | `Lock::new(&mask, &current)`, `Lock::from_fn(writable, &current)`, `Lock::none()`, `.readable(&read_mask)` (FB46, FB47). |
| `FormView::lock(&lock)` | A locked field is drawn as an `<output>` with the current value and no name (`FieldView::locked`, `Control::Output`, `FieldView::shown`); an unreadable one is not drawn (`FieldView::withheld`, `Control::Withheld`). `Field` draws both; `attrs()` of a locked field is `id` and `aria-describedby`. |
| `read_locked`, `read_locked_in` | The read under a lock: a locked field comes from the current value, never from the body, so a required locked field does not fail and a locked `bool` keeps its value. A body that names a locked field is refused: the input is kept, and the field says "Can no longer be changed" (FB32, FB48). |
| `message::locked()` | That message, beside `message::message`, for phase 7. |

**What a generated project gets** with `forms`:

| Item | Where | What it does |
|---|---|---|
| `ctx.form_locked::<T>(&lock)` | `src/pages/mod.rs` | `ctx.form` under a lock: `Good(T)` or `Refused(FormView<T>)`. |
| `/forms/profile` | `src/pages/forms/profile.rs`, `.rsx` | The lock's example: a handle and a `bool` locked, a display name open, with `Lock::from_fn` and a constant row (FB49). Its tests: the locked fields are `<output>`s and the form posts the open field only; a good form is a 303; a body that names the handle is a 422 that keeps the display name as typed, shows the stored handle, and never draws the posted one. |
| the `model` feature | `Cargo.toml`, with `model` | `#[form(model = Entity)]` compiles in the project. |
| two rules | `AGENTS.md`, with `model` | Write through `apply`; fold a refused save back with `refused_after` and `pairs`. The lock rule is there with or without `model`. |

The module is at revision 2. Its goldens are `forms`, `forms-csrf-meta`
and `forms-model` (with `db` and `model`).

**The tests.** `crates/brocanth-forms/tests/model.rs`, on Postgres in a
schema of its own (`Harness::isolated`), with a policy of three roles
over a `post` table and the write a page makes (FB50): an edit form shows
the stored values; a good post writes only the form's columns, and an
extra `author_id` and `id` in the body reach no column; a slug the model
finds taken comes back beside its field, with the title kept as typed
(two leading spaces); a model error on a column the form does not draw
goes to the summary; a body that names a locked field is a 422 that keeps
the input and writes nothing; a page with no lock is stopped by the write
mask (`MaskViolation::Forbidden`); a proofreader's post reads the locked
required title and the locked `bool` from the row and leaves them as
they were; a locked readable field is an `<output>`, an unreadable one
draws nothing, and the form posts the open fields only. `tests/forms.rs`
covers the lock with no database, and the panic for a mask of another
table. trybuild: a model form field that is not a column (FB51), in the
nextest group `trybuild`. `mise run database` runs the crate now
(`DB_CRATES`).

**Not in phase 4, and where it goes:**

- `#[form(choices = "authors")]` and choices from rows (§4.9): a later
  change, when a real form needs a foreign key. Until then a page sets
  `FieldView::choices` and the widget is a number.
- A trybuild case for a field of the wrong type (FB51).
- Nested structs and rows under a lock or a model: phase 3 (§14).
- A model form for a create: it works (`Lock::new(&writable_on_create,
  &defaults)`, `apply` on a fresh `ActiveModel`), but no test or example
  covers it yet.

## 14. Phase 3 as built

Built 2026-12-31. Decisions FB53 to FB62.

**In `brocanth-input`:**

| Item | What it does |
|---|---|
| `Entrance::form_input()` | `input()`, then the dotted names of a urlencoded or multipart body read as paths (§4.4). A JSON body comes back as `input()` gives it. `input()`, `asked()` and zod's readers do not change (FB21). |
| `paths::unflatten`, `paths::Fault` | The grammar of §4.4 and FB54. A name no form draws is `Unreadable::Path`, 400; a body over a cap, 413. |
| `PathLimits`, `Entrance::with_paths` | The caps: 8 steps, an index under 1000, 1000 pairs (FB53). |

**In `brocanth-forms`:**

| Item | What it does |
|---|---|
| `#[nested]`, `#[form(rows, extra, row)]` | A nested struct and rows (FB55). The derive writes `{Struct}Part<'a>`, the accessors over a group (FB60), and puts the inner struct's hints in `Hint::group` (`Group`, `Form::HINTS`). |
| `Widget::Nested`, `Widget::Rows`, `FieldView::fields`, `max`, `row`, `kept` | A group in the view: its fields, or its rows (each a `Nested` named `lines.0`), the cap, the row's name, the kept marker (FB56). `View::field` finds a dotted path. |
| `Submitted`, `submitted`, `submitted_in`, `submitted_locked`, `submitted_locked_in` | `Good`, `Refused`, `Changed` (FB59). The read: chrome off, the button pressed (FB58), the lock, the blank rows dropped (FB57), every `_` name off at every depth, then zod; a refused form from the same body, so a row's text and its messages share one index (FB34). |
| `Rows<'a, T>` | `form.lines()`: `.rows()` with each row's accessors, `.view()`, `.len()`. |
| `views::Fieldset`, `Row`, `AddRow` | The parts of a group; `Field` draws a group whole with them. `Form` draws the hidden default button when the form has rows (FB57). |
| `FieldView::add_attrs`, `remove_attrs`, `can_add`, `add_label`, `remove_label` | The buttons, as attributes a component spreads. |
| `testing::round_trip` | Through `Entrance::form_input`; it covers nested structs and rows, and refuses a secret at any depth. |

**In `brocanth-test`:** `Html::field_errors(name)` and
`Html::error_summary()`, and the same on `TestResponse` (FB61).

**What a generated project gets** with `forms` (revision 3):

| Item | Where | What it does |
|---|---|---|
| `Submitted` | `src/pages/mod.rs` | `brocanth_forms::Submitted`, re-exported: `Good`, `Refused`, `Changed`. |
| `ctx.form`, `ctx.form_locked`, `ctx.form_input` | `src/pages/mod.rs` | Read through `Entrance::form_input`. |
| `/forms/order` | `src/pages/forms/order.rs`, `.rsx` | A name, a nested address drawn whole by `<Field>`, and one to five lines laid out with `<Fieldset>`, `<Row>`, `<AddRow>` and the typed accessors. Its tests: a good order redirects and its blank line is dropped; add and remove answer 200 and keep what was typed; an error stays on its line after a blank line is dropped (`field_errors`, `error_summary`); a missing city is refused inside its fieldset; no line is refused on the lines; "Add line" is not drawn at five; `lines.01.qty` is a 400 and `lines.1000.qty` a 413. |
| `Changed` arms | `signup.rs`, `profile.rs` | Each `match` draws a changed form with 200. |
| AGENTS.md | `## Forms` | Nested structs, rows, the buttons, the kept row, `field_errors`. |

**The tests.** `brocanth-input`: every row of §4.4's table and FB54 as
unit tests (`paths.rs`), the form path for a urlencoded, a multipart and
a JSON body, the query string unchanged, the caps as settings.
`brocanth-forms/tests/rows.rs`: the names and legends; a blank extra row
dropped; an error that stays on its row after a gap closes and a blank
row drops, with its summary line; add, add at the cap, remove; a button
that names no rows field; Enter; a cleared edit row kept and refused, and
removed by its button; a nested struct's rule under its legend; a missing
nested field and the row count's `min` and `max`; `address.0`; the round
trip; a JSON body; `refused_after` by path; a locked rows field.
`brocanth-test`: `field_errors` through a field, a group, a nested
struct and a hand-written paragraph; `error_summary`.

**Not in phase 3, and where it goes:**

- A row type with defaults drawn in its extra rows: the comparison of
  FB57 is ready for it, and nothing draws one yet.
- Labels and messages of the buttons and the summary in a locale: phase
  7, with `message::message`.
- `Option<Address>` as an optional nested struct: zod's `#[nested]` reads
  one struct, and an optional group needs a rule for "all blank".
- Faults on the fields of a locked group: the group is drawn from the
  current value, and its fields' own messages are not kept.

## 15. Phase 6 as built

Built 2026-12-31. Decisions FB63 to FB70.

**In brocanth-forms:**

| Item | What it does |
|---|---|
| feature `view` | `View`, `FieldView`, `ChoiceView`, `OptionView`, `Control`, `SummaryItem`, `id_for`: the view with no zod and no derive (FB63). `runtime` and `rsx` take it; the default is `runtime` and `rsx`. |
| `Widget::Time`, `Widget::DateTime` | `type="time"` and `type="datetime-local"`, or `type="text"` when the held text is not one the input keeps (FB64). |

**In brocanth-admin** (it takes `brocanth-forms` with `view` alone, and
re-exports it as `brocanth_admin::forms`):

| Item | What it does |
|---|---|
| `Field::view`, `Field::view_named(name)` | The field as a `FieldView`, named by its column or by the name the builder gives (FB24). The widget maps by FB64; the values are the field's own text (FB5). |
| `InlineRow::view(&field)` | A child row's field, named `{model}-{n}-{column}`, never `required` (FB24). |
| `FormCtx::view()` | The whole screen: the parent's fields, then each inline row's, the form's messages and each row's (FB69). |
| `templates/form.rsx` | Spreads `attrs()` into the admin's own controls, with its classes (FB67); draws the summary and `<form { ...view.form_attrs() }>` with `novalidate`. |
| `form_page` | `Error: ` before the page title when the form has a message (FB25). |

**What changed in the markup** (the names a form posts did not):

| Before | After |
|---|---|
| a control's id: the column (`title`); none on an inline row | `f-title`, `f-post-0-title` (FB68) |
| a field's messages: one `<p class="… text-danger">` each | `<div id="{id}-error" data-field-error>` with one `<p>` each, named by the control's `aria-describedby`, and `aria-invalid="true"` on the control |
| help: a `<p>` with no id | `<p id="{id}-help" data-field-help>`, in `aria-describedby` |
| the form's messages: a red `<div>` each, no role | one summary, `data-error-summary`, `role="alert"` (the only one), `tabindex="-1"`, `autofocus`, a link per refused field, inline rows included |
| `<form method="post" action>` | the same, with `novalidate` and `data-form` |
| a number: `type="number"` | `type="text"` with `inputmode="numeric"` or `"decimal"` (FB29) |
| a date-time the input cannot read: `type="datetime-local"`, drawn empty | `type="text"` with the text (FB64) |
| a select with a required value it does not hold: the first choice shown chosen | an empty option, chosen (FB30) |
| a textarea's text right after the tag | after one newline, which the parser drops, so a text that starts with a newline keeps it |
| no `maxlength` | `maxlength` from the column's length, a hint (FB68) |
| a read-only field's `<output id="{column}">` | `<output id="f-{column}">`, no name, `aria-describedby` when it has a message |
| the page title `Edit post · Admin` on a refused form | `Error: Edit post · Admin` |

**The read mask and locks still apply.** `Admin::lock` drops a column the
read mask refuses before the view is built (T128), so it has no field, no
id and no summary line; a column the write mask refuses is `ReadOnly`, a
locked `FieldView`, an `<output>` with no name (T126–T134).

**Tests.** The admin's tests did not change, and pass. New,
`crates/brocanth-admin/tests/shared_view.rs`: a refused form links each
message to its control through `aria-describedby`, on the parent's form
and on an inline row; the summary is the one `role="alert"`, carries
`tabindex="-1"` and `autofocus`, and each link reaches a control; the
page title starts with `Error: `; the form says `novalidate` and posts
the names it did; no inline control is `required`, and a blank extra row
does not stop a save (303); a read-only column is an `<output>` with no
name and a label. brocanth-forms' `view.rs`: a time and a date-time the
input cannot keep are drawn as text. `tests/ejected/form.rsx` is the new
template, rewritten for an outside crate.

**Not in phase 6, and where it goes:**

- The attachments page through the view: phase 5 (FB70).
- One `FieldErrors` for the admin and the typed forms (FB66): when the
  backoffice wire next changes version, if a reason to merge them comes.
- The admin's messages in the request's locale: phase 7.

## 16. Phase 7 as built

Built 2026-12-31, flat structs only. Decisions FB71 to FB78, each
decided without the owner.

**In the crate:**

| Item | What it does |
|---|---|
| `Chrome::form_text(key)`, `Chrome::form_number(key, n)` | The request's words: a key with no number, and a key with the rule's limit. Both `None` by default, so a project without `i18n` stays English (FB71, FB78). |
| `message::message_in(request, form, field, fault)` | The fault's key, read from the request, else the English text. `message::message` is the English text alone, as before. |
| `message::locked_in`, `message::said_in`, `message::text`, `message::form_key` | The locked message, a write's message (`Said`), any word with its English default, and the struct's key (`PostForm` is `post_form`). |
| `message::NUMBER_KEYS` | The ten keys that take a number; the generated `form_number` has one arm per key. |
| `message::Said` | A write's message: `Words` (drawn as written) or `Rule { code, count, english }` (translated). `refused_after` takes either (FB76). |
| `model::messages(&errors)` | A model `Errors` as `(column, Said)`: a rule's default message as a `Rule`, the author's own words as `Words` (FB75). |
| `View::error_prefix`, `View::separator`, `FieldView::words` (`Words`: `yes`, `no`, `add`, `remove`) | The words a view draws after it is built: the title prefix, the summary's `Label: message` separator, a locked box's answer, the row buttons' verbs (FB74). |
| `blank_in`, `edit_in`, `read_in`, `read_locked_in`, `refused_after_in` | Each builds the view with the request's words: labels, help, placeholders, choices, the submit text, the summary's heading, every message. |

`brocanth-model` gains `Entry::count`, `Errors::add_counted`,
`errors::default_message` and `Entry::is_default`; the length rules
record their number (FB75).

**What a generated project gets** with `forms` and `i18n`:

| Item | Where | What it does |
|---|---|---|
| `form_text`, `form_number` | `impl brocanth_forms::Chrome for Ctx`, `src/pages/mod.rs` | The catalogs by name, and the typed `t::forms::error::*` functions for the keys with a number. |
| `[forms]` | `locales/en.toml`, `locales/fr.toml`, written by `i18n` | Every message key, the summary's heading, `Error: `, the separator, Yes and No, and the examples' labels, help, choices and submit text, in English and French. |
| two French tests | `src/pages/forms/signup.rs` | A French page's labels, messages and summary; a French message never says the secret or its length. With `meta`, the refused title starts with `Erreur : `. |
| one French test | `src/pages/forms/profile.rs` | The locked box says `Oui`; a locked name in the body is refused in French. |
| one French test | `src/pages/forms/order.rs` | The buttons say `Ajouter ligne` and `Retirer ligne 2`; a refused row reads `Ligne 1, Quantité : …` in the summary. |
| one rule | `AGENTS.md` | Where a form's words live, and that a message never takes the value. |

The French page is `?locale=fr` (the hook keeps it in a cookie for the
post), or `/fr/forms/signup` with `i18n-routing`. Every project with
`forms` gets the new `ctx.refused_after` parameter (FB76).

The `forms` module is at revision 4, `i18n` at revision 7. Its goldens
are `forms`, `forms-csrf-meta`, `forms-model`, `forms-i18n-routing` and
the new `forms-i18n` (with `i18n` and `meta`).

**The tests.** `crates/brocanth-forms/tests/forms.rs`, with a French
`Chrome` that knows some keys: a French request gets French labels, help,
choices, messages, summary, submit text and title; a key the catalog
lacks keeps the English message or the struct's label; with no request,
every word is English; a French message for a secret holds the limit and
never the text or its length; a locked box says `Oui` and a locked name
is refused in French; a model rule's default message is translated, the
author's own words are not, and an unknown column goes to the summary
with the French separator. `src/message.rs` checks that a catalog gets
the limit and never the count found. `brocanth-model` checks that a
default message is known by its code and number, and that the number
survives the hook's channel.

**Not in phase 7, and where it goes:**

- A build step that writes every form's keys into `en.toml` (FB73).
- The page's own text in the examples (`<h1>`, the title): the page's,
  not the form's.
- A whole sentence per button (`Ajouter une ligne`): a button is a verb and the row's name, so an article or a gender a language needs is not served.
- The admin's words. Since phase 6 the admin draws through the shared
  view, but builds its `View` and its messages itself, with no `Chrome`:
  its labels, messages and summary stay English. A later change can
  give its builder the same lookup.
- `brocanth add forms` after `i18n` cannot add the keys to catalogs the
  developer edited: copy `[forms]` from `FORMS_EN` and `FORMS_FR` in
  `crates/brocanth-i18n/src/scaffold.rs` (the Upgrade step says so).
  Until then rustc names each `forms.error` key `form_number` calls.
