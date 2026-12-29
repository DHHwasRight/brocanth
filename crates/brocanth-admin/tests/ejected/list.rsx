// Ejected from brocanth-admin 0.1.0 by `brocanth admin eject list`.
//
// Yours now: an upgrade of brocanth-admin does not change this file.
// After one, `brocanth admin diff` compares it with the shipped
// `list.rsx`. Utility classes that the shipped stylesheet does not
// contain have no effect: add a stylesheet of your own for those
// (`AdminConfig::stylesheet`).

use brocanth_admin::table::{FieldKind, FieldView, HeaderView, RowView, TableView};
use brocanth_admin::parts;
use brocanth_admin::view::ListCtx;

/// One model's records: `brocanth-table`'s `TableView`, in the admin's
/// classes. The search and the filters, sortable headers, rows and the
/// pager all come from the view; the chrome and the links are the admin's.
pub fn List(ctx: &ListCtx) -> Element {
    <p class={parts::crumbs()}>
        <a class={parts::action()} href={&ctx.chrome.base_path} dp-boost>{&ctx.chrome.title}</a>
        <span>/</span>
        <span>{&ctx.model.plural}</span>
    </p>
    <div class={parts::bar()}>
        <h1 class={parts::heading()}>{&ctx.model.plural}</h1>
        <span class="flex-1"></span>
        if !ctx.table.filters.is_empty() {
            // A GET form, so dp-swap does enhance this one: searching and
            // filtering are navigation, and the result is a URL you can
            // send to somebody.
            <form id={&ctx.table.filters.id} class="flex gap-1.5 flex-wrap" method="get" action={&ctx.table.filters.action}>
                for field in &ctx.table.filters.fields {
                    <FilterField field={field} table={&ctx.table} />
                }
                if let Some(q) = &ctx.table.filters.search {
                    <input
                        class={control()}
                        type="search" name={ctx.table.filters.search_name} value={q}
                        placeholder={search_placeholder(ctx)} aria-label="Search" />
                }
                for (name, value) in &ctx.table.filters.hidden {
                    <input type="hidden" name={name} value={value} />
                }
                <button class={parts::button()} type="submit">{submit_label(&ctx.table)}</button>
            </form>
        }
        for link in &ctx.links {
            <a class={parts::button()} href={&link.href} dp-boost>{&link.label}</a>
        }
        if ctx.can_create {
            <a class={parts::button_primary()} href={&ctx.create_href} dp-boost>{add_label(ctx)}</a>
        }
    </div>
    if ctx.table.columns.options.len() > 1 {
        <Columns table={&ctx.table} />
    }
    if let Some(notice) = &ctx.notice {
        <p class="mt-2 mb-5 text-sm text-ink-soft" role="status">{notice}</p>
    }
    if let Some(actions) = &ctx.table.actions {
        // The checkboxes below join this form through their `form`
        // attribute, so the table needs no form around it and the page
        // works with no script. A POST: the admin answers with a
        // confirmation, and only its second POST writes.
        <form id={&actions.id} class="flex gap-1.5 mb-4" method="post" action={&actions.action}>
            <select class={control()} name="action" aria-label="Action">
                for (value, label) in &actions.actions {
                    <option value={value}>{label}</option>
                }
            </select>
            <button class={parts::button()} type="submit">Go</button>
        </form>
    }

    if ctx.table.empty {
        <div class={parts::card()}><div class={parts::empty()}>{&ctx.table.labels.empty}</div></div>
    } else {
        <div class={parts::card()}>
            <table class={parts::table()}>
                // The table's name. The `<h1>` says the same to the eye.
                <caption class="sr-only">{&ctx.table.caption}</caption>
                <thead>
                    <tr>
                        if let Some(actions) = &ctx.table.actions {
                            // The select-all box (docs/tanstack.md T113):
                            // `hidden` with no name, so with no script it is
                            // not read out and posts nothing. dp-select, in
                            // the layout's dp-window script, shows it.
                            <th class={parts::th()} aria-label="Select">
                                <input type="checkbox" id={ctx.table.select_all_id()} form={&actions.id}
                                    aria-label={&ctx.table.labels.select_page} hidden data-table-select-all />
                            </th>
                        }
                        for header in &ctx.table.headers {
                            <Header header={header} />
                        }
                        <th class={parts::th()} aria-label="Actions"></th>
                    </tr>
                </thead>
                <tbody>
                    for row in &ctx.table.rows {
                        <Record row={row} ctx={ctx} />
                    }
                </tbody>
            </table>
        </div>
    }

    <div class="flex items-center gap-1.5 mt-4 flex-wrap text-sm">
        <span class="mr-auto text-xs text-ink-faint" role="status">{&ctx.table.summary}</span>
        if let Some(href) = &ctx.table.pager.previous {
            <a class={page_link()} href={href} rel="prev" dp-boost>Previous</a>
        }
        for link in &ctx.table.pager.pages {
            if link.current {
                <a class={page_link_current()} href={&link.href} aria-current="page" dp-boost>{link.number}</a>
            } else {
                <a class={page_link()} href={&link.href} dp-boost>{link.number}</a>
            }
        }
        if let Some(href) = &ctx.table.pager.next {
            <a class={page_link()} href={href} rel="next" dp-boost>Next</a>
        }
    </div>
}

/// One filter field: a select with a count beside each choice, or an input.
pub fn FilterField(field: &FieldView, table: &TableView) -> Element {
    match &field.kind {
        FieldKind::Choice(options) => {
            <select class={control()} id={&field.id} name={&field.name} aria-label={&field.label}>
                <option value="">{any_label(field, table)}</option>
                for (value, label) in options {
                    <option value={value} selected?={*value == field.value}>{label}</option>
                }
            </select>
        }
        FieldKind::Number => <input class={control()} type="number" step="any" id={&field.id} name={&field.name} value={&field.value} aria-label={&field.label} placeholder={&field.label} />,
        FieldKind::Text => <input class={control()} type="text" id={&field.id} name={&field.name} value={&field.value} aria-label={&field.label} placeholder={&field.label} />,
        FieldKind::Range(range) => {
            <input class={control()} type={range.input} id={&range.from.id} name={&range.from.name} value={&range.from.value} aria-label={format!("{} {}", field.label, range.from.label)} />
            <input class={control()} type={range.input} id={&range.to.id} name={&range.to.name} value={&range.to.value} aria-label={format!("{} {}", field.label, range.to.label)} />
        }
    }
}

/// The columns form (`cols=`): a GET form of checkboxes in a `<details>`,
/// the shown columns first in their order. The show button comes first, so
/// Enter presses it; a move button sends the ticked boxes and `move`. No
/// script.
pub fn Columns(table: &TableView) -> Element {
    <details class="mb-4 text-sm">
        <summary class="cursor-pointer text-ink-soft">{&table.labels.columns}</summary>
        <form id={&table.columns.id} class="mt-2" method="get" action={&table.columns.action}>
            <fieldset class="flex flex-wrap items-center gap-x-4 gap-y-2">
                <legend class="sr-only">{&table.labels.columns}</legend>
                <button class={parts::button()} type="submit">{&table.labels.show}</button>
                for option in &table.columns.options {
                    <span class="inline-flex items-center gap-1">
                        <input type="checkbox" id={&option.id} name={table.columns.name} value={&option.value} checked?={option.checked} />
                        <label for={&option.id}>{&option.label}</label>
                        if let Some(up) = &option.up {
                            <button class={move_button()} type="submit" name={table.columns.move_name} value={&up.value} aria-label={&up.label}><span aria-hidden="true">↑</span></button>
                        }
                        if let Some(down) = &option.down {
                            <button class={move_button()} type="submit" name={table.columns.move_name} value={&down.value} aria-label={&down.label}><span aria-hidden="true">↓</span></button>
                        }
                    </span>
                }
                for (name, value) in &table.columns.hidden {
                    <input type="hidden" name={name} value={value} />
                }
            </fieldset>
        </form>
    </details>
}

/// One column header, a sort link when the column may be sorted on.
/// `aria-sort` on the sorted one only.
pub fn Header(header: &HeaderView) -> Element {
    if let Some(sort) = header.aria_sort {
        <th class={parts::th()} aria-sort={sort}>
            <HeaderLabel header={header} />
        </th>
    } else {
        <th class={parts::th()}>
            <HeaderLabel header={header} />
        </th>
    }
}

/// A header's text: a sort link, or the label.
pub fn HeaderLabel(header: &HeaderView) -> Element {
    if let Some(href) = &header.sort_href {
        <a class="text-ink-faint no-underline hover:text-ink" href={href} dp-boost>
            {&header.label}{sort_mark(header)}
        </a>
    } else {
        <span>{&header.label}</span>
    }
}

/// One row, with an id from its key so a morph matches it after a sort. A
/// foreign-key cell carries the target's label and links to it. With
/// actions, a checkbox that belongs to the action form.
pub fn Record(row: &RowView, ctx: &ListCtx) -> Element {
    <tr id={&row.id} class="hover:bg-stage/60">
        if ctx.table.actions.is_some() {
            <td class={parts::td()}>
                <input type="checkbox" name="pk" value={&row.key} form={ctx.table.actions_form()}
                    aria-label={&row.select_label} />
            </td>
        }
        for cell in &row.cells {
            <td class={parts::td()}>
                if let Some(href) = &cell.href {
                    <a class={parts::action()} href={href} dp-boost>{&cell.text}</a>
                } else {
                    <span>{&cell.text}</span>
                }
            </td>
        }
        <td class="text-right px-3.5 py-2.5 border-b border-line align-top whitespace-nowrap">
            if let Some(record) = ctx.record(row) {
                <a class={parts::action()} href={&record.href} dp-boost>View</a>
                if let Some(href) = &record.edit_href {
                    <span class="text-ink-faint"> · </span>
                    <a class={parts::action()} href={href} dp-boost>Edit</a>
                }
                if let Some(href) = &record.delete_href {
                    <span class="text-ink-faint"> · </span>
                    <a class={parts::action()} href={href} dp-boost>Delete</a>
                }
            }
        </td>
    </tr>
}

// Branching that produces a value lives in plain functions: inside a template
// body `if` opens a markup conditional, so `let x = if …` never binds.

/// A select's and an input's classes.
fn control() -> &'static str {
    "w-56 rounded-control border border-line bg-white px-2.5 py-1.5 text-sm text-ink focus:outline-none focus:border-accent focus:ring-2 focus:ring-accent/20"
}

/// The arrow beside a sorted header's label, for the eye. A screen reader
/// reads `aria-sort`.
fn sort_mark(header: &HeaderView) -> &'static str {
    match header.aria_sort {
        Some("ascending") => " \u{2191}",
        Some("descending") => " \u{2193}",
        _ => "",
    }
}

/// The first choice of a filter: no filter. It names the column, because
/// the select has no visible label.
fn any_label(field: &FieldView, table: &TableView) -> String {
    format!("{}: {}", field.label, table.labels.any.to_lowercase())
}

/// The form's button: "Search" with a search box alone, "Apply" once it
/// has a filter.
fn submit_label(table: &TableView) -> &'static str {
    if table.filters.fields.is_empty() {
        "Search"
    } else {
        "Apply"
    }
}

/// A move button of the columns form: a small arrow.
fn move_button() -> &'static str {
    "rounded-control border border-line bg-white px-1.5 text-xs text-ink-soft hover:bg-stage"
}

fn page_link() -> &'static str {
    "rounded-control border border-line bg-white px-2.5 py-1 text-ink no-underline hover:bg-stage"
}

fn page_link_current() -> &'static str {
    "rounded-control border border-accent bg-accent px-2.5 py-1 text-white no-underline"
}

fn search_placeholder(ctx: &ListCtx) -> String {
    format!("Search {}", ctx.model.plural.to_lowercase())
}

fn add_label(ctx: &ListCtx) -> String {
    format!("Add {}", ctx.model.name.to_lowercase())
}
