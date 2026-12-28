// The live filter form's cases, run in a real browser by tests/live.rs.
//
// The page holds dp-swap (the vendored build), dpmorph.js, dpquery.js,
// the pages tests/live.rs drew (`START`, `PAGES`, `URLS`) and this file.
// Each case puts `START` in #stage, acts as a user would, and throws on a
// failed check. The results go into <pre id="results">, one line a case
// and a last line `done <count>`, as in brocanth-middleware's cases.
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

  // The server: the pages tests/live.rs drew, by path and query. Any
  // other URL is a 404, kept in `calls` like the rest.
  let calls = [];
  const reply = async (input) => {
    const url = new URL(String(input), location.href);
    const path = url.pathname + url.search;
    calls.push(path);
    const body = PAGES[path];
    return body === undefined
      ? new Response("missing", { status: 404 })
      : new Response(body, { status: 200, headers: { "content-type": "text/html" } });
  };

  // The history: each URL dp-swap pushes, with its state. Recorded, not
  // pushed: a file:// page has no path to push to.
  let pushed = [];
  history.pushState = (state, _title, url) => pushed.push({ state, url: String(url) });

  // Set at each case: dp-query takes dp-swap's own fetch on
  // DOMContentLoaded, after this file ran.
  function setup() {
    dpquery.config.fetch = reply;
    calls = [];
    pushed = [];
    stage.innerHTML = START;
    dpswap.process(stage);
  }

  const $ = (selector) => stage.querySelector(selector);
  const rows = () => Array.from(stage.querySelectorAll("tbody tr")).map((tr) => tr.id).join(" ");

  // What a keyboard does to a text field: the value grows at the caret,
  // and `input` bubbles to the form.
  function type(field, key) {
    field.value += key;
    field.setSelectionRange(field.value.length, field.value.length);
    field.dispatchEvent(new InputEvent("input", { bubbles: true, data: key, inputType: "insertText" }));
  }

  // What choosing an option does: the selection moves and `input` bubbles.
  function choose(select, value) {
    select.value = value;
    select.dispatchEvent(new Event("input", { bubbles: true }));
    select.dispatchEvent(new Event("change", { bubbles: true }));
  }

  test("typing asks once, after the pause, with the last fields, and swaps the rows", async () => {
    setup();
    equal(rows(), "posts-row-1 posts-row-2 posts-row-3 posts-row-4", "the rows at first");
    const field = $("#posts-q");
    field.focus();
    for (const key of "rust") {
      type(field, key);
      await wait(40);
    }
    equal(calls.length, 0, "a request while the user types");
    await until(() => rows() === "posts-row-1 posts-row-2", "the rows of `rust`");
    await wait(300);
    equal(calls.join(" "), URLS.typed, "the requests");
  });

  test("the field the user types in keeps focus, its value and the caret", async () => {
    setup();
    const wrapper = $("#posts");
    const form = $("#posts-filters");
    const field = $("#posts-q");
    field.focus();
    for (const key of "rust") type(field, key);
    field.setSelectionRange(2, 2);
    await until(() => rows() === "posts-row-1 posts-row-2", "the swap");
    check($("#posts") === wrapper, "the table is the same element: a morph, not a replace");
    check($("#posts-filters") === form, "the form is the same element");
    check($("#posts-q") === field, "the field is the same element");
    equal(document.activeElement, field, "focus");
    equal(field.value, "rust", "the value");
    equal(field.selectionStart, 2, "the caret");
  });

  test("the URL is pushed once, with what back needs to swap the table again", async () => {
    setup();
    const field = $("#posts-q");
    field.focus();
    for (const key of "rust") type(field, key);
    await until(() => pushed.length > 0, "a push");
    await wait(300);
    equal(pushed.length, 1, "pushes");
    equal(pushed[0].url, URLS.typed, "the URL");
    equal(pushed[0].state?.dpswap?.target, "#posts", "the target back swaps");
    equal(pushed[0].state?.dpswap?.select, "#posts > *", "what back selects");
  });

  test("a choice refetches, and the new table's links and fields carry both filters", async () => {
    setup();
    choose($("#posts-filter-status"), "draft");
    await until(() => rows() === "posts-row-2 posts-row-4", "the drafts");
    equal(calls.join(" "), URLS.draft, "the request");
    const field = $("#posts-q");
    field.focus();
    for (const key of "rust") type(field, key);
    await until(() => rows() === "posts-row-2", "the drafts of `rust`");
    equal(calls.join(" "), `${URLS.draft} ${URLS.both}`, "the requests");
    const sort = stage.querySelector("th a")?.getAttribute("href") ?? "";
    check(sort.includes("q=rust") && sort.includes("status=draft"), `the sort link keeps the filters: ${sort}`);
    equal($("#posts-filter-status").value, "draft", "the choice");
  });

  test("without dp-swap's attributes it is the plain GET form, with its button", async () => {
    setup();
    const form = $("#posts-filters");
    equal(form.method, "get", "the method");
    equal(new URL(form.action).pathname, "/posts", "the action");
    check(form.querySelector("button[type=submit]"), "the button");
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
