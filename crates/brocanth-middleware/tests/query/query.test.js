// The dp-query cases, run in a real browser by tests/query.rs.
//
// The page holds dp-swap (the vendored build), dpmutate.js, dpmorph.js,
// dpquery.js and this file. Each case builds its DOM in #stage, acts, and
// throws on a failed check. The results go into <pre id="results">, one
// line a case and a last line `done <count>`, as in morph.test.js.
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

  // A server stub. `routes` maps a path (with its query, or without) to a
  // body, to `{ body, status, headers, delay }`, or to a function of the
  // call's number that returns either. Every call is kept in `calls`.
  let calls = [];
  const asked = (path) => calls.filter((c) => c.path === path).length;
  function serve(routes) {
    calls = [];
    const reply = async (input, init = {}) => {
      const url = new URL(String(input), location.href);
      const path = url.pathname + url.search;
      calls.push({ path, init });
      let route = routes[path] ?? routes[url.pathname];
      if (typeof route === "function") route = route(asked(path));
      if (route === undefined) return new Response("missing", { status: 404 });
      const spec = typeof route === "string" ? { body: route } : route;
      if (spec.delay) {
        await new Promise((resolve, reject) => {
          const timer = setTimeout(resolve, spec.delay);
          init.signal?.addEventListener("abort", () => {
            clearTimeout(timer);
            reject(init.signal.reason ?? new DOMException("Aborted", "AbortError"));
          });
        });
      }
      // A 204 takes no body at all, not an empty one.
      return new Response(spec.status === 204 ? null : (spec.body ?? ""), {
        status: spec.status ?? 200,
        headers: { "content-type": "text/html", ...(spec.headers ?? {}) },
      });
    };
    dpquery.config.fetch = reply;
    dpmutate.config.fetch = reply;
  }

  function setup(html) {
    stage.innerHTML = html;
    dpswap.process(stage);
    dpquery.track(stage);
  }
  // The viewport observer reports on the next frame.
  const shown = () => wait(50);
  const invalidate = (...keys) =>
    document.dispatchEvent(new CustomEvent("dp:invalidate", { detail: { keys } }));
  const text = (selector) => stage.querySelector(selector)?.textContent.trim();

  function record(name) {
    const seen = [];
    const listener = (event) => seen.push(event);
    document.addEventListener(name, listener);
    seen.stop = () => document.removeEventListener(name, listener);
    return seen;
  }

  // --- Triggers (E2) -------------------------------------------------------

  test("a stale region refetches when the tab shows again, a fresh one does not", async () => {
    serve({ "/a": "<p>a2</p>", "/b": "<p>b2</p>" });
    setup(`<section id="a" dp-get="/a" dp-trigger="dp:refetch" dp-refetch="focus" dp-stale="0"><p>a1</p></section>
           <section id="b" dp-get="/b" dp-trigger="dp:refetch" dp-refetch="focus" dp-stale="1h"><p>b1</p></section>`);
    await shown();
    document.dispatchEvent(new Event("visibilitychange"));
    await until(() => text("#a") === "a2", "the stale region refetched");
    await wait(30);
    equal(asked("/b"), 0, "the fresh region asked");
    equal(text("#b"), "b1", "the fresh region");
  });

  test("a region refetches when the browser goes back online", async () => {
    serve({ "/r": "<p>back</p>" });
    setup(`<section id="r" dp-get="/r" dp-trigger="dp:refetch" dp-refetch="reconnect"><p>offline</p></section>`);
    await shown();
    window.dispatchEvent(new Event("online"));
    await until(() => text("#r") === "back", "the region refetched");
  });

  test("every: ticks while the tab is visible and stops while it is hidden", async () => {
    equal(dpquery.options(Object.assign(document.createElement("div"), {})).every, 0, "no interval");
    const clamp = document.createElement("div");
    clamp.setAttribute("dp-refetch", "every:1s");
    equal(dpquery.options(clamp).every, 5000, "a hand-written 1 s is clamped to 5 s");
    dpquery.config.minEvery = 20;
    let hidden = false;
    Object.defineProperty(document, "visibilityState", {
      configurable: true,
      get: () => (hidden ? "hidden" : "visible"),
    });
    try {
      serve({ "/tick": (n) => `<p>${n}</p>` });
      setup(`<section id="t" dp-get="/tick" dp-trigger="dp:refetch" dp-refetch="every:20ms"><p>0</p></section>`);
      await shown();
      await until(() => asked("/tick") >= 2, "two ticks");
      hidden = true;
      document.dispatchEvent(new Event("visibilitychange"));
      await wait(10);
      const before = asked("/tick");
      await wait(120);
      equal(asked("/tick"), before, "a tick while hidden");
      hidden = false;
      document.dispatchEvent(new Event("visibilitychange"));
      await until(() => asked("/tick") > before, "ticks again once visible");
    } finally {
      delete document.visibilityState;
      dpquery.config.minEvery = 5000;
      stage.innerHTML = "";
    }
  });

  // --- Invalidation (E3) ---------------------------------------------------

  test("DP-Invalidate on a write refetches the region with the key, and only that one", async () => {
    serve({
      "/write": { status: 204, headers: { "DP-Invalidate": "posts:7, other" } },
      "/posts": "<li>post 7, edited</li>",
      "/users": "<li>users, changed</li>",
    });
    setup(`<button id="go" dp-post="/write" dp-target="this" dp-swap="none">save</button>
           <ul id="posts" dp-get="/posts" dp-trigger="dp:refetch" dp-key="posts posts:7"><li>post 7</li></ul>
           <ul id="users" dp-get="/users" dp-trigger="dp:refetch" dp-key="users"><li>users</li></ul>`);
    await shown();
    const fired = record("dp:invalidate");
    stage.querySelector("#go").click();
    await until(() => text("#posts") === "post 7, edited", "the region with the key refetched");
    fired.stop();
    equal(fired[0]?.detail.keys.join(), "posts:7,other", "the keys");
    await wait(30);
    equal(asked("/users"), 0, "the other region asked");
  });

  test("a 422 invalidates nothing", async () => {
    serve({
      "/write": { status: 422, body: "<p>no</p>", headers: { "DP-Invalidate": "posts" } },
      "/posts": "<li>changed</li>",
    });
    setup(`<button id="go" dp-post="/write" dp-target="#out">save</button><div id="out"></div>
           <ul id="posts" dp-get="/posts" dp-trigger="dp:refetch" dp-key="posts"><li>post</li></ul>`);
    await shown();
    stage.querySelector("#go").click();
    await until(() => text("#out") === "no", "the 422 swapped");
    await wait(30);
    equal(asked("/posts"), 0, "a refetch after a 422");
  });

  test("an off-screen region is marked stale and refetches when it scrolls into view", async () => {
    serve({ "/far": "<p>fresh</p>" });
    setup(`<div style="height: 4000px"></div>
           <section id="far" dp-get="/far" dp-trigger="dp:refetch" dp-key="far"><p>old</p></section>`);
    await shown();
    invalidate("far");
    await wait(50);
    equal(asked("/far"), 0, "fetched while off screen");
    stage.querySelector("#far").scrollIntoView();
    // A browser fires this on the next frame; a loaded machine in
    // virtual time may not draw one before the case gives up.
    window.dispatchEvent(new Event("scroll"));
    await until(() => text("#far") === "fresh", "refetched once revealed");
    window.scrollTo(0, 0);
  });

  test("an invalidation clears dp-swap's prefetched pages", async () => {
    serve({ "/p/_fragment.html": "<p>p</p>" });
    dpswap.prefetch.prefetch("/p");
    await wait(10);
    check(dpswap.prefetch.size() > 0, "a prefetched page");
    invalidate("anything");
    equal(dpswap.prefetch.size(), 0, "the prefetched pages");
  });

  // --- Dedup and pending (E8, E6) ------------------------------------------

  test("two regions with one URL make one request", async () => {
    serve({ "/both": { delay: 20, body: `<div id="x"><p>x2</p></div><div id="y"><p>y2</p></div>` } });
    setup(`<div id="x" dp-get="/both" dp-select="#x > *" dp-trigger="dp:refetch" dp-key="k"><p>x1</p></div>
           <div id="y" dp-get="/both" dp-select="#y > *" dp-trigger="dp:refetch" dp-key="k"><p>y1</p></div>`);
    await shown();
    invalidate("k");
    await until(() => text("#x") === "x2" && text("#y") === "y2", "both regions");
    equal(asked("/both"), 1, "requests");
    equal(calls[0].init.cache, "no-cache", "a refetch revalidates");
  });

  test("aria-busy marks the target while its request runs", async () => {
    serve({ "/slow": { delay: 30, body: "<p>done</p>" } });
    setup(`<button id="go" dp-get="/slow" dp-target="#t">go</button><div id="t"></div>`);
    const after = record("dp:afterRequest");
    stage.querySelector("#go").click();
    await wait(5);
    equal(stage.querySelector("#t").getAttribute("aria-busy"), "true", "while in flight");
    await until(() => after.length > 0, "the request ended");
    after.stop();
    equal(stage.querySelector("#t").hasAttribute("aria-busy"), false, "after");
    equal(text("#t"), "done", "the swap");
  });

  // --- The user's region (T14) ---------------------------------------------

  const FORM_REGION = `<section id="f" dp-get="/f" dp-trigger="dp:refetch" dp-key="f">
      <p id="fp">old</p><input id="fi" name="fi" value=""></section><button id="away">away</button>`;

  test("a region with the focused field is not refetched until focus leaves", async () => {
    serve({ "/f": `<p id="fp">new</p><input id="fi" name="fi" value="">` });
    setup(FORM_REGION);
    await shown();
    stage.querySelector("#fi").focus();
    invalidate("f");
    await wait(30);
    equal(asked("/f"), 0, "a refetch under focus");
    stage.querySelector("#away").focus();
    await until(() => text("#fp") === "new", "refetched once focus left");
  });

  test("a region with a changed field is not refetched", async () => {
    serve({ "/f": `<p id="fp">new</p><input id="fi" name="fi" value="">` });
    setup(FORM_REGION);
    await shown();
    const field = stage.querySelector("#fi");
    field.focus();
    field.value = "typed";
    invalidate("f");
    stage.querySelector("#away").focus();
    await wait(30);
    equal(asked("/f"), 0, "a refetch over a changed field");
    equal(field.value, "typed", "the typed value");
    field.value = "";
    invalidate("f");
    await until(() => text("#fp") === "new", "refetched once the field is back");
  });

  test("a refetch that lands while the user is in the region does not swap", async () => {
    serve({ "/f": { delay: 30, body: `<p id="fp">new</p><input id="fi" name="fi" value="">` } });
    setup(FORM_REGION);
    await shown();
    const swaps = record("dp:afterSwap");
    invalidate("f");
    await wait(5);
    stage.querySelector("#fi").focus();
    await until(() => asked("/f") === 1, "the request went");
    await wait(60);
    equal(swaps.length, 0, "a swap under focus");
    equal(text("#fp"), "old", "the region");
    stage.querySelector("#away").focus();
    await until(() => text("#fp") === "new", "swapped once focus left");
    swaps.stop();
  });

  test("equal HTML does not swap", async () => {
    serve({ "/same": "<p>same</p>" });
    setup(`<section id="s" dp-get="/same" dp-trigger="dp:refetch" dp-key="s">
             <p>same</p>
           </section>`);
    await shown();
    const p = stage.querySelector("#s p");
    const swaps = record("dp:afterSwap");
    invalidate("s");
    await until(() => asked("/same") === 1, "the request went");
    await wait(30);
    swaps.stop();
    equal(swaps.length, 0, "a swap of equal HTML");
    check(stage.querySelector("#s p") === p, "the same node");
  });

  // --- The dp-swap release (E1, E4, E5, E7) ---------------------------------

  test("dp-get on a form sends its fields", async () => {
    serve({ "/search": "<p>found</p>" });
    setup(`<form id="form" dp-get="/search" dp-target="#t"><input name="q" value="hello world">
             <select name="s"><option value="a">a</option><option value="b" selected>b</option></select>
             <input type="checkbox" name="c" value="1"><button>go</button></form><div id="t"></div>`);
    stage.querySelector("#form").requestSubmit();
    await until(() => text("#t") === "found", "the swap");
    equal(calls[0].path, "/search?q=hello+world&s=b", "the URL");
  });

  test("the last request to a target wins", async () => {
    serve({ "/slow": { delay: 60, body: "<p>slow</p>" }, "/fast": { delay: 5, body: "<p>fast</p>" } });
    setup(`<button id="one" dp-get="/slow" dp-target="#t">1</button>
           <button id="two" dp-get="/fast" dp-target="#t">2</button><div id="t">start</div>`);
    const swaps = record("dp:afterSwap");
    const errors = record("dp:sendError");
    stage.querySelector("#one").click();
    stage.querySelector("#two").click();
    await until(() => text("#t") === "fast", "the newer answer");
    await wait(100);
    swaps.stop();
    errors.stop();
    equal(text("#t"), "fast", "the older answer swapped over it");
    equal(swaps.length, 1, "swaps");
    equal(errors.length, 0, "a superseded request is not an error");
  });

  test("an out-of-band morph in a GET response keeps the focused field", async () => {
    serve({
      "/oob": `<p>main</p><div id="side" class="b" dp-swap-oob="morph"><p>new</p><input id="note" name="note" value="server"></div>`,
    });
    setup(`<button id="go" dp-get="/oob" dp-target="#t">go</button><div id="t"></div>
           <div id="side" class="a"><p>old</p><input id="note" name="note" value=""></div>`);
    const side = stage.querySelector("#side");
    const note = stage.querySelector("#note");
    note.focus();
    note.value = "half a sentence";
    note.setSelectionRange(4, 4);
    stage.querySelector("#go").click();
    await until(() => text("#t") === "main", "the main swap");
    check(stage.querySelector("#side") === side, "the same element");
    equal(side.className, "b", "its new attribute");
    equal(side.hasAttribute("dp-swap-oob"), false, "no dp-swap-oob left");
    equal(side.querySelector("p").textContent, "new", "its new content");
    check(stage.querySelector("#note") === note, "the same field");
    equal(note.value, "half a sentence", "the typed value");
    equal(document.activeElement, note, "focus");
    equal(note.selectionStart, 4, "the caret");
  });

  test("a prefetched page expires", async () => {
    serve({ "/old/_fragment.html": "<p>old</p>" });
    dpswap.configure({ prefetchTtl: 30 });
    try {
      dpswap.prefetch.prefetch("/old");
      await wait(5);
      check(dpswap.prefetch.take("/old/_fragment.html") !== null, "a fresh entry");
      await wait(60);
      equal(dpswap.prefetch.take("/old/_fragment.html"), null, "an expired entry");
    } finally {
      dpswap.configure({ prefetchTtl: 30000 });
      dpswap.prefetch.clear();
    }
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
