// The dp-morph cases, run in a real browser by tests/morph.rs.
//
// The page holds dp-swap (the vendored build), dpmutate.js, dpmorph.js and
// this file. Each case builds its DOM in #stage, acts, and throws on a
// failed check. The results go into <pre id="results">, one line a case
// (`ok <name>` or `FAIL <name>: <error>`) and a last line `done <count>`,
// which the Rust test reads from the dumped DOM.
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
  function setup(html) {
    stage.innerHTML = html;
    return stage.querySelector("#t");
  }
  function fragment(html) {
    const template = document.createElement("template");
    template.innerHTML = html;
    return template.content;
  }
  const morph = (target, html) => dpmorph.morph(target, fragment(html));
  const tick = () => new Promise((resolve) => setTimeout(resolve, 0));

  // --- The algorithm -------------------------------------------------------

  test("a keyed reorder keeps each node", () => {
    const t = setup(`<ul id="t"><li id="a">a</li><li id="b">b</li><li id="c">c</li></ul>`);
    const [a, b, c] = t.children;
    morph(t, `<li id="c">c</li><li id="a">a!</li><li id="b">b</li>`);
    equal([...t.children].map((li) => li.id).join(), "c,a,b", "order");
    check(t.children[0] === c && t.children[1] === a && t.children[2] === b, "the same nodes");
    equal(a.textContent, "a!", "the changed text");
  });

  test("a focused input keeps its value, focus and caret", () => {
    const t = setup(`<form id="t"><p>Search</p><input id="q" name="q" value="x"></form>`);
    const q = t.querySelector("#q");
    q.focus();
    q.value = "hello world";
    q.setSelectionRange(2, 5);
    morph(t, `<h2>New heading</h2><p>Search</p><input id="q" name="q" value="server" class="wide"><p>3 results</p>`);
    check(t.querySelector("#q") === q, "the same input");
    equal(document.activeElement, q, "focus");
    equal(q.value, "hello world", "the typed value");
    equal(q.selectionStart, 2, "selection start");
    equal(q.selectionEnd, 5, "selection end");
    equal(q.className, "wide", "the new attribute");
    equal(t.firstElementChild.tagName, "H2", "the new heading");
  });

  test("a field matches by name, so a typed value stays with its field", () => {
    const t = setup(`<form id="t"><input name="email" value=""><input name="phone" value=""></form>`);
    const [email, phone] = t.querySelectorAll("input");
    email.value = "me@example.com";
    morph(t, `<input name="phone" value=""><input name="email" value="">`);
    const [first, second] = t.querySelectorAll("input");
    equal(first.name, "phone", "the new order");
    check(second === email, "the email field is the same node");
    equal(email.value, "me@example.com", "the typed email");
    equal(phone.isConnected ? phone.value : first.value, "", "the phone field");
  });

  test("a field the user did not touch takes the server's value", () => {
    const t = setup(`<form id="t"><input id="n" name="n" value="1"><input id="c" type="checkbox" name="c"></form>`);
    morph(t, `<input id="n" name="n" value="2"><input id="c" type="checkbox" name="c" checked>`);
    equal(t.querySelector("#n").value, "2", "the value");
    equal(t.querySelector("#c").checked, true, "the checkbox");
  });

  test("dp-morph-reset makes the server's value win", () => {
    const t = setup(`<form id="t"><input id="q" name="q" value="x"><textarea id="m" name="m">a</textarea><input id="c" type="checkbox" name="c"></form>`);
    const q = t.querySelector("#q");
    q.value = "typed";
    t.querySelector("#m").value = "typed too";
    t.querySelector("#c").checked = true;
    morph(t, `<input id="q" name="q" value="" dp-morph-reset><textarea id="m" name="m" dp-morph-reset>b</textarea><input id="c" type="checkbox" name="c" dp-morph-reset>`);
    check(t.querySelector("#q") === q, "the same input");
    equal(q.value, "", "the reset value");
    equal(t.querySelector("#m").value, "b", "the reset textarea");
    equal(t.querySelector("#c").checked, false, "the reset checkbox");
  });

  test("a details the user opened stays open", () => {
    const t = setup(`<div id="t"><details id="d"><summary>More</summary><p>old</p></details></div>`);
    const d = t.querySelector("#d");
    d.open = true;
    morph(t, `<details id="d"><summary>More</summary><p>new</p></details>`);
    check(t.querySelector("#d") === d, "the same details");
    equal(d.open, true, "still open");
    equal(d.querySelector("p").textContent, "new", "the new content");
    morph(t, `<details id="d" dp-morph-reset><summary>More</summary><p>new</p></details>`);
    equal(d.open, false, "dp-morph-reset closes it");
  });

  test("a removed node goes and a new node comes", () => {
    const t = setup(`<div id="t"><p id="keep">keep</p><p id="gone">gone</p></div>`);
    const keep = t.querySelector("#keep");
    morph(t, `<p id="keep">keep</p><p id="new">new</p>`);
    equal(t.querySelector("#gone"), null, "the removed node");
    check(t.querySelector("#new") !== null, "the new node");
    check(t.querySelector("#keep") === keep, "the kept node");
    equal(t.children.length, 2, "two children");
  });

  test("a new wrapper around a live element with an id moves it in", () => {
    const t = setup(`<div id="t"><input id="q" name="q"></div>`);
    const q = t.querySelector("#q");
    q.focus();
    q.value = "typed";
    morph(t, `<label>Search <input id="q" name="q"></label>`);
    check(t.querySelector("label #q") === q, "the same input, inside the label");
    equal(document.activeElement, q, "focus");
    equal(q.value, "typed", "the typed value");
  });

  test("without moveBefore, a moved field gets focus and caret back", () => {
    const t = setup(`<div id="t"><p id="x">x</p><input id="q" name="q"></div>`);
    const q = t.querySelector("#q");
    q.focus();
    q.value = "typed";
    q.setSelectionRange(1, 3);
    const saved = Object.getOwnPropertyDescriptor(Element.prototype, "moveBefore");
    if (saved) delete Element.prototype.moveBefore;
    try {
      morph(t, `<input id="q" name="q"><p id="x">x</p>`);
    } finally {
      if (saved) Object.defineProperty(Element.prototype, "moveBefore", saved);
    }
    check(t.firstElementChild === q, "the same input, moved first");
    equal(document.activeElement, q, "focus");
    equal(q.value, "typed", "the typed value");
    equal(q.selectionStart, 1, "selection start");
    equal(q.selectionEnd, 3, "selection end");
  });

  test("a dp-morph-skip subtree is left as it is", () => {
    const t = setup(`<div id="t"><div id="w" dp-morph-skip data-x="1"></div><p>old</p></div>`);
    const w = t.querySelector("#w");
    w.innerHTML = `<span class="made-by-widget">map</span>`;
    morph(t, `<div id="w" dp-morph-skip data-x="2"></div><p>new</p>`);
    check(t.querySelector("#w") === w, "the same element");
    equal(w.innerHTML, `<span class="made-by-widget">map</span>`, "the widget's markup");
    equal(w.dataset.x, "1", "its attributes too");
    equal(t.querySelector("p").textContent, "new", "the rest changes");
  });

  test("an element keeps its scroll position", () => {
    const t = setup(`<div id="t"><div id="s" style="height:40px;overflow:auto"><div style="height:400px">old</div></div></div>`);
    const s = t.querySelector("#s");
    s.scrollTop = 100;
    morph(t, `<p>above</p><div id="s" style="height:40px;overflow:auto"><div style="height:500px">new</div></div>`);
    check(t.querySelector("#s") === s, "the same element");
    equal(s.scrollTop, 100, "the scroll position");
  });

  test("a script is not run again, kept or changed", () => {
    window.runs = 0;
    const t = setup(`<div id="t"></div>`);
    const live = document.createElement("script");
    live.textContent = "window.runs += 1;";
    t.appendChild(live);
    equal(window.runs, 1, "the first run");
    morph(t, `<script>window.runs += 1;<\/script>`);
    check(t.querySelector("script") === live, "the same script is kept");
    morph(t, `<script>window.runs += 10;<\/script>`);
    check(t.querySelector("script") !== live, "a changed script is a new node");
    morph(t, `<p>x</p><script>window.runs += 100;<\/script>`);
    equal(window.runs, 1, "no script ran in a morph");
    // The same holds for a replace: a swap never runs a script.
    dpswap.swapping.swapInto(t, fragment(`<script>window.runs += 1000;<\/script>`), { style: "innerHTML" });
    equal(window.runs, 1, "no script ran in a replace");
  });

  test("text, comments and attributes follow the response", () => {
    const t = setup(`<div id="t"><p class="a" title="x">one<!-- c1 --></p></div>`);
    const p = t.querySelector("p");
    morph(t, `<p class="b">two<!-- c2 --></p>`);
    check(t.querySelector("p") === p, "the same paragraph");
    equal(p.outerHTML, `<p class="b">two<!-- c2 --></p>`, "the merged paragraph");
  });

  // --- Through dp-swap and dp-mutate --------------------------------------

  function serve(body, status = 200) {
    const reply = async () => new Response(body, { status, headers: { "content-type": "text/html" } });
    dpswap.configure({ fetch: reply });
    dpmutate.config.fetch = reply;
  }

  function record(names) {
    const seen = [];
    const listeners = names.map((name) => {
      const listener = () => seen.push(name);
      document.addEventListener(name, listener);
      return [name, listener];
    });
    seen.stop = () => listeners.forEach(([name, l]) => document.removeEventListener(name, l));
    return seen;
  }

  async function settled(seen, name = "dp:afterRequest") {
    for (let i = 0; i < 100 && !seen.includes(name); i++) await tick();
    seen.stop();
  }

  test("dp-get with dp-swap=morph keeps nodes and fires the swap's events", async () => {
    setup(`<button id="go" dp-get="/list" dp-target="#t" dp-swap="morph">go</button>
           <ul id="t"><li id="a">a</li><li id="b">b</li></ul>`);
    dpswap.process(stage);
    const a = stage.querySelector("#a");
    serve(`<li id="b">b</li><li id="a">a!</li><li><button id="more" dp-get="/more" dp-target="#t">more</button></li>`);
    const seen = record(["dp:beforeSwap", "dp:afterSwap", "dp:afterSettle", "dp:afterRequest"]);
    let settling = false;
    const watch = () => (settling = stage.querySelector("#t").classList.contains("dp-settling"));
    document.addEventListener("dp:afterSettle", watch, { once: true });
    stage.querySelector("#go").click();
    await settled(seen);
    equal(seen.join(), "dp:beforeSwap,dp:afterSwap,dp:afterSettle,dp:afterRequest", "the events");
    check(stage.querySelector("#a") === a, "the same node");
    equal(a.textContent, "a!", "the new text");
    check(settling, "the settling class");
    // dp-swap bound the new button: a click on it is a request.
    serve(`<li id="a">done</li>`);
    const again = record(["dp:afterRequest"]);
    stage.querySelector("#more").click();
    await settled(again);
    equal(stage.querySelector("#t").textContent, "done", "the new element was bound");
  });

  test("dp-get without morph still replaces", async () => {
    setup(`<button id="go" dp-get="/list" dp-target="#t">go</button><ul id="t"><li id="a">a</li></ul>`);
    dpswap.process(stage);
    const a = stage.querySelector("#a");
    serve(`<li id="a">a</li>`);
    const seen = record(["dp:afterRequest"]);
    stage.querySelector("#go").click();
    await settled(seen);
    check(stage.querySelector("#a") !== a, "a new node");
  });

  test("dp-post with dp-swap=morph keeps the focused field of a 422", async () => {
    setup(`<div id="t"><form dp-post="/save" dp-target="#t" dp-swap="morph">
             <input id="name" name="name" value=""><button id="save">save</button></form></div>`);
    const name = stage.querySelector("#name");
    name.value = "Ada";
    name.focus();
    name.setSelectionRange(1, 1);
    serve(`<form dp-post="/save" dp-target="#t" dp-swap="morph"><p class="error">taken</p>
             <input id="name" name="name" value="Ada" aria-invalid="true"><button id="save">save</button></form>`, 422);
    const seen = record(["dp:afterSwap", "dp:afterRequest"]);
    stage.querySelector("form").requestSubmit();
    await settled(seen);
    check(seen.includes("dp:afterSwap"), "it swapped");
    check(stage.querySelector("#name") === name, "the same field");
    equal(document.activeElement, name, "focus");
    equal(name.selectionStart, 1, "the caret");
    equal(name.getAttribute("aria-invalid"), "true", "the new attribute");
    check(stage.querySelector(".error") !== null, "the error");
  });

  test("dp-post with dp-swap=morph replaces when dp-morph is absent", async () => {
    setup(`<div id="t"><p id="p">old</p><button id="go" dp-post="/x" dp-target="#t" dp-swap="morph">go</button></div>`);
    const p = stage.querySelector("#p");
    serve(`<p id="p">new</p>`);
    const saved = window.dpmorph;
    delete window.dpmorph;
    try {
      const seen = record(["dp:afterRequest"]);
      stage.querySelector("#go").click();
      await settled(seen);
    } finally {
      window.dpmorph = saved;
    }
    check(stage.querySelector("#p") !== p, "a new node");
    equal(stage.querySelector("#p").textContent, "new", "the new content");
  });

  // --- Out of band -----------------------------------------------------------

  const SIDE = `<div id="t"><button id="go" dp-post="/x" dp-target="#t">go</button></div>
    <div id="side" class="a"><p>old</p><input id="note" name="note" value=""></div>`;

  async function post() {
    const seen = record(["dp:afterRequest"]);
    stage.querySelector("#go").click();
    await settled(seen);
  }

  test("dp-swap-oob=morph keeps the focused field of its target", async () => {
    setup(SIDE);
    const side = stage.querySelector("#side");
    const note = stage.querySelector("#note");
    note.value = "half a sentence";
    note.focus();
    note.setSelectionRange(4, 4);
    serve(`<p>saved</p><div id="side" class="b" dp-swap-oob="morph"><p>new</p><input id="note" name="note" value="server"></div>`);
    await post();
    equal(stage.querySelector("#t").textContent, "saved", "the main swap");
    check(stage.querySelector("#side") === side, "the same element");
    equal(side.className, "b", "its new attribute");
    equal(side.hasAttribute("dp-swap-oob"), false, "no dp-swap-oob left");
    equal(side.querySelector("p").textContent, "new", "its new content");
    check(stage.querySelector("#note") === note, "the same field");
    equal(note.value, "half a sentence", "the typed value");
    equal(document.activeElement, note, "focus");
    equal(note.selectionStart, 4, "the caret");
  });

  test("a plain out-of-band element still replaces", async () => {
    setup(SIDE);
    const note = stage.querySelector("#note");
    note.value = "typed";
    serve(`<p>saved</p><div id="side" dp-swap-oob="outerHTML"><input id="note" name="note" value="server"></div>`);
    await post();
    check(stage.querySelector("#note") !== note, "a new field");
    equal(stage.querySelector("#note").value, "server", "the server's value");
  });

  test("dp-swap-oob=morph replaces when dp-morph is absent", async () => {
    setup(SIDE);
    const side = stage.querySelector("#side");
    serve(`<p>saved</p><div id="side" dp-swap-oob="morph"><p>new</p></div>`);
    const saved = window.dpmorph;
    delete window.dpmorph;
    // dp-morph's `dp:oobSwap` listener is gone with it.
    const absent = (event) => event.stopImmediatePropagation();
    document.addEventListener("dp:oobSwap", absent, true);
    try {
      await post();
    } finally {
      window.dpmorph = saved;
      document.removeEventListener("dp:oobSwap", absent, true);
    }
    check(stage.querySelector("#side") !== side, "a new element");
    equal(stage.querySelector("#side p").textContent, "new", "the new content");
  });

  // --- Runner --------------------------------------------------------------

  (async () => {
    const lines = [];
    for (const { name, run } of cases) {
      try {
        await run();
        lines.push(`ok ${name}`);
      } catch (error) {
        lines.push(`FAIL ${name}: ${String(error).replace(/\n/g, " ")}`);
      }
    }
    lines.push(`done ${cases.length}`);
    stage.innerHTML = "";
    document.getElementById("results").textContent = lines.join("\n");
  })();
})();
