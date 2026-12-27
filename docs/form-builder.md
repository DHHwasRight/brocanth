# Form builder: one struct, one form

Status: proposed (2026-12-27). Design only; nothing here is built. The
decisions number FB1 on. §10 has the questions for the owner.

Read first: `docs/input.md` (the entrance, `Sent`, the 422),
`crates/brocanth-input/src/rerender.rs` (`FieldErrors`, `rerender`),
`crates/brocanth-input/src/described.rs` (the route table names "a form
builder" as one of its readers), zod's `src/node.rs` (`Node`, `Field`) and
`src/give.rs` (`Give`), `crates/brocanth-admin/src/form.rs` and
`templates/form.rsx`, `crates/brocanth-admin/src/inline.rs`,
`crates/brocanth-test/src/form.rs`, `crates/brocanth-policy/src/mask.rs`,
`docs/attachments.md` (A8, A11, A12; on its branch until it merges).

## 0. Decisions, one line each

| # | Decision |
|---|---|
| FB1 | "Form builder" means a typed form: one Rust struct gives the parse, the rules, the markup, the 422 re-render and the test. It does not mean a form designed at run time and stored in the database. |
| FB2 | The struct that derives `zod::Entry` is the one source of fields, rules, labels and messages. The builder reads `T::describe()` (`zod::Node`). It adds no second rule language. |
| FB3 | A second derive, `brocanth_forms::Form`, carries what zod cannot know: widget, help, placeholder, `autocomplete`, choices, submit text. It writes one accessor method per field. |
| FB4 | The builder owns state and attributes, not looks. A `FieldView` gives the name, id, value, errors and every `aria-*` and constraint attribute. A component library spreads them. The crate ships one plain set of rsx components. |
| FB5 | A refused form keeps the submitted text, never a value rebuilt from the parse or the row. |
| FB6 | A field's name is its dotted path: `address.city`, `lines.0.qty`. The entrance unflattens a flat form by dots before zod reads it. The name, the `FieldErrors` key and the fault path are one string. |
| FB7 | `ctx.form::<T>()` returns `Submitted::Good(T)`, `Refused(FormView<T>)` or `Changed(FormView<T>)`, and `?` answers an unreadable body with 400, 413 or 415. |
| FB8 | Repeated fields render their rows plus `extra` blank rows. Add and remove are submit buttons; the server re-renders with 200. No script is needed. |
| FB9 | The `<Form>` component writes the CSRF field, the `_method` field and the `enctype` itself. The struct's field types decide `multipart/form-data`. |
| FB10 | A policy `FieldMask` locks fields: a locked field renders read-only and a submission that sends it is a 403. The lock is for the screen; the write still checks the mask against the changed columns. |
| FB11 | A model form is an explicit struct with `#[form(model = post::Entity)]`. The derive checks at compile time that each field is a column of a compatible type, and writes `from_model` and `apply`. |
| FB12 | The admin keeps its runtime descriptor and builds the same `FormView` value. One view layer, one `FieldErrors`, one set of attributes serve typed forms and the admin. |
| FB13 | A file field holds an `Upload`. With `attachments`, a refused form has already put the file in the indexed store, unclaimed, and the re-render carries a signed token for it. Without `attachments`, the re-render asks for the file again. |
| FB14 | Labels and messages go through `brocanth-i18n` when the project has it. A message is built from the fault's code and numbers, not parsed from English. |
| FB15 | `dp-post` is an attribute on the same form. The form works with no script; with the script, a 422 swaps the form in place. |
| FB16 | Tests need no new client. `brocanth_test::Form` already submits the page's own form; it learns dotted names, rows and an assertion that finds a field's error through `aria-describedby`. |
| FB17 | jt (JSON) gets a form description only in the last phase, and only if the owner wants it. |
| FB18 | The work lands as a new crate, `brocanth-forms`, and a `forms` module behind its `scaffold` feature. The module needs `input`. |

## 1. What exists

The parts of a form are all built. Nothing ties them together.

| Part | Where | What it does |
|---|---|---|
| Parse | `brocanth-input`, `zod::Entry` | A urlencoded, JSON or multipart body becomes `T`, or every fault at once. `Sent::Good`, `Faulty` (422), `Unreadable` (400/415). |
| Describe | `zod::Node`, `zod::Field` | A struct describes itself: field names, labels, `says`, required, text and number bounds, lists, nested objects. |
| Give | `zod::Give` | A struct becomes a `zod::Value`. This is the prefill of an edit form. |
| Re-render | `brocanth_input::rerender`, `FieldErrors` | The 422 path: the same render function, given the errors. `FieldErrors::render` writes `{field}-error` with `role="alert"`. |
| Rules at build | `zod::accepts!` | A literal is checked against a rule by the compiler. |
| Second vocabulary | `brocanth-schema` (`validation`) | `Valid<T>`, a typed witness. Not bridged to `Entry` (`docs/input.md` §7). |
| Model rules | `brocanth_model::validates` | Presence, length, format, uniqueness, run in the `ActiveModel` hooks. `Errors::on(field)`. |
| Admin form | `brocanth-admin` `form.rs`, `inline.rs`, `form.rsx` | A form from a runtime `ModelDescriptor`: twelve widgets, choices, foreign keys, inline rows with Django prefixes, `lock` from the field mask, its own `Submission` and its own `FieldErrors`. |
| Field mask | `brocanth_policy::FieldMask` | `writable` and `writable_on_create`, checked against `Tracked::changed()`. |
| CSRF | `brocanth_middleware::Csrf` | `CsrfToken::hidden_field`, `stamp_forms`, the `x-csrf-token` header. |
| Method override | `brocanth_middleware::MethodOverride` | `_method` in a POST body. |
| Enhancement | `brocanth_middleware::dp::SCRIPT` (`dp-post`) | Sends the form, swaps a 422 like a 2xx. |
| Test | `brocanth_test::Form` | Finds a form on a page, fills it as a person can, submits it with the page's cookies. |
| Uploads | `brocanth-input` multipart, `brocanth-storage`, attachments (branch) | Files beside the struct. A1 to A15 attach a stored file to a record. |
| Looks | brocanth-ui (sibling repository) | `Input`, `Textarea`, `Checkbox`, `NativeSelect`, `FieldSet`, `FieldError`: rsx components that take `aria-invalid` from the caller. |

So today a page writes each `<label>`, `<input>`, `id`, `aria-describedby`
and error paragraph by hand, once per field, and keeps them in step with
the struct by eye. The admin does the same work a second way, from a
runtime descriptor, with a second `FieldErrors`. `brocanth-schema`'s
`Valid<T>` is a third way to say the rules.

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
| GOV.UK design system | An error summary at the top, each item a link to its field; `aria-describedby` to the hint and the error. | Nothing: it is the accessible pattern, and we copy it. |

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
5. A field the user may not edit is shown read-only and refused on submit.
6. File fields, with attachments, that survive a 422.
7. Progressive enhancement through `dp-post`, with the same markup.
8. Labels and messages in the request's locale.
9. The admin draws its forms through the same view layer.
10. A test submits the page's own form and checks the re-render.

### Non-goals

- **A form designed at run time** (a survey or a contact form a person
  builds in a screen and the database stores). PLAN.md §12 declines
  dynamic collections: runtime schema and compile-time types cannot both
  be the source of truth. §10 Q8 asks whether a separate module should
  store such answers as JSON.
- **Client-side validation as a product.** The browser gets the native
  constraint attributes (`required`, `minlength`, `max`) because they are
  free. The server stays the authority and every rule runs there.
- **A widget library.** brocanth-ui and the admin own looks. This crate
  owns attributes and state (FB4).
- **A wizard (multi-step form) or a field shown only when another has a
  value.** These stay hand-written. §6 says how they compose.
- **A new rule language.** zod is the one (FB2).

## 4. The design

### 4.1 One struct (FB2, FB3)

```rust
use brocanth_forms::{Form, Upload};
use zod::{Entry, Int, Text};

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

    #[check(Int::new().from(13).to(130))]
    pub age: i64,

    #[form(widget = "textarea")]
    pub bio: Option<String>,

    pub plan: Plan,            // a unit enum: a <select> or radios

    pub newsletter: bool,      // a checkbox; unticked sends nothing

    #[nested]
    pub address: Address,      // a <fieldset>, names `address.city`

    #[list(max = 10)]
    #[nested]
    #[form(extra = 1)]
    pub lines: Vec<Line>,      // rows, names `lines.0.qty`

    #[form(accept = "image/*")]
    pub photo: Option<Upload>, // multipart; see §4.8
}
```

`Entry` stays what it is: the parse and the rules. `Form` reads the same
struct and adds three things:

1. **The hints.** `#[form(..)]` takes `widget`, `help`, `placeholder`,
   `autocomplete`, `accept`, `extra`, `choices`, `submit`, `hidden`,
   `readonly`. Each one is presentation: none changes what the server
   accepts.
2. **A widget per field**, from its zod `Node` and its Rust type when no
   hint names one (the table below). It is the admin's `widget_for`, read
   off a `Node` instead of a column.
3. **An accessor per field.** `form.handle()` returns a `FieldView`;
   `form.address().city()` reaches a nested one. A misspelt field is a
   compile error, not an empty `<input>` (llm-authoring: mistakes become
   compile errors).

| Node, type | Widget | Attributes it gets |
|---|---|---|
| `Text`, shape `Email` | `email` input | `type="email"`, `minlength`, `maxlength` |
| `Text`, shape `Digits` | text input | `inputmode="numeric"` |
| `Text`, shape `Date` | `date` input | `type="date"` |
| `Text`, other | text input | `minlength`, `maxlength` |
| `Int` | `number` input | `min`, `max`, `step` |
| `Real` | `number` input | `min`, `max`, `step="any"` |
| `Bool` | checkbox | `value="on"` |
| unit enum (`Choice`) | `<select>`, or radios with `widget = "radios"` | one `<option>` per variant |
| `List` of a unit enum | checkboxes | one per variant, same name |
| `List` of `Object` | rows (§4.6) | |
| `Object` (`#[nested]`) | `<fieldset>` with a `<legend>` from the label | |
| `Upload` | `file` input | `accept`; the form gets `enctype` |
| `Optional(..)` | the inner widget | no `required` |

**Why a second derive and not more attributes on `Entry`.** zod is a
validation crate with its own repository and other users. A widget name in
its derive would make every zod user carry presentation. The two derives
read one struct, so they cannot drift on the fields, and `Form` takes the
rules from `T::describe()` at run time, so they cannot drift on the rules
either.

**A unit enum** needs zod's help: zod has no enum node today
(`Code::OutsideSet` exists; no `Node` uses it). Phase 0 adds
`#[derive(zod::Choice)]` for a unit enum: a `Node::OneOf` with the wire
values and labels, and a read that refuses any other value with
`outside_set`.

### 4.2 The view (FB4, FB5)

`FormView<T>` is a plain value. It holds, per field: the dotted name, the
id, the label, the help, the widget, the submitted text (or the given
value), the choices, the required flag, the facts for the constraint
attributes, the read-only flag and the messages. It also holds the
messages at the root (a whole-struct `rule`), the submit text, and the
form's chrome (§4.7).

It has three ways in:

| | Values from | Errors |
|---|---|---|
| `Signup::blank()` | the defaults | none |
| `Signup::edit(&value)` | `value.give()` (`zod::Give`) | none |
| `Signup::refused(&input, &faults)` | the submitted text, as it arrived | from the faults |

**FB5, the admin's first rule, made general.** A refused form holds the
text the person sent, not a value rebuilt from a parse. `age=12a` comes
back as `12a`, not as an empty box and not as `12`. The admin's `form.rs`
says why: a form that loses what was typed is the most-hated bug a form
can have, and the obvious code rebuilds from the row.

`FieldView::attrs()` is the heart of FB4. It returns every attribute the
control needs, as pairs an rsx spread takes:

```text
name="address.city" id="f-address-city" value="Lyon"
required minlength="2" maxlength="80" autocomplete="address-level2"
aria-invalid="true" aria-describedby="f-address-city-help f-address-city-error"
```

A component library spreads them: `<Input { ...field.attrs() } />` in
brocanth-ui, the admin's own `<input>` with its Tailwind classes. The
crate's plain components are the default:

```rust
// src/pages/signup.rsx
pub fn SignupPage(form: &FormView<Signup>) -> Element {
    <Form form={form} action="/signup">
        <ErrorSummary form={form} />
        <Field field={form.handle()} />
        <Field field={form.email()} />
        <Field field={form.age()} />
        <Fields form={form.address()} />
        <Rows rows={form.lines()} />
        <Submit form={form} />
    </Form>
}
```

Three levels, as Django has: `<AutoForm form={form} />` draws every field
in order; `<Field>` draws one with its label, help and errors; and
`form.handle().attrs()` gives the raw attributes for markup written by
hand. A page mixes the three.

**Accessible markup is not the author's job.** The components and `attrs`
always write:

- a `<label for>` on every control, and a `<fieldset>` and `<legend>` for
  a group of radios or checkboxes and for a nested struct;
- `aria-invalid="true"` on a field with a message, and `aria-describedby`
  to the help and the error ids;
- the error summary at the top, `role="alert"`, with a heading and one
  link per message to the field's id (the GOV.UK pattern), so a screen
  reader hears the count and can jump;
- `required` and the constraint attributes from the zod facts;
- the error ids `{id}-error`, which is today's `FieldErrors::render`
  contract with an `f-` prefix added (§10 Q7 asks about `novalidate`).

### 4.3 The handler (FB7)

```rust
pub fn handle_get(ctx: &mut Ctx) -> Result<impl IntoResponse, Error> {
    Ok(page(ctx, Signup::blank()))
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
`ctx.form::<T>()` is `ctx.read::<T>()` with the view built in:

- `Good(T)`: every rule passed. The handler writes.
- `Refused(FormView<T>)`: rules failed. The view holds the submitted text
  and the messages. The page renders it with 422.
- `Changed(FormView<T>)`: the person pressed "add a row" or "remove"
  (§4.6). No rule ran; the page renders it with 200.
- `?` turns `Unreadable` into 400, 413 or 415 through the same
  `unreadable` answer `docs/input.md` §4 uses. This avoids the trap that
  page names: a bare `?` on `Faults` answers 500.

A rule that only the write can check (uniqueness, a foreign row that
vanished, a model `validates`) folds back into the view:

```rust
Err(e) if e.is_invalid() => {
    let form = Signup::refused_after(&signup, e.errors().unwrap());
    Ok(page(ctx, form).status(422))
}
```

`refused_after` takes the parsed value (all its fields passed the struct's
rules, so its text is what was sent) and the model's `Errors`, keyed by
column name. A model form (§4.9) maps a column to its field; a plain form
matches by name.

### 4.4 Names: dotted paths (FB6)

The name of an input is the path of its value: `handle`, `address.city`,
`lines.0.qty`, `tags` (repeated for a checkbox group). Three things already
use this spelling: `FieldErrors` keys (`rerender.rs`: "the name a nested
form field carries"), `Fault::path` and `Faults::by_path`. The fourth, the
parse, does not: `zod::Input::form` builds a flat map, so `address.city`
arrives as one key with a dot in it and `#[nested]` cannot read it.

Phase 0 adds the unflatten: before zod reads a flat input, a name with a
dot becomes a nested map, and a segment that is all digits becomes a list
index. `lines.0.qty=2&lines.1.qty=5` becomes `{lines: [{qty: 2}, {qty:
5}]}`. A gap in the indexes (a removed row) closes up, in index order.

Rules that keep it safe:

- The derive refuses a `#[name("..")]` with a dot or a leading digit. A
  wire name with a dot would be read as a path.
- A name may nest 8 levels and a list may hold `max` items (default 1000
  when the struct says none). The entrance answers 413 past either, before
  zod sees it. A flat body that names `lines.999999999.qty` must not
  allocate a billion rows.
- A JSON body is unchanged: it is typed and already nested.

### 4.5 Nested structs

A `#[nested]` field renders as `<Fields form={form.address()} />`: a
`<fieldset>` with its label as the `<legend>`, and its fields inside. Its
messages are under `address.city`, which the parse already produces. A
root fault of the nested struct (its own `rule`) shows under the legend.

### 4.6 Repeated rows (FB8)

A `Vec<Nested>` field renders one row per item, plus `extra` blank rows.
The rules are the admin's inline rules, which already work without a
script:

- **A blank row that comes back blank is dropped** before zod reads it. A
  row is blank when every one of its fields is empty or unticked.
- **Add a row:** a submit button `name="_form" value="add:lines"`. The
  server reads the body, appends a blank row, runs no rule, and returns
  `Changed` (200). No script is needed; with `dp-post`, only the form
  swaps.
- **Remove a row:** a submit button `value="remove:lines.3"`. The same,
  with that row dropped and the later indexes moved up.
- **Order:** the order of the indexes. No drag and drop in phase 3.
- **A cap:** the list's `max` from zod. "Add" is not drawn at the cap, and
  the parse refuses past it.

The `_form` field is reserved. The derive refuses a field named `_form`.
`brocanth_test::Form::submit_with("Add a line")` presses the button, as a
person does.

### 4.7 CSRF, method override and encoding (FB9)

`<Form>` writes the opening tag and three hidden things the author must
never type:

| | From | Why the component and not the author |
|---|---|---|
| the CSRF field | `CsrfToken::hidden_field`, when `middleware-csrf` is on | `stamp_forms` exists for markup a project did not template. A form the project templates knows it posts. |
| `_method` | `FormView::method(Verb::Patch)`; the field name from `MethodOverrideConfig` | A browser sends only GET and POST. A form that says PATCH renders `method="post"` and the field. Without `MethodOverride` in the project, `method(..)` with a verb other than GET or POST is a startup error with a `help:` line. |
| `enctype` | the struct: any `Upload` field makes it `multipart/form-data` | A file form without it sends the file name and no bytes. Today an author must remember it. |
| `dp-post` | `FormView::enhance()`, on by default when the project has `dp` | §4.11 |

The generated `Ctx` gives the view its chrome: `ctx.form::<T>()` and
`T::blank_in(ctx)` fill the token and the override field name from the
request. A `FormView` built outside a request (a test, a static page) has
no token, and `<Form>` with `method="post"` and no token in a project with
`middleware-csrf` panics in debug builds with a `help:` line. A form that
posts and lacks the token is a 403 a person finds in production.

### 4.8 File fields (FB13)

`Upload` is a field type the derive knows. It reads the file part of the
same name from `Entrance::multipart()`, under `multipart::Limits`. It
holds one of two things:

- `Upload::Fresh(FilePart)`: the bytes arrived in this request.
- `Upload::Stored(key)`: a file the files index already has, named by a
  signed token in the hidden field `{name}.stored`.

The problem is the one attachments A11 names: **a browser cannot refill a
file input.** On the admin edit form, a 422 for another field would lose
the upload. Rails solves it with direct uploads and a `signed_id`. This
design solves it with the parts the attachments work builds:

1. The form is refused. Before the re-render, each `Fresh` upload is put
   through the indexed store, owned by the request's account, unclaimed
   (attachments A8, `Source::upload`).
2. The re-render draws the file input empty, the file's name and a remove
   button beside it, and a hidden `{name}.stored` with a token: the key,
   the owner and an expiry, signed with the application's key.
3. The next submit sends the token. The derive checks the signature, the
   expiry and that the owner is the same account, and gives
   `Upload::Stored(key)`. The handler attaches it with
   `Source::stored(key)`.
4. If the person leaves, nothing claims the file, and `storage-sweep`
   deletes it after `sweep_after` (attachments A6).

Without `attachments` (no index to hold an unclaimed file), a refused form
cannot keep the file. The re-render then says so beside the field: "Choose
the file again." That is a stated limit, not a silent loss.

The CSRF field of a multipart form reaches the check through the
attachments lift (A12) on the paths it names. A form page with an upload
is one more such path; the `forms` module adds it when it writes the page.

### 4.9 Model forms (FB11)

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
  and `PostForm::apply(self, &mut post::ActiveModel)`, which sets only these
  columns;
- maps a model `Errors` key (a column) to its field for `refused_after`.

The model's `#[validates]` rules run in the `ActiveModel` hooks on the
write, as PLAN.md §7 requires. The form's zod rules run on the parse. A
rule in both places is written twice; §10 Q4 asks whether to close that.

**Choices from rows** (`author_id`): `form.author_id().choices(list)` at
request time, where `list` comes from a read under the policy's
`condition()` (CLAUDE.md: do not filter after a paginated load). The parse
cannot check that the submitted id is one of them: it has no database. The
write must: a foreign key under its own read rule, or a `Verified` read of
the target row. A forged id is the same attack with or without a form.

### 4.10 Policy (FB10)

```rust
let mask = policy.writable(&subject);          // FieldMask<PostColumn>
let form = PostForm::edit_in(ctx, &post).lock(&mask);
```

`lock` takes a `FieldMask<C>` (matched by the column's database name, the
names a model form already shares) or any `Fn(&str) -> bool`. A locked
field renders as `<output>`, with no input and no name, as the admin's
`Form::lock` does. `ctx.form::<T>()` given the same mask answers 403 when
the body carries a locked name: that request was not made with this form.

**The lock is not the enforcement.** It hides a control. The write still
runs `mask.check(tracked.changed())` with the `Verified` witness the
handler holds. A form that forgot to lock a field shows a control that
fails on save; it never writes a column the policy refuses. Stated in the
crate doc and in AGENTS.md, because the opposite reading is the hole.

A create form uses `writable_on_create`, an update form `writable`. The
helper takes the mask, not the policy, so the page states which one.

### 4.11 Progressive enhancement (FB15)

The form is plain HTML: `method="post"`, no script needed, and it works
with JavaScript off. With the `dp` script on the page, `<Form>` adds
`dp-post`. The script sends the form (urlencoded, or multipart with a
file, and the token in `x-csrf-token`), and swaps a 422 in place like a
2xx (G2). "Add a row" and "remove" are submit buttons, so they enhance the
same way. After a swap, focus moves to the error summary, which carries
`tabindex="-1"`; the script already settles a swapped node, and this is
one attribute it reads.

`dp::Directive::Redirect` is the success answer to a `dp-post`; a plain
POST gets a 303. The generated page helper picks by `DpRequest`, so a
handler writes the redirect once.

### 4.12 Labels and messages in a locale (FB14)

Labels: `#[label("Handle")]` stays the text in the default locale. With
the `i18n` module, the view looks up `forms.<Struct>.<field>.label` in the
request's catalog and falls back to the literal. The `forms` module adds
the keys of every `Form` struct to the default catalog at build, so the
build check of `docs/i18n.md` flags a translation that misses one.

Messages: a `zod::Fault` carries a `Code` (`too_small`, `missing`,
`outside_set`, ..), the limit and the value found. The view builds the
message from the key `forms.error.<code>.<node kind>` with `{label}`,
`{limit}` and `{found}`, and CLDR plurals for counts ("at least 1
character", "at least 3 characters"). `#[says("..")]` becomes the key
`forms.<Struct>.<field>.says`, with the literal as the default-locale
text. No message is made by parsing English.

Without `i18n`, the view uses zod's English, as today.

### 4.13 jt (FB17)

jt renders JSON, not HTML. A jt project has no form markup to build. What
it can use is a form description: `form.json()`, the view as data (fields,
kinds, rules, values, messages), for a client that draws its own form (a
mobile application, an island). A JSON 422 already exists:
`application/problem+json` with one entry per fault. This is the last
phase and it waits for an owner's yes (§10 Q5).

### 4.14 What stays hand-written

- **Layout.** Columns, grouping beyond a nested struct, the order of the
  page. The author places `<Field>`s.
- **Looks.** A project spreads `attrs()` into brocanth-ui or its own
  components.
- **Wizards.** One struct per step, each a form; the state between steps
  lives in the session or in a draft row. The builder draws each step.
- **Conditional fields** ("show the VAT number when the country is in the
  EU"). Render both; a whole-struct `rule` checks the pair on the server;
  `<details>` or a few lines of script hide one.
- **Rich widgets.** A date picker, a rich text editor, a combobox: a
  component from brocanth-ui that takes `attrs()`.
- **A GET search form.** The builder can draw it (`method(Verb::Get)`, no
  token), but a filter form is often hand-written beside `brocanth-filters`.

## 5. The admin on the same view (FB12)

The admin is dynamic: a model and its columns arrive as strings, at run
time, from `ModelDescriptor`. It cannot use a derive. What it can share is
the view.

| Today in the admin | After |
|---|---|
| `form::Widget`, `Field`, `Choice` | moved to `brocanth_forms::view`; the admin re-exports them |
| `data::FieldErrors` and `brocanth_input::FieldErrors` | one type in `brocanth-forms`, re-exported by both |
| `widget_for(&ColumnDescriptor)` | stays in the admin, returns the shared `Widget` |
| `templates/form.rsx` `FormField` | spreads `field.attrs()`; keeps its classes |
| `Form::accept`, `lock`, `reject` | `FormView`'s, with the same rules (FB5, FB10) |
| inline names `{model}-{n}-{column}` | unchanged in phase 6; §10 Q6 asks about dotted names |

The gain is one set of accessible attributes and one error contract. The
admin gets `aria-describedby`, `aria-invalid` and an error summary, which
`form.rsx` does not draw today. The risk is a regression in the screen
with the most forms. The admin's own tests do not change in that phase:
they are the proof that the behaviour did not.

## 6. Tests (FB16)

`brocanth_test::Form` already reads the action, the method, the hidden
fields and the cookies from the page. The builder adds no second client.
It adds:

- `Form::fill("address.city", "Lyon")` and `fill("lines.0.qty", "2")`: no
  change; dotted names are names.
- `TestResponse::field_errors("handle") -> Vec<String>`: finds the control
  by name, follows its `aria-describedby` to the error element, and reads
  the text. It asserts on the accessible link, not on a class name
  (CLAUDE.md: assert on behaviour).
- `TestResponse::error_summary() -> Vec<(String, String)>`: each link's
  text and its target id.

And one property every `Form` struct can run, in `brocanth_forms::testing`:

```rust
#[test]
fn a_signup_survives_a_round_trip_through_its_own_form() {
    brocanth_forms::testing::round_trip(&Signup::example());
}
```

`round_trip` renders `edit(&value)`, reads the markup back with
`Form::from_page`, submits it without a change, parses the body, and
asserts the value it gets equals the one it gave. A widget that drops a
field, a name that does not unflatten or a checkbox that cannot be
unticked fails it.

The page test the generated project gets:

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
gains the same rules when `forms` is on:

- **A form is a struct.** Derive `Entry` and `Form`. Read it with
  `ctx.form::<T>()`. Do not parse the body by hand and do not call
  `T::parse(..)?` (500).
- **Do not write an `<input>` for a field the struct has.** Use `<Field>`,
  or spread `form.<field>().attrs()` into your own markup. The accessor is
  a method, so a misspelt field does not compile.
- **Never type the token, `_method` or `enctype`.** `<Form>` writes them.
- **A refused form re-renders from the view, with 422.** Never rebuild it
  from the row.
- **A locked field is not a security check.** The write checks the mask.
- **A test submits the page's own form** (the existing rule), and checks
  that a refused form keeps the typed values.

What moves into the compiler: a field name in a template, a model form
field that is not a column or has the wrong type, a reserved name
(`_form`), a wire name with a dot. What stays a test: the round trip, the
422 page, the 403 on a locked field.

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

## 9. Risks

| Risk | What reduces it |
|---|---|
| Compile time. A second derive on every form struct, and `round_trip` tests. PLAN.md §6 calls compile time the budget. | The `Form` derive writes accessors and a table, not generic code per field. Measure a 20-field struct in phase 1 and record the number. |
| zod is a separate, unpublished repository (`docs/input.md` §7). Phase 0 changes it. | Phase 0 is small and lands in zod first, with its own tests. `--brocanth-path` resolves the sibling checkout. |
| The unflatten changes how a flat body is read. A project that posts a key with a dot today reads it differently. | No zod derive can declare such a name without `#[name]`, and phase 0 refuses a dot there. A golden test covers the old flat case. |
| A stored-upload token reused by another account. | The token holds the owner; the read compares it with the request's account and refuses with 403. The token expires before `sweep_after`. |
| The lock read as the enforcement. | §4.10, the crate doc and AGENTS.md say it. A test writes a locked column with a forged body and gets 403, and another posts through a form with no lock and gets the mask violation from the write. |
| An admin regression in phase 6. | The admin's tests do not change in that phase. `mise run standalone` runs before the merge, since the backoffice serves the admin. |
| Two rule languages stay (`brocanth-schema`, zod). | The builder reads zod only. §10 Q2 asks the owner to choose. |
| A row bomb: `lines.999999999.qty`. | The entrance caps depth and count before zod (§4.4), and answers 413. |

## 10. Questions for the owner

1. **Crate and module name.** `brocanth-forms` and `forms`, as proposed,
   or the view folded into `brocanth-input`? The proposal keeps
   `brocanth-input` about bytes and adds rsx only to the new crate.
2. **`brocanth-schema` and `Valid<T>`.** The builder reads zod only. Is
   `validation` (`brocanth-schema`) on its way out, or must forms also
   accept a `Valid<T>` struct?
3. **Where phase 0 lands.** The enum `Choice` and the dotted unflatten
   belong in zod (the proposal), or the unflatten in `brocanth-input`
   only?
4. **Model rules written twice.** Accept it, or teach
   `brocanth_model::validates` to emit zod rules for the columns a form
   names (presence and length translate; format and uniqueness do not)?
5. **jt.** Is a JSON form description (phase 8) wanted at all?
6. **Admin inline names.** Move the admin from `{model}-{n}-{column}` to
   dotted paths (a breaking change for posted names, its goldens and its
   tests), or keep Django's prefixes in the admin forever?
7. **`novalidate`.** The proposal renders the constraint attributes and
   lets the browser check them first. GOV.UK sets `novalidate` and shows
   only server messages, so the wording is one voice. Which?
8. **Forms designed at run time.** Confirm they are out (PLAN.md §12). If
   a survey module is wanted later, it stores answers as JSON against a
   form definition in a table, and it is a separate module.
9. **Default looks.** Plain markup with no classes, or brocanth-ui's
   components when the project has `rsx-tailwind`?

## 11. Phases

Each phase merges on its own and leaves `main` green. The gates for every
phase: `cargo fmt --check` on the files touched, `mise run lint` (clippy
with `-D warnings`), `cargo nextest run -p <crates touched>`, and the
doctests of those crates. A phase that changes the generator also runs
`mise run scaffold`, re-blesses the goldens it changes and reads the
diff, and runs the generated shapes it touches (the scoped run).

| # | Ships | Tests | Extra gates |
|---|---|---|---|
| 0 | zod: `#[derive(Choice)]` for a unit enum, `Node::OneOf`, `outside_set`; the dotted unflatten with its depth and count caps; the derive refuses a dot in `#[name]`. | zod: an enum reads its variants and refuses others; `lines.0.qty` reads as a list of objects; a gap closes up; a deep or huge index is refused; a JSON body is unchanged. | zod's own CI. brocanth-input's tests against the sibling checkout. |
| 1 | `brocanth-forms`: `FormView`, `FieldView::attrs`, the `Form` derive (hints, accessors, widget table), `blank`, `edit`, `refused`, `refused_after`; one `FieldErrors` (input re-exports it); plain rsx components `Form`, `Field`, `Fields`, `ErrorSummary`, `Submit`, `AutoForm`; CSRF and `_method` chrome; `testing::round_trip`. | The widget table, row by row. A refused form keeps `12a`. `attrs` links label, help and error ids. The summary links each field. `round_trip` for a struct with every widget. A misspelt accessor fails a trybuild test. | Compile time of a 20-field struct, recorded in the crate README. |
| 2 | The `forms` module: `scaffold` feature, CLI registry line, `ctx.form::<T>()` with `Submitted`, a generated signup page and its tests, `docs/modules/forms.md`, the AGENTS.md section, the llm-authoring section. | Goldens for `forms` with `rsx`. The generated page test: a good submit redirects, a refused one is 422 and keeps the values, a body with no token is 403. | `BROCANTH_BLESS=1` for the goldens; the scoped generated run of the `forms` shape (it builds and runs the page's tests). |
| 3 | Nested structs and repeated rows: `Fields`, `Rows`, `extra`, blank-row drop, `_form` add and remove, `Changed`; `TestResponse::field_errors` and `error_summary`. | Add, remove, the cap, a blank row dropped, a nested fault under its legend, through `brocanth_test::Form` only. | none |
| 4 | Model forms and policy: `#[form(model = ..)]`, the compile-time column check, `from_model`, `apply`, model `Errors` folded in, `lock` with a `FieldMask`, the 403 on a locked name. | trybuild: a field with no column, a field with the wrong type. Postgres, own schema: edit, uniqueness folded back, a locked field refused, a forged body stopped by the write's mask check. | Postgres tests with `BROCANTH_TEST_DATABASE_URL`. |
| 5 | File fields: `Upload`, `enctype`, the stored-upload token, the re-render that keeps the file, the lift path for a form page. Needs the attachments work on `main`. | Postgres and the disk store: a refused form keeps the file; the token of another account is 403; an expired token is refused; an abandoned upload is swept. A generated page uploads through its own form. | Storage conformance on the disk store; the scoped generated run of the shapes with `attachments`. |
| 6 | The admin on the shared view: `Widget`, `Field`, `Choice`, `FieldErrors` moved; `form.rsx` spreads `attrs()`; the admin gains the summary and the aria links. | The admin's tests, unchanged, pass. New: a refused admin form links each error through `aria-describedby`. | Admin goldens; `mise run standalone` before the merge (the backoffice serves the admin). |
| 7 | i18n: label and `says` keys, messages from fault codes with plurals, the default catalog keys written by the module. | A French request gets French labels and messages; a missing key fails the catalog build; plurals for 1 and 3. | Goldens for `forms` with `i18n`. |
| 8 | jt form description, if §10 Q5 says yes. | The JSON of a refused form, field by field. | Goldens for `forms` with `jt`. |

Phases 1 to 3 make the builder useful for a hand-written page. Phase 4 is
the `ModelForm`. Phase 5 waits for attachments. Phase 6 can run in
parallel with 5 and 7 once phase 1 is on `main`.
