// The dp-window and "load more" cases, run in a real browser by
// tests/window.rs.
//
// The page holds dp-swap (the vendored build), dpwindow.js and this file.
// Each case builds its DOM in #stage, scrolls, and throws on a failed
// check. The results go into <pre id="results">, one line a case and a
// last line `done <count>`, as in query.test.js.
(() => {
  "use strict";
  const stage = document.getElementById("stage");
  const cases = [];
  const test = (name, run) => cases.push({ name, run });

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

  // --- A windowed table ------------------------------------------------------

  // 1000 events, 10 a window, 20 px a row: what `brocanth-table` draws
  // for `Window::rows(10).row_height(20)`.
  const ROWS = 10;
  const HEIGHT = 20;

  function rows(page, count) {
    let html = "";
    for (let i = (page - 1) * ROWS; i < page * ROWS && i < count; i++) {
      html += `<tr id="events-row-${i}" aria-rowindex="${i + 2}"><td title="Event ${i}"><a href="/events/${i}">Event ${i}</a></td><td>${i % 7}</td></tr>`;
    }
    return html;
  }

  function table(page, count, reachable) {
    return `<table data-table-grid aria-rowcount="${count + 1}" data-table-window data-window-rows="${ROWS}"
              data-window-height="${HEIGHT}" data-window-reachable="${reachable}"
              data-window-href="/events?sort=-id">
              <caption>Events</caption>
              <thead><tr aria-rowindex="1"><th scope="col">Event</th><th scope="col">Kind</th></tr></thead>
              <tbody id="events-rows">${rows(page, count)}</tbody>
            </table>`;
  }

  // The server: each page of the same table, whole documents, as a page
  // handler answers. Every URL asked for is kept in `calls`.
  let calls = [];
  function serve(count, reachable) {
    calls = [];
    dpwindow.config.fetch = async (input) => {
      const url = new URL(String(input), location.href);
      calls.push(url.pathname + url.search);
      const page = Number(url.searchParams.get("page") ?? "1");
      const body = `<!doctype html><html><body><main>${table(page, count, reachable)}</main></body></html>`;
      return new Response(body, { status: 200, headers: { "content-type": "text/html" } });
    };
  }

  function setup(count = 1000, reachable = count, page = 1) {
    serve(count, reachable);
    stage.innerHTML = `<div id="scroller" style="height: 200px; overflow: auto">${table(page, count, reachable)}</div>`;
    dpwindow.track(stage);
    return {
      scroller: stage.querySelector("#scroller"),
      body: stage.querySelector("#events-rows"),
    };
  }

  const height = (body) => Math.round(body.getBoundingClientRect().height);
  const at = (body, row) => Math.round(row.getBoundingClientRect().top - body.getBoundingClientRect().top);
  const shown = (body) => body.querySelectorAll("tr[aria-rowindex]").length;
  const row = (i) => stage.querySelector(`#events-row-${i}`);

  // Headless Chrome under virtual time sends no `scroll` event for a
  // scroll a script makes, as query.test.js found: the case sends it.
  function scrollTo(scroller, top) {
    scroller.scrollTop = top;
    scroller.dispatchEvent(new Event("scroll"));
  }

  async function scroll(scroller, index) {
    scrollTo(scroller, index * HEIGHT);
    await until(() => row(index) !== null, `row ${index} is fetched`);
    await wait(40);
  }

  test("the table is as tall as every row it can reach", async () => {
    const { body } = setup();
    await wait(40);
    equal(shown(body), ROWS, "one window in the DOM");
    equal(height(body), 1000 * HEIGHT, "the tbody's height");
    equal(body.querySelectorAll("tr[data-table-spacer]").length, 1, "one spacer, below");
    equal(calls.length, 0, "the first window came with the page");
  });

  test("a scroll to the middle fetches its window, in its place", async () => {
    const { scroller, body } = setup();
    await scroll(scroller, 500);
    check(calls.includes("/events?sort=-id&page=51"), `the pager's own link: ${calls}`);
    equal(at(body, row(500)), 500 * HEIGHT, "row 500 sits where its index says");
    equal(height(body), 1000 * HEIGHT, "the height did not move");
    equal(row(500).getAttribute("aria-rowindex"), "502", "its index");
    equal(row(500).style.height, `${HEIGHT}px`, "its height is the declared one");
  });

  test("a far window goes, and its height stays as a spacer", async () => {
    const { scroller, body } = setup();
    await scroll(scroller, 300);
    await scroll(scroller, 600);
    await scroll(scroller, 900);
    check(row(5) === null, "window 0 is gone");
    check(row(305) === null, "window 30 is gone");
    check(row(900) !== null, "the window in view is there");
    check(shown(body) <= 4 * ROWS, `at most a few windows: ${shown(body)} rows`);
    equal(height(body), 1000 * HEIGHT, "the height did not move");
    equal(at(body, row(900)), 900 * HEIGHT, "row 900 sits where its index says");
  });

  test("the focused row stays through a long scroll", async () => {
    const { scroller, body } = setup();
    row(3).querySelector("a").focus();
    await scroll(scroller, 300);
    await scroll(scroller, 600);
    await scroll(scroller, 900);
    check(row(3) !== null, "the focused row is in the DOM");
    equal(document.activeElement, row(3).querySelector("a"), "and still holds focus");
    check(row(305) === null, "a window without focus went");
    equal(height(body), 1000 * HEIGHT, "the height did not move");
    equal(at(body, row(3)), 3 * HEIGHT, "row 3 sits where its index says");
  });

  test("nothing is fetched past the rows a window can reach", async () => {
    const { scroller, body } = setup(1000, 500);
    equal(height(body), 500 * HEIGHT, "as tall as the reachable rows");
    await scroll(scroller, 495);
    scrollTo(scroller, scroller.scrollHeight);
    await wait(60);
    const deepest = Math.max(...calls.map((c) => Number(new URL(c, location.href).searchParams.get("page"))));
    check(deepest <= 50, `no page past 50: ${calls}`);
  });

  test("a page past the first starts in place", async () => {
    const { body } = setup(1000, 1000, 31);
    await wait(40);
    equal(at(body, row(300)), 300 * HEIGHT, "row 300 sits where its index says");
    equal(height(body), 1000 * HEIGHT, "the spacers stand for the rest");
  });

  // --- Runner --------------------------------------------------------------

  (async () => {
    if (document.readyState === "loading") {
      await new Promise((resolve) => document.addEventListener("DOMContentLoaded", resolve, { once: true }));
    }
    const lines = [];
    for (const { name, run } of cases) {
      try {
        await run();
        lines.push(`ok ${name}`);
      } catch (error) {
        lines.push(`FAIL ${name}: ${String(error).replace(/\n/g, " ")}`);
      }
      stage.innerHTML = "";
      document.activeElement?.blur?.();
    }
    lines.push(`done ${cases.length}`);
    document.getElementById("results").textContent = lines.join("\n");
  })();
})();
