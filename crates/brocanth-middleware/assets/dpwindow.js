// dp-window: a long table that keeps a few windows of rows in the DOM.
// The file's second block, dp-select, is the select-all box of a table's
// header; it is at the end, with its own rules.
//
// The server draws one page of a table declared with `Window`
// (`brocanth-table`), and marks the `<table>`:
//
//   <table data-table-window aria-rowcount="100001" data-window-rows="50"
//          data-window-height="36" data-window-reachable="50000"
//          data-window-href="/events?sort=-id">
//     <thead><tr aria-rowindex="1">..</tr></thead>
//     <tbody id="events-rows"><tr aria-rowindex="2">..</tr>..</tbody>
//
// The rules:
//
// - A window is a page: `data-window-rows` rows, fetched from
//   `data-window-href` with `page` set, the pager's own link. The rows are
//   `#<tbody id> > tr[aria-rowindex]` of that page; `aria-rowindex` says
//   where each one sits (the header row is 1).
// - Every row is `data-window-height` pixels high. A spacer row stands for
//   each run of rows not in the DOM, so the table is as tall as
//   `data-window-reachable` rows and the scrollbar means the whole list.
// - On scroll and on resize, the windows that cover the visible rows are
//   fetched, at most once at a time each. Past `data-window-reachable`
//   nothing is fetched: the server refuses a page that deep.
// - At most `config.keep` windows stay (3 by default, at least the ones in
//   view); the one farthest from the view goes first, and its height goes
//   back into a spacer. A window that holds the focused element stays.
// - The script sets `table-layout: fixed` and `border-spacing: 0` on the
//   table, the height on each row, and cuts a cell that would wrap with an
//   ellipsis. The server puts each cell's full text in its `title`.
// - A table that a swap brings in is picked up on `dp:afterSwap`. A
//   generated project serves this script in `public/dpswap.min.js`, after
//   dp-query, so a page reached by a `dp-boost` click, whose `<script>`s
//   do not run, has it (`docs/tanstack.md` §23).
// - A page with no such table costs nothing: a scroll or a resize
//   schedules no work.
//
// Without this script the table is one page and its pager: every row is
// still reachable, by page.
(() => {
  "use strict";
  const g = globalThis;
  const doc = g.document;
  if (!doc || g.dpwindow) return;

  const config = {
    // How many windows stay in the DOM, besides the focused one.
    keep: 3,
    // What a window fetch calls.
    fetch: (...args) => g.fetch(...args),
  };
  const SELECTOR = "table[data-table-window]";
  const tables = new Map();
  let scheduled = false;

  const number = (el, name) => Math.max(0, Number(el.getAttribute(name)) || 0);

  function track(root = doc) {
    const found = root.matches?.(SELECTOR) ? [root] : [];
    found.push(...root.querySelectorAll(SELECTOR));
    for (const table of found) {
      if (!tables.has(table)) start(table);
    }
    schedule();
  }

  function start(table) {
    const body = table.tBodies[0];
    if (!body || !body.id) return;
    const head = table.tHead?.rows[0];
    const s = {
      table,
      body,
      rows: Math.max(1, number(table, "data-window-rows")),
      height: Math.max(1, number(table, "data-window-height")),
      count: number(table, "data-window-reachable"),
      href: table.getAttribute("data-window-href") ?? "",
      columns: head ? Array.from(head.cells).reduce((n, c) => n + (c.colSpan || 1), 0) : 1,
      windows: new Map(),
      pending: new Set(),
    };
    table.style.tableLayout = "fixed";
    table.style.borderSpacing = "0";
    // The script keeps each row where its index says. The browser's scroll
    // anchoring would move the view when a spacer is replaced.
    table.style.overflowAnchor = "none";
    for (const row of Array.from(body.rows)) {
      const at = index(row);
      if (at === null) {
        row.remove();
        continue;
      }
      const w = Math.floor(at / s.rows);
      if (!s.windows.has(w)) s.windows.set(w, []);
      s.windows.get(w).push(row);
      fit(s, row);
    }
    tables.set(table, s);
    respace(s);
    // A page past the first (a link, or the pager with no script before)
    // starts where its rows are.
    const first = Math.min(...s.windows.keys());
    if (first > 0 && Number.isFinite(first)) reveal(s.windows.get(first)[0]);
  }

  // Scrolls the table's own scroller, or the window, so `row` is at the top.
  function reveal(row) {
    const scroller = scrolling(row);
    const top = row.getBoundingClientRect().top;
    if (scroller) scroller.scrollTop += top - scroller.getBoundingClientRect().top;
    else g.scrollBy(0, top);
  }

  // The nearest scrolling ancestor, or null for the window.
  function scrolling(el) {
    for (let p = el.parentElement; p && p !== doc.body; p = p.parentElement) {
      const overflow = g.getComputedStyle(p).overflowY;
      if (overflow === "auto" || overflow === "scroll") return p;
    }
    return null;
  }

  // The row's place in the list, from 0, or null for a row of no place.
  function index(row) {
    const raw = row.getAttribute("aria-rowindex");
    if (raw === null || row.hasAttribute("data-table-spacer")) return null;
    const at = Number(raw) - 2;
    return Number.isInteger(at) && at >= 0 ? at : null;
  }

  // A row of the declared height, its cells cut rather than wrapped.
  function fit(s, row) {
    row.style.height = `${s.height}px`;
    for (const cell of Array.from(row.cells)) {
      cell.style.whiteSpace = "nowrap";
      cell.style.overflow = "hidden";
      cell.style.textOverflow = "ellipsis";
    }
  }

  function spacer(s, rows) {
    const row = doc.createElement("tr");
    row.setAttribute("data-table-spacer", "");
    row.setAttribute("aria-hidden", "true");
    const cell = doc.createElement("td");
    cell.colSpan = s.columns;
    cell.style.height = `${rows * s.height}px`;
    cell.style.padding = "0";
    cell.style.border = "0";
    row.append(cell);
    return row;
  }

  // Puts a spacer in each run of rows the DOM does not hold. Rows are never
  // moved, so focus and a selection in them survive.
  function respace(s) {
    for (const old of Array.from(s.body.querySelectorAll(":scope > tr[data-table-spacer]"))) old.remove();
    let next = 0;
    for (const w of [...s.windows.keys()].sort((a, b) => a - b)) {
      const rows = s.windows.get(w);
      const first = w * s.rows;
      if (first > next) s.body.insertBefore(spacer(s, first - next), rows[0]);
      next = first + rows.length;
    }
    if (s.count > next) s.body.append(spacer(s, s.count - next));
  }

  function schedule() {
    if (scheduled || tables.size === 0) return;
    scheduled = true;
    setTimeout(() => {
      scheduled = false;
      for (const s of Array.from(tables.values())) check(s);
    }, 16);
  }

  // The nearest scrolling ancestor's box, or the viewport's.
  function viewport(el) {
    const scroller = scrolling(el);
    if (!scroller) return { top: 0, bottom: g.innerHeight };
    const box = scroller.getBoundingClientRect();
    return { top: Math.max(0, box.top), bottom: Math.min(g.innerHeight, box.bottom) };
  }

  function check(s) {
    if (!s.table.isConnected) {
      tables.delete(s.table);
      return;
    }
    if (s.count === 0) return;
    const box = s.body.getBoundingClientRect();
    const view = viewport(s.table);
    const from = Math.floor((view.top - box.top) / s.height);
    const to = Math.floor((view.bottom - box.top) / s.height);
    if (to < 0 || from > s.count - 1) return;
    const lo = Math.floor(Math.max(0, from) / s.rows);
    const hi = Math.floor(Math.min(s.count - 1, to) / s.rows);
    for (let w = lo; w <= hi; w++) {
      if (!s.windows.has(w) && !s.pending.has(w)) void load(s, w);
    }
    evict(s, lo, hi);
  }

  function evict(s, lo, hi) {
    const focused = doc.activeElement;
    const far = [...s.windows.keys()]
      .filter((w) => w < lo || w > hi)
      .filter((w) => !s.windows.get(w).some((row) => row.contains(focused)))
      .sort((a, b) => distance(b, lo, hi) - distance(a, lo, hi));
    let extra = s.windows.size - Math.max(config.keep, hi - lo + 1);
    let changed = false;
    for (const w of far) {
      if (extra <= 0) break;
      for (const row of s.windows.get(w)) row.remove();
      s.windows.delete(w);
      extra -= 1;
      changed = true;
    }
    if (changed) respace(s);
  }

  const distance = (w, lo, hi) => (w < lo ? lo - w : w - hi);

  // The URL of window `w`: the table's link, with `page` set.
  function url(s, w) {
    const target = new URL(s.href, doc.baseURI);
    if (w > 0) target.searchParams.set("page", String(w + 1));
    else target.searchParams.delete("page");
    return target.pathname + target.search;
  }

  async function load(s, w) {
    s.pending.add(w);
    try {
      const response = await config.fetch(url(s, w), {
        headers: { "DP-Request": "true" },
        credentials: "same-origin",
      });
      if (!response.ok) return;
      const page = new DOMParser().parseFromString(await response.text(), "text/html");
      const first = w * s.rows;
      const rows = Array.from(page.querySelectorAll(`#${CSS.escape(s.body.id)} > tr[aria-rowindex]`))
        .filter((row) => {
          const at = index(row);
          return at !== null && at >= first && at < first + s.rows && at < s.count;
        })
        .map((row) => doc.adoptNode(row));
      if (rows.length === 0 || s.windows.has(w) || !s.table.isConnected) return;
      place(s, w, rows);
      s.table.dispatchEvent(new CustomEvent("dp:window", { detail: { window: w } }));
    } catch (error) {
      // A failed fetch leaves the spacer; the next scroll asks again.
    } finally {
      s.pending.delete(w);
    }
    schedule();
  }

  // Inserts window `w`'s rows before the first window after it, so the
  // rows stay in order.
  function place(s, w, rows) {
    const after = [...s.windows.keys()].filter((k) => k > w).sort((a, b) => a - b)[0];
    const before = after === undefined ? null : s.windows.get(after)[0];
    for (const row of rows) {
      fit(s, row);
      s.body.insertBefore(row, before);
    }
    s.windows.set(w, rows);
    respace(s);
    if (g.dpswap?.process) for (const row of rows) g.dpswap.process(row);
  }

  doc.addEventListener("scroll", schedule, { capture: true, passive: true });
  g.addEventListener("resize", schedule, { passive: true });
  doc.addEventListener("dp:afterSwap", () => track(doc));

  if (doc.readyState === "loading") doc.addEventListener("DOMContentLoaded", () => track(doc), { once: true });
  else track(doc);

  g.dpwindow = { config, track };
})();

// dp-select: the select-all box in the header of a table with row boxes.
// It is a second block of this file, with no state in common with the
// window above (`docs/tanstack.md` §27, T114).
//
// `brocanth-table` draws it in the first header cell of a table with
// actions:
//
//   <input type="checkbox" id="posts-select-all" form="posts-actions"
//          aria-label="Select every row on this page" hidden
//          data-table-select-all>
//
// The rules:
//
// - With no script the box is `hidden`: not drawn, not read out. The
//   actions form's "every matching row" button acts on more than one row
//   with no script.
// - The script shows the box. The row boxes it rules are the checkboxes,
//   not disabled, in its table's `<tbody>`s that join the same form
//   (`form=`).
// - A tick on the box ticks every row box it rules; a clear clears them.
//   The script sets their `checked` and fires no event on them.
// - The box is ticked when every row box is, mixed (`indeterminate`, "mixed"
//   to a screen reader) when only some are, and clear when none is. That
//   state is read from the row boxes each time, never kept: on a `change`
//   or a `reset` in the page, on `dp:afterSwap` (the live filter form's
//   morph, a "load more" row), and when rows come or go in a table with a
//   box (a window that dp-window fetches or drops). A new row comes in
//   clear, so a ticked box turns mixed.
// - "The page" is the rows in the DOM: with a window, the windows that
//   dp-window holds. A row that is not in the DOM is never ticked.
// - The box has no `name`: the form never posts it. The row boxes post
//   their keys, as with no script.
(() => {
  "use strict";
  const g = globalThis;
  const doc = g.document;
  if (!doc || g.dpselect) return;

  const BOX = "input[type=checkbox][data-table-select-all]";
  const tables = new Set();
  const observer = typeof g.MutationObserver === "function" ? new g.MutationObserver(changed) : null;

  // The row boxes that `box` rules.
  function rows(box) {
    const table = box.closest("table");
    const form = box.getAttribute("form");
    const found = [];
    if (!table || !form) return found;
    for (const body of Array.from(table.tBodies)) {
      for (const input of Array.from(body.querySelectorAll("input[type=checkbox]"))) {
        if (input.getAttribute("form") === form && !input.disabled) found.push(input);
      }
    }
    return found;
  }

  // The select-all boxes of `table`, not of a table inside one of its cells.
  const boxes = (table) => Array.from(table.querySelectorAll(BOX)).filter((box) => box.closest("table") === table);

  // Shows `box`, and reads its state from the row boxes.
  function sync(box) {
    const all = rows(box);
    const ticked = all.filter((input) => input.checked).length;
    box.hidden = false;
    box.checked = all.length > 0 && ticked === all.length;
    box.indeterminate = ticked > 0 && ticked < all.length;
  }

  function track(root = doc) {
    const found = root.matches?.(BOX) ? [root] : [];
    found.push(...root.querySelectorAll(BOX));
    for (const box of found) {
      const table = box.closest("table");
      if (!table) continue;
      if (!tables.has(table)) {
        tables.add(table);
        // Rows that come or go, and a morph that puts `hidden` back.
        observer?.observe(table, { childList: true, subtree: true, attributes: true, attributeFilter: ["hidden"] });
      }
      sync(box);
    }
    for (const table of Array.from(tables)) if (!table.isConnected) tables.delete(table);
  }

  function changed(records) {
    const touched = new Set();
    for (const record of records) {
      const table = record.target.closest?.("table");
      if (table && tables.has(table)) touched.add(table);
    }
    for (const table of touched) for (const box of boxes(table)) sync(box);
  }

  doc.addEventListener("change", (event) => {
    const input = event.target;
    if (!input?.matches?.("input[type=checkbox]")) return;
    const table = input.closest("table");
    if (!table) return;
    const form = input.getAttribute("form");
    if (input.matches(BOX)) for (const row of rows(input)) row.checked = input.checked;
    for (const box of boxes(table)) if (box.getAttribute("form") === form) sync(box);
  });
  // A reset clears the row boxes after the event, and fires no `change`.
  doc.addEventListener("reset", () => setTimeout(() => track(doc)), true);
  doc.addEventListener("dp:afterSwap", () => track(doc));

  if (doc.readyState === "loading") doc.addEventListener("DOMContentLoaded", () => track(doc), { once: true });
  else track(doc);

  g.dpselect = { track };
})();
