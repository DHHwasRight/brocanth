// Ejected from brocanth-admin 0.1.0 by `brocanth admin eject form`.
//
// Yours now: an upgrade of brocanth-admin does not change this file.
// After one, `brocanth admin diff` compares it with the shipped
// `form.rsx`. Utility classes that the shipped stylesheet does not
// contain have no effect: add a stylesheet of your own for those
// (`AdminConfig::stylesheet`).

use brocanth_admin::form::{Control, Field, FieldView, Widget};
use brocanth_admin::forms::View;
use brocanth_admin::parts;
use brocanth_admin::view::{FormCtx, InlineRow, InlineSet};

/// The create and the edit screen, which are the same screen.
///
/// Every input is filled from `field.value`, which holds what was submitted
/// after a rejected write — never a value read back from the database. That is
/// the whole reason this screen takes a built `Form` rather than a row.
///
/// The screen draws through the shared form view (docs/form-builder.md §5):
/// each control spreads its `FieldView::attrs()`, so a refused field carries
/// `aria-invalid` and an `aria-describedby` to its help and its messages,
/// and the error summary at the top links each message to its field.
pub fn FormPage(ctx: &FormCtx) -> Element {
    <FormScreen ctx={ctx} view={&ctx.view()} />
}

/// The screen, with its shared view built once.
pub fn FormScreen(ctx: &FormCtx, view: &View) -> Element {
    <p class={parts::crumbs()}>
        <a class={parts::action()} href={&ctx.chrome.base_path} dp-boost>{&ctx.chrome.title}</a>
        <span>/</span>
        <a class={parts::action()} href={&ctx.model.href} dp-boost>{&ctx.model.plural}</a>
        <span>/</span>
        <span>{action_word(ctx)}</span>
    </p>
    <h1 class={parts::heading()}>{heading(ctx)}</h1>

    <Summary view={view} />

    // No `dp-` anything on this form. dp-swap enhances navigation and
    // leaves mutating verbs to the server, so this posts and reloads.
    // `novalidate` (FB25): the server's messages are the one voice; the
    // constraint attributes stay as hints.
    <form class="mt-5" { ...view.form_attrs() }>
        for (name, value) in view.chrome() {
            <input type="hidden" name={name} value={value} />
        }
        for field in &ctx.form.fields {
            <FormField field={field} />
        }
        for set in &ctx.inlines {
            <Inline set={set} />
        }
        <div class="flex items-center gap-2 mt-6">
            <button class={parts::button_primary()} type="submit">{&ctx.submit_label}</button>
            <a class={parts::button()} href={&ctx.cancel_href} dp-boost>Cancel</a>
        </div>
    </form>
}

/// The error summary (the GOV.UK pattern): a heading and one line per
/// message, each linking to its field. The only `role="alert"` on the page,
/// so a screen reader announces a refused form once. `tabindex="-1"` so
/// dp-mutate can focus it after a swap (M14), `autofocus` so a refused page
/// that loads whole lands on it. Nothing on a form with no message.
pub fn Summary(view: &View) -> Element {
    if view.has_errors() {
        <div class="mt-4 max-w-2xl rounded-control border border-danger/30 bg-danger/5 px-3.5 py-2.5 text-sm text-danger" data-error-summary role="alert" tabindex="-1" aria-labelledby={view.summary_title_id()} autofocus>
            <h2 class="font-medium" id={view.summary_title_id()}>{&view.summary_title}</h2>
            <ul class="mt-1">
                for item in view.summary() {
                    <li>
                        if let Some(href) = &item.href {
                            <a class="text-danger hover:underline" href={href}>{&item.text}</a>
                        } else {
                            {&item.text}
                        }
                    </li>
                }
            </ul>
        </div>
    }
}

/// One labelled input, with its help and its errors under it.
pub fn FormField(field: &Field) -> Element {
    <FieldBox field={field} view={&field.view()} />
}

/// One field of the parent's form, drawn from its shared view.
pub fn FieldBox(field: &Field, view: &FieldView) -> Element {
    <div class="mb-4 max-w-2xl" data-field={&view.name}>
        if view.control() != Control::Hidden {
            <label class="block mb-1 text-sm font-medium text-ink" for={&view.id}>
                {&view.label}
                if view.required {
                    <span class="text-danger" aria-hidden="true"> *</span>
                }
            </label>
        }
        match view.control() {
            Control::Textarea => {
                if field.widget == Widget::Json {
                    <textarea class={json_class(field)} { ...view.attrs() } rows="6" spellcheck="false">{"\n"}{view.value()}</textarea>
                } else {
                    <textarea class={control_class(field)} { ...view.attrs() } rows="6">{"\n"}{view.value()}</textarea>
                }
            }
            Control::Checkbox => {
                <input class="size-4 rounded border-line text-accent accent-[var(--color-accent)]" { ...view.attrs() } />
            }
            Control::Select => {
                <select class={control_class(field)} { ...view.attrs() }>
                    for option in view.options() {
                        <option { ...option.attrs() }>{option_label(&option.label)}</option>
                    }
                </select>
            }
            Control::Output => {
                <output class="block rounded-control border border-line bg-stage px-2.5 py-2 text-sm text-ink-soft" { ...view.attrs() }>{readonly_text(view)}</output>
            }
            Control::Hidden => {
                <input { ...view.attrs() } />
            }
            Control::Input => {
                <input class={control_class(field)} { ...view.attrs() } />
            }
            Control::Group | Control::Withheld | Control::Nested | Control::Rows => {}
        }
        if let Some(help) = &view.help {
            <p class="mt-1 text-xs text-ink-faint" id={view.help_id()} data-field-help>{help}</p>
        }
        <Messages view={view} />
    </div>
}

/// A field's messages: `{id}-error`, the element its `aria-describedby`
/// names. No `role`: the summary announces them.
pub fn Messages(view: &FieldView) -> Element {
    if view.is_invalid() {
        <div class="mt-1 text-xs text-danger" id={view.error_id()} data-field-error>
            for message in &view.errors {
                <p>{message}</p>
            }
        </div>
    }
}

/// One inline: a child model's rows, a table inside the parent's form.
///
/// Each input posts `{model}-{n}-{column}`; an existing child posts its key
/// in `{model}-{n}-pk`, so the server knows which child a row changes. The
/// blank rows at the end add children. No script: a form with more blank
/// rows is a reload away.
pub fn Inline(set: &InlineSet) -> Element {
    <fieldset class="mt-6 mb-4" data-inline={&set.model.key}>
        <legend class="block mb-2 text-sm font-medium text-ink">{&set.model.plural}</legend>
        <div class={parts::card()}>
            <table class={parts::table()}>
                <thead>
                    <tr>
                        <th class={parts::th()}>{&set.model.name}</th>
                        for label in &set.columns {
                            <th class={parts::th()}>{label}</th>
                        }
                        <th class={parts::th()}>Delete</th>
                    </tr>
                </thead>
                <tbody>
                    for row in &set.rows {
                        <InlineLine row={row} />
                    }
                </tbody>
            </table>
        </div>
        if set.more {
            <p class="mt-1 text-xs text-ink-faint">{more_line(set)}</p>
        }
    </fieldset>
}

/// One child row: its name, an input per field, and its delete box.
pub fn InlineLine(row: &InlineRow) -> Element {
    <tr>
        <td class={parts::td()}>
            if let Some(href) = &row.href {
                <a class={parts::action()} href={href} dp-boost>{&row.label}</a>
            } else {
                <span class={parts::muted()}>New</span>
            }
            if row.posts_key() {
                <input type="hidden" name={row.name("pk")} value={row.key.as_deref().unwrap_or_default()} />
            }
            for message in &row.form.errors {
                <p class="mt-1 text-xs text-danger">{message}</p>
            }
        </td>
        for field in &row.form.fields {
            <td class={parts::td()}>
                <InlineInput row={row} field={field} />
            </td>
        }
        <td class={parts::td()}>
            if row.can_delete {
                <input class="size-4" type="checkbox" name={row.name("delete")} value="on" checked?={row.delete} aria-label={delete_label(row)} />
            }
        </td>
    </tr>
}

/// One field of a child row, with its messages under it.
pub fn InlineInput(row: &InlineRow, field: &Field) -> Element {
    <InlineControl field={field} view={&row.view(field)} />
}

/// One field of a child row, drawn from its shared view: posted as
/// `{model}-{n}-{column}`, and never `required` (FB24). The column header
/// is its visible label, so the control carries an `aria-label`. A select
/// always offers the empty choice: a blank row for a new child must post
/// nothing, or it would add one.
pub fn InlineControl(field: &Field, view: &FieldView) -> Element {
    match view.control() {
        Control::Textarea => {
            if field.widget == Widget::Json {
                <textarea class={json_class(field)} { ...view.attrs() } aria-label={&view.label} rows="2" spellcheck="false">{"\n"}{view.value()}</textarea>
            } else {
                <textarea class={control_class(field)} { ...view.attrs() } aria-label={&view.label} rows="2">{"\n"}{view.value()}</textarea>
            }
        }
        Control::Checkbox => {
            <input class="size-4" { ...view.attrs() } aria-label={&view.label} />
        }
        Control::Select => {
            <select class={control_class(field)} { ...view.attrs() } aria-label={&view.label}>
                for option in view.options() {
                    <option { ...option.attrs() }>{option_label(&option.label)}</option>
                }
            </select>
        }
        Control::Output => {
            <output class="text-sm text-ink-soft" { ...view.attrs() } aria-label={&view.label}>{readonly_text(view)}</output>
        }
        Control::Input => {
            <input class={control_class(field)} { ...view.attrs() } aria-label={&view.label} />
        }
        Control::Hidden | Control::Group | Control::Withheld | Control::Nested | Control::Rows => {}
    }
    <Messages view={view} />
}

fn more_line(set: &InlineSet) -> String {
    format!(
        "More {} exist than this form shows. Change the others on their own screens.",
        set.model.plural.to_lowercase()
    )
}

fn delete_label(row: &InlineRow) -> String {
    format!("Delete {}", row.label)
}

fn control_class(field: &Field) -> &'static str {
    if field.has_errors() {
        parts::control_error()
    } else {
        parts::control()
    }
}

/// The same control, in the typeface JSON has to be read in.
fn json_class(field: &Field) -> &'static str {
    if field.has_errors() {
        "w-full rounded-control border border-danger bg-white px-2.5 py-2 font-mono text-xs \
         text-ink focus:outline-none focus:ring-2 focus:ring-danger/20"
    } else {
        "w-full rounded-control border border-line bg-white px-2.5 py-2 font-mono text-xs \
         text-ink focus:outline-none focus:border-accent focus:ring-2 focus:ring-accent/20"
    }
}

/// The empty option reads as a dash, not as nothing.
fn option_label(label: &str) -> &str {
    if label.is_empty() {
        "—"
    } else {
        label
    }
}

fn readonly_text(view: &FieldView) -> String {
    match view.shown() {
        text if text.is_empty() => "—".to_string(),
        text => text,
    }
}

fn action_word(ctx: &FormCtx) -> &'static str {
    if ctx.is_new {
        "Add"
    } else {
        "Edit"
    }
}

fn heading(ctx: &FormCtx) -> String {
    if ctx.is_new {
        format!("Add {}", ctx.model.name.to_lowercase())
    } else {
        format!("Edit {}", ctx.model.name.to_lowercase())
    }
}
