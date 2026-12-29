// The shipped table components: plain semantic markup, no class, and
// `data-` hooks a stylesheet can select (T27). Each draws one part of a
// `TableView`; `DataTable` draws them all. Every value is escaped on the
// way out, but a cell's markup, which its own template escaped.
//
// No script: the forms are plain GET forms and the sort and page links are
// real links. `dp-boost` on them is inert without dp-swap, and with it
// swaps the page in place.

use crate::view::{CellView, FieldKind, HeaderView, TableView};

/// The whole table: the filter form, the columns menu, the actions form,
/// the grid and the pager.
pub fn DataTable(table: &TableView) -> Element {
    <div id={&table.id} data-table={&table.id}>
        <TableFilters table={table} />
        <TableColumns table={table} />
        <TableActions table={table} />
        <TableGrid table={table} />
        <TablePager table={table} />
    </div>
}

/// A GET form: a field per filterable column, `q` when the table has a
/// search, and the rest of the state in hidden fields. Its button stays:
/// a live filter is an addition, not the only way.
///
/// With dp-swap, the form is live (T59–T61): 250 ms after the user stops
/// typing or changes a field, it asks for its own URL, morphs the whole
/// table (`#<id>`, so the sort links, the columns form and the actions
/// form's filter query follow) and pushes that URL. The morph keeps the
/// focused field, its caret and what the user typed. Without the table's
/// wrapper on the page, or without dp-swap, it is the plain form.
pub fn TableFilters(table: &TableView) -> Element {
    if !table.filters.is_empty() {
        <form
            id={&table.filters.id}
            method="get"
            action={&table.filters.action}
            data-table-filters
            dp-get={&table.filters.action}
            dp-trigger="input changed delay:250ms"
            dp-target={region(table)}
            dp-select={region_children(table)}
            dp-swap="morph"
            dp-push-url="true"
        >
            <fieldset>
                <legend>{&table.labels.filters}</legend>
                if let Some(q) = &table.filters.search {
                    <label for={search_id(table)}>{&table.labels.search}</label>
                    <input type="search" id={search_id(table)} name={table.filters.search_name} value={q} />
                }
                for field in &table.filters.fields {
                    match &field.kind {
                        FieldKind::Range(range) => {
                            <fieldset id={&field.id} data-table-range>
                                <legend>{&field.label}</legend>
                                <label for={&range.from.id}>{&range.from.label}</label>
                                <input type={range.input} id={&range.from.id} name={&range.from.name} value={&range.from.value} />
                                <label for={&range.to.id}>{&range.to.label}</label>
                                <input type={range.input} id={&range.to.id} name={&range.to.name} value={&range.to.value} />
                            </fieldset>
                        }
                        FieldKind::Text => {
                            <label for={&field.id}>{&field.label}</label>
                            <input type="text" id={&field.id} name={&field.name} value={&field.value} />
                        }
                        FieldKind::Number => {
                            <label for={&field.id}>{&field.label}</label>
                            <input type="number" id={&field.id} name={&field.name} value={&field.value} />
                        }
                        FieldKind::Choice(options) => {
                            <label for={&field.id}>{&field.label}</label>
                            <select id={&field.id} name={&field.name}>
                                <option value="">{&table.labels.any}</option>
                                for (value, label) in options {
                                    <option value={value} selected?={*value == field.value}>{label}</option>
                                }
                            </select>
                        }
                    }
                }
                for (name, value) in &table.filters.hidden {
                    <input type="hidden" name={name} value={value} />
                }
                <button type="submit">{&table.labels.apply}</button>
            </fieldset>
        </form>
    }
}

/// A `<details>` with a GET form of column checkboxes, shown ones first.
/// Each shown column has a "move up" and a "move down" submit button where
/// it can move: the form sends the boxes and `move=up:<id>`, so the order
/// changes with no script. An arrow is the button's text, hidden from a
/// screen reader, which reads the label: `Move “Status” up`. The show
/// button comes first, so it is the form's default button: Enter presses
/// it, not a move.
pub fn TableColumns(table: &TableView) -> Element {
    <details data-table-columns>
        <summary>{&table.labels.columns}</summary>
        <form id={&table.columns.id} method="get" action={&table.columns.action}>
            <fieldset>
                <legend>{&table.labels.columns}</legend>
                <button type="submit">{&table.labels.show}</button>
                for option in &table.columns.options {
                    <input type="checkbox" id={&option.id} name={table.columns.name} value={&option.value} checked?={option.checked} />
                    <label for={&option.id}>{&option.label}</label>
                    if let Some(up) = &option.up {
                        <button type="submit" name={table.columns.move_name} value={&up.value} aria-label={&up.label} data-table-move="up"><span aria-hidden="true">↑</span></button>
                    }
                    if let Some(down) = &option.down {
                        <button type="submit" name={table.columns.move_name} value={&down.value} aria-label={&down.label} data-table-move="down"><span aria-hidden="true">↓</span></button>
                    }
                }
                for (name, value) in &table.columns.hidden {
                    <input type="hidden" name={name} value={value} />
                }
            </fieldset>
        </form>
    </details>
}

/// The actions form, when the table declares an action. The rows'
/// checkboxes join it through `form=`; the second button posts
/// `scope=matching` with the filters, and the write reads them again (T9).
pub fn TableActions(table: &TableView) -> Element {
    if let Some(actions) = &table.actions {
        <form id={&actions.id} method="post" action={&actions.action} data-table-actions>
            <label for={action_id(table)}>{&table.labels.action}</label>
            <select id={action_id(table)} name="action">
                for (value, label) in &actions.actions {
                    <option value={value}>{label}</option>
                }
            </select>
            <input type="hidden" name="query" value={&actions.query} />
            for (name, value) in &actions.hidden {
                <input type="hidden" name={name} value={value} />
            }
            <button type="submit">{&table.labels.apply_selected}</button>
            <button type="submit" name="scope" value="matching">{&actions.matching_label}</button>
        </form>
    }
}

/// The `<table>`: a caption, a header per visible column with `scope` and,
/// on the sorted one only, `aria-sort`, and a row per record with an `id`
/// from its key (T22). An empty list says so instead.
///
/// With actions, the header row starts with a select-all box (T113): it is
/// `hidden`, so with no script it is not there, and "every matching row"
/// is the way to pick more than one row at a time. dp-window's script shows
/// it and keeps it in step with the row boxes: it ticks or clears every row
/// box on the page, and it is mixed when only some are ticked. It has no
/// `name`, so it posts nothing.
pub fn TableGrid(table: &TableView) -> Element {
    if table.empty {
        <p data-table-empty>{&table.labels.empty}</p>
    } else {
        <table data-table-grid { ...table.grid_attrs() }>
            <caption>{&table.caption}</caption>
            <thead>
                <tr { ...table.header_attrs() }>
                    if let Some(actions) = &table.actions {
                        <td>
                            <input type="checkbox" id={table.select_all_id()} form={&actions.id} aria-label={&table.labels.select_page} hidden data-table-select-all />
                        </td>
                    }
                    for header in &table.headers {
                        if let Some(sort) = header.aria_sort {
                            <th scope="col" aria-sort={sort} data-align={header.align} { ...header.layout() }>
                                <HeaderLabel header={header} />
                            </th>
                        } else {
                            <th scope="col" data-align={header.align} { ...header.layout() }>
                                <HeaderLabel header={header} />
                            </th>
                        }
                    }
                </tr>
            </thead>
            <tbody id={table.rows_id()}>
                for row in &table.rows {
                    <tr { ...row.attrs() }>
                        if let Some(actions) = &table.actions {
                            <td>
                                <input type="checkbox" name="key" value={&row.key} form={&actions.id} aria-label={&row.select_label} />
                            </td>
                        }
                        for cell in &row.cells {
                            <td { ...cell.attrs() }>
                                if let Some(href) = &cell.href {
                                    <a href={href}><Cell cell={cell} /></a>
                                } else {
                                    <Cell cell={cell} />
                                }
                            </td>
                        }
                    </tr>
                }
                <TableMore table={table} />
            </tbody>
        </table>
    }
}

/// The last row of a "load more" table, inside its `<tbody>`: the range
/// this page shows and, when there is a next page, a "Next" link. With
/// dp-swap the row fetches that page when it scrolls into view and puts
/// its rows, and its own last row, in its place (T19). Nothing on another
/// table.
pub fn TableMore(table: &TableView) -> Element {
    if let Some(more) = &table.more {
        <tr id={&more.id} data-table-more { ...more.attrs() }>
            <td colspan={more.colspan}>
                <span>{&more.range}</span>
                if let Some(next) = &more.next {
                    <a href={next} rel="next">{&table.labels.next}</a>
                }
            </td>
        </tr>
    }
}

/// The summary line, a `role="status"` a screen reader announces after a
/// swap, and the page links when there is more than one page. On a "load
/// more" table, whose last row holds the range and the next link, only the
/// link to the previous page, when the page was read from a cursor.
pub fn TablePager(table: &TableView) -> Element {
    if let Some(more) = &table.more {
        if let Some(href) = &more.previous {
            <nav aria-label={&table.labels.pages} data-table-pager>
                <a href={href} rel="prev">{&table.labels.previous}</a>
            </nav>
        }
    } else {
        <TableSummary table={table} />
        <TablePages table={table} />
    }
}

/// The summary line, `role="status"`.
fn TableSummary(table: &TableView) -> Element {
    <p role="status" data-table-summary>{&table.summary}</p>
}

/// The numbered page links, when there is more than one page.
fn TablePages(table: &TableView) -> Element {
    if table.pager.is_needed() {
        <nav aria-label={&table.labels.pages} data-table-pager>
            if let Some(href) = &table.pager.previous {
                <a href={href} rel="prev" dp-boost>{&table.labels.previous}</a>
            }
            for link in &table.pager.pages {
                if link.current {
                    <a href={&link.href} aria-current="page" dp-boost>{link.number}</a>
                } else {
                    <a href={&link.href} dp-boost>{link.number}</a>
                }
            }
            if let Some(href) = &table.pager.next {
                <a href={href} rel="next" dp-boost>{&table.labels.next}</a>
            }
        </nav>
    }
}

/// A header's text: a sort link that names the column, with the arrow
/// hidden from a screen reader, or the label alone.
pub fn HeaderLabel(header: &HeaderView) -> Element {
    if let Some(href) = &header.sort_href {
        <a href={href} dp-boost>{&header.label}<span aria-hidden="true">{header.arrow()}</span></a>
    } else {
        <span>{&header.label}</span>
    }
}

/// A cell's content: its text, or the markup its template rendered.
pub fn Cell(cell: &CellView) -> Element {
    if let Some(markup) = &cell.markup {
        {! markup}
    } else {
        {&cell.text}
    }
}

/// The table's wrapper, which the live filter form swaps.
fn region(table: &TableView) -> String {
    format!("#{}", css_id(&table.id))
}

/// What the live filter form takes from the page it gets: the wrapper's
/// children, as `dp::Region` selects them (T38).
fn region_children(table: &TableView) -> String {
    format!("#{} > *", css_id(&table.id))
}

/// The id in a CSS selector. A table id is lower-case letters, digits,
/// `_` and `-` (`Table::new`), so only a leading digit, or a `-` before
/// one, needs an escape: `2024` is `\32 024`.
fn css_id(id: &str) -> String {
    let mut out = String::with_capacity(id.len() + 4);
    for (i, c) in id.chars().enumerate() {
        let lead = i == 0 || (i == 1 && id.starts_with('-'));
        if lead && c.is_ascii_digit() {
            out.push_str(&format!("\\{:x} ", u32::from(c)));
        } else {
            out.push(c);
        }
    }
    out
}

fn search_id(table: &TableView) -> String {
    format!("{}-q", table.id)
}

fn action_id(table: &TableView) -> String {
    format!("{}-action", table.id)
}
