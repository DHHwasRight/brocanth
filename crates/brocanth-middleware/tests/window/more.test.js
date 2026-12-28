// The "load more" case, run in a real browser by tests/window.rs, on a
// page with the vendored dp-swap.
//
// The last row of a keyset table, as `TableMore` draws it, fetches the
// next page with dp-swap when it is revealed, and puts that page's rows,
// and its own last row, in its place. "Revealed" is dp-swap's
// IntersectionObserver, whose reports under virtual time depend on when
// Chrome draws a frame. So the case removes the observer: dp-swap then
// fires `revealed` as soon as it processes the row, which is what a row
// in view gets. The rows here are the markup's own: one fetch a page, the
// rows in order in one `<tbody>`, each new last row bound by dp-swap, the
// last page with nothing more to ask. That a row out of view waits is
// dp-swap's observer, which dp-swap's own tests hold.
(() => {
  "use strict";
  const stage = document.getElementById("stage");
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

  // Five posts a page; three pages.
  function more(from) {
    let html = "";
    for (let i = from; i < from + 5; i++) html += `<tr id="posts-row-${i}"><td>Post ${i}</td></tr>`;
    const next = `/posts?after=i${from + 4}`;
    const range = `<span>Showing ${from + 1}–${from + 5} of 15 rows</span>`;
    html +=
      from >= 10
        ? `<tr id="posts-more" data-table-more><td colspan="1">${range}</td></tr>`
        : `<tr id="posts-more" data-table-more dp-get="${next}" dp-trigger="revealed" dp-target="this"
              dp-swap="outerHTML" dp-select="#posts-rows > tr" dp-push-url="false">
              <td colspan="1">${range} <a href="${next}" rel="next">Next</a></td></tr>`;
    return html;
  }

  // The server: the page after a cursor, whole, as a page handler answers.
  const asked = [];
  dpswap.config.fetch = async (input) => {
    const url = new URL(String(input), location.href);
    asked.push(url.pathname + url.search);
    const from = Number(url.searchParams.get("after").slice(1)) + 1;
    const body = `<!doctype html><html><body><table><tbody id="posts-rows">${more(from)}</tbody></table></body></html>`;
    return new Response(body, { status: 200, headers: { "content-type": "text/html" } });
  };

  async function run() {
    window.IntersectionObserver = undefined;
    stage.innerHTML = `<table><tbody id="posts-rows">${more(0)}</tbody></table>`;
    dpswap.process(stage);
    const body = stage.querySelector("#posts-rows");
    await until(() => body.querySelector("#posts-row-14") !== null, "the last page");
    await wait(60);
    equal(asked.join(" "), "/posts?after=i4 /posts?after=i9", "one fetch a page, after the last row's cursor");
    equal(body.querySelectorAll("#posts-more").length, 1, "one last row");
    equal(body.lastElementChild.id, "posts-more", "the last row ends the body");
    check(!body.lastElementChild.hasAttribute("dp-get"), "the last page asks for nothing more");
    check(body.lastElementChild.textContent.includes("Showing 11–15 of 15 rows"), "it says the range it added");
    const ids = Array.from(body.querySelectorAll("tr[id^=posts-row-]"), (tr) => tr.id);
    equal(ids.join(","), Array.from({ length: 15 }, (_, i) => `posts-row-${i}`).join(","), "in order, in one tbody");
    equal(stage.querySelectorAll("tbody").length, 1, "no second body");
  }

  (async () => {
    if (document.readyState === "loading") {
      await new Promise((resolve) => document.addEventListener("DOMContentLoaded", resolve, { once: true }));
    }
    const name = "load more: each revealed last row puts the next page's rows in its place, to the last page";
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
