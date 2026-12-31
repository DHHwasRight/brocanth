# brocanth-forms

Typed forms: one struct gives the parse, the rules, the markup, the 422
re-render and the test. The design is `docs/form-builder.md`; this crate is
its phases 1, 2 and 4 (flat structs).

```rust
use brocanth_forms::Form;
use zod::{Choice, Entry};

#[derive(Choice, Clone, Copy, PartialEq, Debug)]
pub enum Plan { Free, Pro }

#[derive(Entry, Form)]
#[form(submit = "Create the account")]
pub struct Signup {
    #[text(min = 3, max = 16, slug)]
    #[label("Handle")]
    #[form(help = "Shown on your profile", autocomplete = "username")]
    pub handle: String,
    #[int(min = 13, max = 130)]
    pub age: i64,
    pub plan: Plan,
    pub newsletter: bool,
}

match brocanth_forms::read::<Signup>(input) {
    Ok(signup) => { /* write, then 303 */ }
    Err(form) => { /* draw `form` again, with 422 */ }
}
```

```rust
// src/pages/signup.rsx
use brocanth_forms::views::{ErrorSummary, Field, Form, Submit};

pub fn SignupPage(form: &FormView<Signup>) -> Element {
    <Form form={form}>
        <ErrorSummary form={form} />
        <Field field={form.handle()} />
        <Field field={form.age()} />
        <Submit form={form} />
    </Form>
}
```

## What is here

- `#[derive(Form)]`: presentation hints (`widget`, `help`, `placeholder`,
  `autocomplete`, `accept`, `hidden`, `secret`, `readonly`, `submit`) and
  one accessor per field. The rules, labels and messages are zod's.
- `Signup::blank()`, `Signup::edit(&value)`, `Signup::refused(&input,
  &faults)`, `Signup::refused_after(&raw_input, errors)`, and `read`.
- `View`, `FieldView::attrs()`, `FieldView::options()`: the form as plain
  values. A component library spreads the attributes. The admin builds
  the same `View` from its runtime descriptor (phase 6, feature `view`).
- `views` (feature `rsx`, default): `AutoForm`, `Form`, `ErrorSummary`,
  `Fields`, `Field`, `Submit`. No class; `data-` hooks
  (`data-form`, `data-field`, `data-field-help`, `data-field-error`,
  `data-error-summary`, `data-option`).
- `testing::round_trip` (feature `testing`).
- `FieldErrors`, re-exported from `brocanth-input`.
- `Chrome`, `blank_in`, `edit_in`, `read_in`, `refused_after_in`: a form
  with the request's chrome (the CSRF field). A generated `Ctx`
  implements `Chrome`.
- `message::message`: the one place a fault becomes words. English from
  the fault's code and limit; a field's `#[says]` replaces every message;
  never the value, never the number zod found.
- `Lock`, `FormView::lock`, `read_locked`, `read_locked_in`: the fields a
  policy's write mask refuses (`Lock::new(&mask, &current)`), drawn as an
  `<output>` with no name, read from the current value and refused with
  the input kept when a body names one. With `.readable(&mask)`, a field
  the subject may not read is not drawn at all. Not the enforcement: the
  write checks the mask (FB32, FB46 to FB48).
- `model` (feature, off): `#[form(model = post::Entity)]` writes
  `from_model` and `apply`, which sets the form's columns and no other;
  `model::pairs(&errors)` folds a model's `Errors` back through
  `refused_after`. `tests/model.rs` is the worked example, on Postgres.
- `scaffold` (feature, off): the `forms` module of `brocanth create`. It
  writes `ctx.form::<T>()`, `ctx.form_locked::<T>(&lock)`, `Submitted`,
  the `Chrome` impl, the example pages `/forms/signup`, `/forms/profile`
  and `/forms/order` with their tests, and the AGENTS.md section
  (`docs/modules/forms.md`).
- Nested structs (`#[nested]`) and rows (`#[form(rows, extra, row)]` on a
  `Vec` of structs), phase 3: dotted names read by
  `brocanth_input::Entrance::form_input`, `Submitted::Changed` for the add
  and remove buttons, a blank row dropped, an edit row kept, and
  `Fieldset`, `Row`, `AddRow` for a page that lays them out
  (`docs/form-builder.md` §14). `tests/rows.rs` covers them.

The default features are `runtime` and `rsx`. `view` alone gives `View`,
`FieldView` and their attributes with no zod and no derive; with `rsx`,
the components too. The admin takes `view` alone. The CLI takes `scaffold`
alone, with `default-features = false`.

With the `i18n` module, a form's labels and messages follow the request's
locale (phase 7, `docs/form-builder.md` §16).

Not yet: choices from rows, files that survive a 422 (phase 5).

## Markup decisions

- `<form novalidate>` always. The constraint attributes (`required`,
  `minlength`, `maxlength`) stay as hints for assistive technology; the
  server's messages are the one voice.
- Only the error summary has `role="alert"`. It also has `tabindex="-1"`,
  so dp-mutate can focus `[data-error-summary]` after a refused `dp-post`
  swap, and `autofocus`, so a refused page that loads whole puts the focus
  there with no script. It is drawn only on a refused form.
- Numbers are `type="text"` with `inputmode`: a number input clears text it
  cannot parse, and a refused `12a` must come back as `12a`.
- A date is `type="date"` while its text is `YYYY-MM-DD` or empty, and
  `type="text"` otherwise, for the same reason.
- A password is never drawn again, in an edit form or a refused one.
- A name that starts with `_` is the form's chrome (`_method`, `_form`, the
  CSRF token). The derive refuses such a field, and `read` removes such
  keys before zod reads the body.

## Compile time

PLAN.md §6 calls compile time the budget. Measured 2026-12-30 on the
example crates `examples/twenty.rs` (a 20-field struct with `Entry` and
`Form`) and `examples/twenty_entry_only.rs` (the same struct with `Entry`
alone): a rebuild after `touch`, debug, warm, three runs each, on a
laptop with a 1-minute load near 11.

| Example | Rebuild, compile and link |
|---|---|
| `twenty` (`Entry` + `Form`) | 0.51 to 0.55 s |
| `twenty_entry_only` (`Entry`) | 0.44 to 0.54 s |

The `Form` derive adds about 0.05 s to a 20-field struct: it writes a
table of hints and one accessor per field, and no generic code per field.
To measure again: `touch crates/brocanth-forms/examples/twenty.rs && time
cargo build -p brocanth-forms --example twenty`.
