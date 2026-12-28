// A windowed table reached by a `dp-boost` click, run in a real browser by
// tests/window.rs, on a page that holds the script a generated project
// serves: `public/dpswap.min.js` as `rsx-htmx` writes it (dp-swap in
// header mode, dp-morph, dp-query, dp-window), and this file.
//
// The first page has no table and the layout's `<main dp-layout>`, as the
// generated layout draws it. A boosted click asks for /events; dp-swap
// puts the new page's `<main>` children in place of the old ones. That
// page holds a window table and a `<script>` in its body, which a swap
// does not run: the window works because its script came with the
// layout's file, and picks the table up on `dp:afterSwap` (T99).
(() => {
  "use strict";
  const lines = [];
  let ran = 0;

  function check(ok, message) {
    if (!ok) throw new Error(message);
  }
  function equal(actual, expected, message) {
    if (actual !== expected) {
      throw new Error(`${message}: expected ${JSON.stringify(expected)}, got ${JSON.stringify(actual)}`);
    }
  }
  const wait = (ms = 0) => new Promise((resolve) => setTimeout(resolve, ms));
  async function until(ok, message) {
    for (let i = 0; i < 400; i++) {
      if (ok()) return;
      await wait(5);
    }
    throw new Error(`never: ${message}`);
  }

  // 1000 events, 10 a window, 20 px a row, as in window.test.js.
  const ROWS = 10;
  const HEIGHT = 20;
  const COUNT = 1000;

  function rows(page) {
    let html = "";
    for (let i = (page - 1) * ROWS; i < page * ROWS && i < COUNT; i++) {
      html += `<tr id="events-row-${i}" aria-rowindex="${i + 2}"><td title="Event ${i}"><a href="/events/${i}">Event ${i}</a></td></tr>`;
    }
    return html;
  }

  // The page /events as its handler answers it: the layout, and in it a
  // scroller with the table and a script that marks that it ran.
  function page(number) {
    return `<!doctype html><html><head><title>Events</title></head><body>
      <main dp-layout="app" id="outlet">
        <div id="scroller" style="height: 200px; overflow: auto">
          <table data-table-grid aria-rowcount="${COUNT + 1}" data-table-window data-window-rows="${ROWS}"
                 data-window-height="${HEIGHT}" data-window-reachable="${COUNT}"
                 data-window-href="/events?sort=-id">
            <caption>Events</caption>
            <thead><tr aria-rowindex="1"><th scope="col">Event</th></tr></thead>
            <tbody id="events-rows">${rows(number)}</tbody>
          </table>
        </div>
        <script>window.bodyScriptRan = true;<\/script>
      </main></body></html>`;
  }

  // The server, for dp-swap's boosted request and for the window's pages.
  const boosted = [];
  const windows = [];
  dpswap.config.fetch = async (input) => {
    const url = new URL(String(input), location.href);
    boosted.push(url.pathname + url.search);
    return new Response(page(1), { status: 200, headers: { "content-type": "text/html" } });
  };
  dpwindow.config.fetch = async (input) => {
    const url = new URL(String(input), location.href);
    windows.push(url.pathname + url.search);
    const number = Number(url.searchParams.get("page") ?? "1");
    return new Response(page(number), { status: 200, headers: { "content-type": "text/html" } });
  };
  // A file page cannot push a path; the case records it.
  const pushed = [];
  history.pushState = (_state, _title, url) => pushed.push(String(url));

  async function run() {
    const outlet = document.getElementById("outlet");
    check(outlet.querySelector("table") === null, "the first page has no table");
    document.getElementById("go").click();
    await until(() => document.querySelector("#events-rows tr[data-table-spacer]") !== null, "the window's spacer");
    equal(boosted.join(" "), "/events", "one boosted request, for the page");
    equal(pushed.join(" "), "/events", "the boosted visit pushed its URL");
    check(document.getElementById("outlet") === outlet, "the layout stayed; its children were swapped");
    check(document.getElementById("go") === null, "the old page's link is gone");
    check(window.bodyScriptRan === undefined, "a boosted page's own <script> does not run");

    const scroller = document.getElementById("scroller");
    const body = document.getElementById("events-rows");
    equal(Math.round(body.getBoundingClientRect().height), COUNT * HEIGHT, "the table is as tall as every row");
    equal(windows.length, 0, "the first window came with the page");

    // Headless Chrome under virtual time sends no `scroll` event for a
    // scroll a script makes: the case sends it.
    scroller.scrollTop = 500 * HEIGHT;
    scroller.dispatchEvent(new Event("scroll"));
    await until(() => document.getElementById("events-row-500") !== null, "row 500 is fetched");
    check(windows.includes("/events?sort=-id&page=51"), `the pager's own link: ${windows}`);
    const row = document.getElementById("events-row-500");
    equal(
      Math.round(row.getBoundingClientRect().top - body.getBoundingClientRect().top),
      500 * HEIGHT,
      "row 500 sits where its index says",
    );
  }

  (async () => {
    if (document.readyState === "loading") {
      await new Promise((resolve) => document.addEventListener("DOMContentLoaded", resolve, { once: true }));
    }
    const name = "a window table reached by a boosted click scrolls by windows, with no script of its own";
    try {
      await run();
      lines.push(`ok ${name}`);
      ran += 1;
    } catch (error) {
      lines.push(`FAIL ${name}: ${String(error).replace(/\n/g, " ")}`);
    }
    lines.push(`done ${ran}`);
    document.getElementById("results").textContent = lines.join("\n");
  })();
})();
