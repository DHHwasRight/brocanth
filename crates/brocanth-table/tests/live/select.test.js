// The select-all box's cases, run in a real browser by tests/live.rs.
//
// The page holds dp-swap (the vendored build), dpmorph.js, dpquery.js,
// dpwindow.js (whose second block, dp-select, runs the box), the pages
// tests/live.rs drew (`START`, `PAGES`, `URLS`) and this file. Each case
// puts `START` in #stage, acts as a user would, and throws on a failed
// check. The results go into <pre id="results">, one line a case and a last
// line `done <count>`, as in live.test.js.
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

  // The server: the pages tests/live.rs drew. Any other URL is a 404.
  const reply = async (input) => {
    const url = new URL(String(input), location.href);
    const body = PAGES[url.pathname + url.search];
    return body === undefined
      ? new Response("missing", { status: 404 })
      : new Response(body, { status: 200, headers: { "content-type": "text/html" } });
  };
  history.pushState = () => {};

  // A page as it is after a load: dp-swap processed it and dp-select saw it.
  function setup() {
    dpquery.config.fetch = reply;
    stage.innerHTML = START;
    dpswap.process(stage);
    dpselect.track(stage);
  }

  const $ = (selector) => stage.querySelector(selector);
  const all = () => $("#posts-select-all");
  const keys = () => Array.from(stage.querySelectorAll("tbody input[name=key]"));
  const ticked = () => keys().filter((box) => box.checked).map((box) => box.value).join(" ");
  // `checked`, `indeterminate` and `hidden`, in one word.
  function state(box = all()) {
    if (box.hidden) return "hidden";
    if (box.indeterminate) return "mixed";
    return box.checked ? "ticked" : "clear";
  }

  test("with the script the box shows, clear, with its label", async () => {
    setup();
    equal(state(), "clear", "the box");
    equal(all().getAttribute("aria-label"), "Select every row on this page", "its label");
    equal(all().closest("thead") !== null, true, "in the header");
  });

  test("a tick ticks every row box on the page, and a clear clears them", async () => {
    setup();
    all().click();
    equal(ticked(), "1 2 3 4", "the rows after a tick");
    equal(state(), "ticked", "the box");
    all().click();
    equal(ticked(), "", "the rows after a clear");
    equal(state(), "clear", "the box");
  });

  test("some row boxes make it mixed, every one ticked, and a mixed box ticks them all", async () => {
    setup();
    keys()[1].click();
    equal(state(), "mixed", "one of four");
    for (const box of keys()) if (!box.checked) box.click();
    equal(state(), "ticked", "four of four");
    keys()[0].click();
    equal(state(), "mixed", "three of four");
    all().click();
    equal(ticked(), "1 2 3 4", "a click on a mixed box");
    equal(state(), "ticked", "the box");
  });

  test("it stays right after a live filter swap", async () => {
    setup();
    const box = all();
    keys()[2].click();
    equal(state(), "mixed", "row 3 alone");
    const field = $("#posts-q");
    field.focus();
    field.value = "rust";
    field.dispatchEvent(new InputEvent("input", { bubbles: true, data: "rust", inputType: "insertText" }));
    await until(() => keys().map((k) => k.value).join(" ") === "1 2", "the rows of `rust`");
    await until(() => state() !== "hidden", "the box shown again after the morph");
    check(all() === box, "the box is the same element: a morph");
    equal(state(), "clear", "row 3 is gone, rows 1 and 2 are clear");
    all().click();
    equal(ticked(), "1 2", "a tick after the swap ticks the new page's rows");
  });

  test("a row that comes in clear makes a ticked box mixed, and one that goes counts no more", async () => {
    setup();
    all().click();
    // What a "load more" row or a window does: rows put in the same <tbody>.
    const body = $("tbody");
    const row = body.rows[0].cloneNode(true);
    row.id = "posts-row-5";
    const key = row.querySelector("input[name=key]");
    key.value = "5";
    key.checked = false;
    body.append(row);
    await until(() => state() === "mixed", "mixed after the new row");
    row.remove();
    await until(() => state() === "ticked", "ticked after the row went");
  });

  test("the box posts nothing: the form sends the row keys alone", async () => {
    setup();
    all().click();
    const form = new FormData($("#posts-actions"));
    equal(form.getAll("key").join(" "), "1 2 3 4", "the keys");
    equal([...form.keys()].filter((name) => name !== "key").join(" "), "action query", "the other fields");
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
