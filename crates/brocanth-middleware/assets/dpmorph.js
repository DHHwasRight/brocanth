// dp-morph: a swap that merges the response into the page.
//
// `dp-swap="morph"` swaps the target's children as `innerHTML` does, but
// it does not throw the old nodes away. It walks the live children and the
// new ones side by side, keeps each live node that matches, and changes
// only what differs. What the browser holds on a node stays with it: focus
// and the caret, a value the user typed, a `<details>` the user opened, the
// scroll position of a list, a video that plays.
//
//   <form dp-get="/search" dp-trigger="input delay:200ms" dp-target="#results" dp-swap="morph">
//   <form method="post" action="/cart" dp-post dp-target="#cart" dp-swap="morph">
//
// The rules:
//
// - A new element with an `id` matches the live element with that id and
//   tag, wherever it is under the target, and moves there. Give an id to
//   each element that can move: a row of a list, a card.
// - Any other node matches the next live sibling of the same kind: the same
//   tag and the same `name`, with no id. A text node matches a text node.
// - An unmatched new node goes in as it came; an unmatched live node goes.
// - Attributes follow the response, except `open` on `<details>` and
//   `<dialog>`, which stays as the user left it.
// - A field the user changed keeps its value: the browser does not apply a
//   new `value`, `checked` or `selected` attribute to a field the user
//   edited. `dp-morph-reset` on the new element makes the response win
//   for that element: its value, checkedness, selection and `open`.
// - `dp-morph-skip` on an element leaves it and its subtree as they are,
//   for markup a third-party widget owns.
// - A `<script>` stays when it is the same and is replaced when it is not.
//   Neither runs: a swap never runs a script, as `innerHTML` never does.
// - The element that had focus gets it back, with its selection, and each
//   element under the target keeps its scroll position.
//
// The events are the swap's own: `dp:beforeSwap`, `dp:afterSwap`,
// `dp:afterSettle`, and the settling class. dp-swap still binds the new
// elements; the kept ones are bound already.
//
// An out-of-band element asks for a morph with `dp-swap-oob="morph"`. It
// must carry an id: the live element with that id takes the new one's
// attributes and children, as `outerHTML` would replace it, and keeps its
// state. dp-mutate takes these out of its response first; in a GET
// response, dp-swap (0.2 on) fires the cancelable `dp:oobSwap` on each
// live target, and this script morphs the ones marked `morph`. With an
// older dp-swap a GET response replaces them.
//
//   <span id="cart-count" dp-swap-oob="morph">3</span>
//
// Without this script, dp-swap and dp-mutate read `morph` as `innerHTML`,
// and `dp-swap-oob="morph"` as `outerHTML`, so a page that loses it still
// swaps, only without keeping state.
(() => {
  "use strict";
  const g = globalThis;
  const doc = g.document;
  if (!doc || g.dpmorph) return;

  const config = { skipAttr: "dp-morph-skip", resetAttr: "dp-morph-reset" };

  // Merges `content` (a fragment, or an element whose children are the new
  // content) into the children of `target`.
  function morph(target, content) {
    const kept = remember(target);
    morphChildren(target, content, context(target, content));
    restore(kept);
  }

  // Merges `fresh` into the live element `live`: its attributes and its
  // children. A different tag cannot be merged, so it replaces.
  function morphElement(live, fresh) {
    if (live.tagName !== fresh.tagName) {
      live.replaceWith(fresh);
      return;
    }
    const kept = remember(live);
    morphNode(live, fresh, context(live, fresh));
    restore(kept);
  }

  // Takes each `dp-swap-oob="morph"` element out of `fragment` and morphs
  // the live element with its id into it. What is left is dp-swap's: call
  // this before `applyOutOfBand`. An element without an id, or with a
  // selector after `morph:`, stays for dp-swap.
  function outOfBand(fragment) {
    for (const fresh of Array.from(fragment.querySelectorAll("[dp-swap-oob]"))) {
      if (fresh.getAttribute("dp-swap-oob").trim() !== "morph" || !fresh.id) continue;
      fresh.removeAttribute("dp-swap-oob");
      fresh.remove();
      const live = doc.getElementById(fresh.id);
      if (live) morphElement(live, fresh);
    }
  }

  // --- Matching ----------------------------------------------------------

  function context(live, fresh) {
    const liveIds = new Map();
    for (const el of live.querySelectorAll("[id]")) {
      if (skipped(el, live) || liveIds.has(el.id)) continue;
      liveIds.set(el.id, el);
    }
    const freshIds = new Set();
    for (const el of fresh.querySelectorAll("[id]")) freshIds.add(el.id);
    return {
      liveIds,
      freshIds,
      liveSets: idSets(live),
      freshSets: idSets(fresh),
      used: new Set(),
    };
  }

  // An id inside a skipped subtree belongs to its widget, not to the page.
  function skipped(el, root) {
    const owner = el.parentElement?.closest(`[${config.skipAttr}]`);
    return Boolean(owner && root.contains(owner));
  }

  // For each node, the ids its subtree holds. A live `<div>` that holds the
  // focused `<input id="q">` is the one to match with the new `<div>` that
  // holds an `id="q"`, even when another `<div>` comes first.
  function idSets(root) {
    const sets = new Map();
    for (const el of root.querySelectorAll("[id]")) {
      for (let at = el.parentNode; at && at !== root; at = at.parentNode) {
        let set = sets.get(at);
        if (!set) sets.set(at, (set = new Set()));
        set.add(el.id);
      }
    }
    return sets;
  }

  function morphChildren(parent, from, ctx) {
    // The last node placed under `parent`. The next new node goes after
    // it. Recomputed at each step, because a deeper level can move a node
    // with an id out from under this one.
    let placed = null;
    for (const fresh of Array.from(from.childNodes)) {
      const cursor = placed ? placed.nextSibling : parent.firstChild;
      const match = findMatch(parent, cursor, fresh, ctx);
      if (match) {
        ctx.used.add(match);
        if (match !== cursor) move(parent, match, cursor);
        morphNode(match, fresh, ctx);
        placed = match;
      } else if (holdsLiveIds(fresh, ctx)) {
        // A new wrapper around a live element with an id: build the
        // wrapper, then match inside it, so that element is moved in and
        // not recreated.
        const shell = fresh.cloneNode(false);
        parent.insertBefore(shell, cursor);
        morphChildren(shell, fresh, ctx);
        placed = shell;
      } else {
        parent.insertBefore(fresh, cursor);
        placed = fresh;
      }
    }
    let rest = placed ? placed.nextSibling : parent.firstChild;
    while (rest) {
      const next = rest.nextSibling;
      parent.removeChild(rest);
      rest = next;
    }
  }

  function findMatch(parent, cursor, fresh, ctx) {
    if (fresh.nodeType === 1 && fresh.id) {
      const live = ctx.liveIds.get(fresh.id);
      const ok =
        live &&
        !ctx.used.has(live) &&
        live.tagName === fresh.tagName &&
        !live.contains(parent) &&
        sameScript(live, fresh);
      return ok ? live : null;
    }
    const ids = ctx.freshSets.get(fresh);
    let fallback = null;
    for (let at = cursor; at; at = at.nextSibling) {
      if (ctx.used.has(at) || !similar(at, fresh)) continue;
      if (ids && shares(ctx.liveSets.get(at), ids)) return at;
      if (!fallback && !claimed(at, ctx)) {
        fallback = at;
        // Nothing to prefer: the first one that fits is the match.
        if (!ids) break;
      }
    }
    return fallback;
  }

  function similar(live, fresh) {
    if (live.nodeType !== fresh.nodeType) return false;
    if (live.nodeType !== 1) return true;
    if (live.tagName !== fresh.tagName || live.id) return false;
    // A field is its name: the value typed into `email` must not end up in
    // `phone` because the two swapped places.
    if (live.getAttribute("name") !== fresh.getAttribute("name")) return false;
    return sameScript(live, fresh);
  }

  // A script is kept only when it is the same script. Changing a script
  // that already ran does not run it again; a new one is the honest form.
  function sameScript(live, fresh) {
    return live.tagName !== "SCRIPT" || live.outerHTML === fresh.outerHTML;
  }

  function shares(liveSet, ids) {
    if (!liveSet) return false;
    for (const id of ids) if (liveSet.has(id)) return true;
    return false;
  }

  // A live subtree with ids the response places elsewhere is kept for them.
  function claimed(live, ctx) {
    const set = ctx.liveSets.get(live);
    if (!set) return false;
    for (const id of set) if (ctx.freshIds.has(id)) return true;
    return false;
  }

  function holdsLiveIds(fresh, ctx) {
    const set = ctx.freshSets.get(fresh);
    if (!set) return false;
    for (const id of set) {
      const live = ctx.liveIds.get(id);
      if (live && !ctx.used.has(live)) return true;
    }
    return false;
  }

  // `moveBefore` moves a node and keeps its state: focus, a playing video,
  // an iframe's document. `insertBefore` removes it first and loses them,
  // and `restore` then gives focus back.
  function move(parent, node, before) {
    if (typeof parent.moveBefore === "function") {
      try {
        parent.moveBefore(node, before);
        return;
      } catch {
        // Not in the same document tree: a node an earlier step removed.
      }
    }
    parent.insertBefore(node, before);
  }

  // --- Merging one node ---------------------------------------------------

  function morphNode(live, fresh, ctx) {
    if (live.nodeType !== 1) {
      if (live.nodeValue !== fresh.nodeValue) live.nodeValue = fresh.nodeValue;
      return;
    }
    if (live.hasAttribute(config.skipAttr) || fresh.hasAttribute(config.skipAttr)) return;
    const reset = fresh.hasAttribute(config.resetAttr);
    attributes(live, fresh, reset);
    if (live.tagName === "TEMPLATE") {
      if (live.innerHTML !== fresh.innerHTML) live.innerHTML = fresh.innerHTML;
    } else if (live.tagName !== "SCRIPT") {
      morphChildren(live, fresh, ctx);
    }
    if (reset) resetState(live);
  }

  function attributes(live, fresh, reset) {
    const keepOpen = !reset && (live.tagName === "DETAILS" || live.tagName === "DIALOG");
    for (const { name, value } of Array.from(fresh.attributes)) {
      if (keepOpen && name === "open") continue;
      if (live.getAttribute(name) !== value) live.setAttribute(name, value);
    }
    for (const { name } of Array.from(live.attributes)) {
      if (keepOpen && name === "open") continue;
      if (!fresh.hasAttribute(name)) live.removeAttribute(name);
    }
  }

  // The attributes are the response's by now; this makes the state follow
  // them, as a fresh element's would.
  function resetState(el) {
    switch (el.tagName) {
      case "INPUT":
        if (el.type === "checkbox" || el.type === "radio") el.checked = el.defaultChecked;
        else if (el.type !== "file") el.value = el.defaultValue;
        break;
      case "TEXTAREA":
        el.value = el.defaultValue;
        break;
      case "SELECT":
        for (const option of el.options) option.selected = option.defaultSelected;
        break;
      case "DETAILS":
      case "DIALOG":
        el.open = el.hasAttribute("open");
        break;
    }
  }

  // --- What the browser holds outside the DOM ------------------------------

  function remember(root) {
    const active = doc.activeElement;
    const focus =
      active && active !== doc.body && root.contains(active)
        ? { el: active, range: selection(active) }
        : null;
    const scrolled = [];
    for (const el of [root, ...root.querySelectorAll("*")]) {
      if (el.scrollTop || el.scrollLeft) scrolled.push([el, el.scrollTop, el.scrollLeft]);
    }
    return { focus, scrolled };
  }

  function selection(el) {
    try {
      if (el.selectionStart === null || el.selectionStart === undefined) return null;
      return [el.selectionStart, el.selectionEnd, el.selectionDirection];
    } catch {
      return null;
    }
  }

  function restore({ focus, scrolled }) {
    if (focus && focus.el.isConnected && doc.activeElement !== focus.el) {
      focus.el.focus({ preventScroll: true });
      if (focus.range) {
        try {
          focus.el.setSelectionRange(...focus.range);
        } catch {
          // A field type without a selection.
        }
      }
    }
    for (const [el, top, left] of scrolled) {
      if (!el.isConnected) continue;
      if (el.scrollTop !== top) el.scrollTop = top;
      if (el.scrollLeft !== left) el.scrollLeft = left;
    }
  }

  // --- dp-swap's GET requests ---------------------------------------------
  //
  // dp-swap does not know `morph`: it parses the token as nothing and swaps
  // `innerHTML`, which is also what makes the token safe without this
  // script. So the request runs as an `innerHTML` swap, with its layout
  // narrowing, and this takes over the swap itself: `dp:beforeSwap` sets
  // the style to `none` for this request, and `dp:afterSwap` morphs and
  // sets it back, before dp-swap settles and binds the new elements. The
  // spec is built for each request, so the change ends with it.

  const pending = new WeakMap();

  function wantsMorph(el) {
    for (let at = el; at; at = at.parentElement) {
      const value = at.getAttribute("dp-swap");
      if (value !== null) return value.trim().split(/\s+/).includes("morph");
    }
    return false;
  }

  doc.addEventListener("dp:beforeSwap", (event) => {
    const { spec, content } = event.detail ?? {};
    // dp-mutate morphs on its own: its spec names a verb.
    if (event.defaultPrevented || !spec || spec.verb || !content) return;
    if (spec.swap?.style !== "innerHTML" || !wantsMorph(spec.source)) return;
    pending.set(spec, { target: event.target, content });
    spec.swap.style = "none";
  });

  // Capture: before dp-swap's own listener binds what arrived.
  doc.addEventListener(
    "dp:afterSwap",
    (event) => {
      const spec = event.detail?.spec;
      const job = spec && pending.get(spec);
      if (!job) return;
      pending.delete(spec);
      spec.swap.style = "innerHTML";
      morph(job.target, job.content);
    },
    true,
  );

  // --- dp-swap's out-of-band elements ------------------------------------
  //
  // dp-swap applies a GET response's out-of-band elements itself, and it
  // fires `dp:oobSwap` on each live target first, with the incoming
  // element and the raw `dp-swap-oob` value. A `morph` with the target's
  // own id merges here, and the cancel tells dp-swap to skip its replace.
  // dp-mutate still calls `outOfBand` before dp-swap sees its response, so
  // a page with an older dp-swap keeps the morph there.

  doc.addEventListener("dp:oobSwap", (event) => {
    const { element, how } = event.detail ?? {};
    const live = event.target;
    if (event.defaultPrevented || !element || String(how ?? "").trim() !== "morph") return;
    if (!element.id || live.id !== element.id) return;
    event.preventDefault();
    morphElement(live, element);
  });

  g.dpmorph = { config, morph, outOfBand };
})();
