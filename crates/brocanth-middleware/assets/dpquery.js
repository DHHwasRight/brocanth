// dp-query: regions of the page that stay fresh.
//
// A region is an element with an `id`, a URL that renders it and a set of
// keys. dp-swap fetches it; this script decides when.
//
//   <section id="inbox" dp-get="/inbox" dp-select="#inbox > *" dp-trigger="dp:refetch"
//            dp-swap="morph" dp-key="messages users:7" dp-stale="30s"
//            dp-refetch="focus reconnect every:60s">
//
// The rules:
//
// - A refetch is the event `dp:refetch` on the region, fired here, and
//   dp-swap's own request: `dp-trigger="dp:refetch"`. The event does not
//   bubble, so a region inside a region refetches alone.
// - `dp-refetch` names the triggers. `focus`: the tab becomes visible.
//   `reconnect`: the browser goes online. `every:<time>`: on an interval,
//   only while the tab is visible, and never under 5 s. Focus and
//   reconnect refetch a region older than its `dp-stale` (default 0).
// - `dp-key` names the region's keys, the cache tag names of what it
//   shows (`posts`, `posts:42`). The event `dp:invalidate` on the
//   document, with `detail.keys`, refetches each region that holds one.
//   dp-mutate fires it for a response with `DP-Invalidate`. It also
//   clears dp-swap's prefetched pages.
// - A region out of the viewport is marked stale, not fetched. It
//   refetches when it scrolls into view.
// - A region that holds the focused element, or a field whose value
//   differs from its default, is not refetched and not swapped: the
//   refetch waits until focus leaves the region and no field is changed.
//   A request the user made (a click, a submit) is not held back.
// - When the new HTML equals what the region holds, the swap is
//   cancelled: no DOM work, no settle.
// - Every dp-swap or dp-mutate request sets `aria-busy="true"` on its
//   target until it ends.
// - Two GETs of one URL in flight at once share one response. A refetch
//   asks with `cache: "no-cache"`, so an unchanged page costs a 304.
// - A write's keys go to the user's other tabs on this origin through a
//   `BroadcastChannel`, and each tab invalidates them as its own. Only a
//   write of this tab is sent on: a received key is not sent again.
// - `dp-live="/realtime/events"` on an element (`<html>` for the whole
//   page) opens one `EventSource` with the topics of the keys of the
//   regions inside it: `posts` is `posts/*`, `posts:42` is `posts/42`. An
//   event invalidates its keys; `lagged` invalidates them all. The event
//   carries no data the page shows: the refetch goes through the page's
//   handler and its policy. A stream the server refuses stays closed until
//   the topics change.
// - A region invalidated while the tab is hidden refetches when the tab
//   shows again.
//
// Without dp-swap on the page this does nothing.
(() => {
  "use strict";
  const g = globalThis;
  const doc = g.document;
  if (!doc || g.dpquery) return;

  const config = {
    // The shortest interval `every:` may ask for, in milliseconds.
    minEvery: 5000,
    // What the shared GETs call. dp-swap's own `config.fetch` calls this.
    fetch: (...args) => g.fetch(...args),
    // What `dp-live` opens.
    eventSource: (url) => new g.EventSource(url),
  };
  const REGION = "[dp-key],[dp-refetch]";

  // Per region: when it last loaded, whether it is stale, whether a
  // refetch waits for the user, whether it is in the viewport.
  const regions = new WeakMap();
  // The requests a refetch started, by their spec.
  const background = new WeakSet();
  // Requests in flight per target, for `aria-busy`.
  const busy = new WeakMap();
  // URLs whose next GET revalidates.
  const revalidate = new Set();
  const flights = new Map();
  // Stale regions out of the viewport, checked again on scroll in case
  // the observer reports late.
  const offscreen = new Set();
  let scrollCheck = null;
  let firing = null;
  let timer = null;
  let observer = null;

  function parseTime(raw) {
    const match = /^(\d+(?:\.\d+)?)(ms|s|m|h)?$/.exec((raw ?? "").trim());
    if (!match) return 0;
    const unit = { ms: 1, s: 1000, m: 60000, h: 3600000 }[match[2] ?? "ms"];
    return Number(match[1]) * unit;
  }

  // What a region asks for, read from its attributes each time: a morph
  // can change them.
  function options(region) {
    const words = (region.getAttribute("dp-refetch") ?? "").trim().split(/\s+/);
    let every = 0;
    for (const word of words) {
      if (!word.startsWith("every:")) continue;
      const ms = parseTime(word.slice(6));
      if (ms > 0) every = Math.max(config.minEvery, ms);
    }
    return {
      focus: words.includes("focus"),
      reconnect: words.includes("reconnect"),
      every,
      stale: parseTime(region.getAttribute("dp-stale") ?? "0"),
      keys: (region.getAttribute("dp-key") ?? "").split(/[\s,]+/).filter(Boolean),
    };
  }

  function track(root) {
    const found = Array.from(root.querySelectorAll?.(REGION) ?? []);
    if (root.matches?.(REGION)) found.unshift(root);
    for (const region of found) {
      if (regions.has(region)) continue;
      const hasObserver = typeof g.IntersectionObserver === "function";
      // Measured now: the observer reports on a later frame, and a region
      // on screen must not wait for it to count as visible.
      const visible = !hasObserver || onScreen(region);
      regions.set(region, { at: Date.now(), ticked: 0, stale: false, waiting: false, visible });
      if (hasObserver) {
        observer ??= new g.IntersectionObserver(seen);
        observer.observe(region);
      }
    }
    schedule();
  }

  function onScreen(el) {
    const box = el.getBoundingClientRect();
    const height = g.innerHeight || doc.documentElement.clientHeight;
    const width = g.innerWidth || doc.documentElement.clientWidth;
    return box.bottom >= 0 && box.right >= 0 && box.top <= height && box.left <= width;
  }

  function seen(entries) {
    for (const entry of entries) {
      const st = regions.get(entry.target);
      if (!st) continue;
      st.visible = entry.isIntersecting;
      if (st.visible) offscreen.delete(entry.target);
      if (st.visible && st.stale) refetch(entry.target);
    }
  }

  g.addEventListener(
    "scroll",
    () => {
      if (!offscreen.size || scrollCheck !== null) return;
      scrollCheck = g.setTimeout(() => {
        scrollCheck = null;
        for (const region of Array.from(offscreen)) {
          const st = regions.get(region);
          if (!st || !region.isConnected || !st.stale) offscreen.delete(region);
          else if (onScreen(region)) {
            offscreen.delete(region);
            st.visible = true;
            refetch(region);
          }
        }
      }, 100);
    },
    { capture: true, passive: true },
  );

  function tracked() {
    return Array.from(doc.querySelectorAll(REGION)).filter((r) => regions.has(r));
  }

  // --- When ---------------------------------------------------------------

  function refetch(region) {
    const st = regions.get(region);
    if (!st || !region.isConnected) return;
    if (!st.visible || doc.visibilityState === "hidden") {
      st.stale = true;
      if (!st.visible) offscreen.add(region);
      return;
    }
    if (guarded(region)) {
      st.stale = true;
      st.waiting = true;
      return;
    }
    st.stale = false;
    st.waiting = false;
    firing = region;
    try {
      region.dispatchEvent(new CustomEvent("dp:refetch", { bubbles: false }));
    } finally {
      firing = null;
    }
  }

  function wake(word) {
    const now = Date.now();
    for (const region of tracked()) {
      const o = options(region);
      if (o[word] && now - regions.get(region).at >= o.stale) refetch(region);
    }
  }

  // One timer for every region with `every:`, set to the first one due.
  function schedule() {
    if (timer !== null) g.clearTimeout(timer);
    timer = null;
    if (doc.visibilityState === "hidden") return;
    let next = Infinity;
    for (const region of tracked()) {
      const { every } = options(region);
      if (!every) continue;
      const st = regions.get(region);
      next = Math.min(next, Math.max(st.at, st.ticked) + every);
    }
    if (next === Infinity) return;
    timer = g.setTimeout(tick, Math.max(0, next - Date.now()));
  }

  function tick() {
    timer = null;
    const now = Date.now();
    for (const region of tracked()) {
      const { every } = options(region);
      const st = regions.get(region);
      if (!every || now < Math.max(st.at, st.ticked) + every) continue;
      // Counted even when the refetch waits, or the timer would spin.
      st.ticked = now;
      refetch(region);
    }
    schedule();
  }

  function invalidate(keys) {
    const wanted = new Set(keys.filter((k) => typeof k === "string"));
    if (!wanted.size) return;
    g.dpswap?.prefetch?.clear?.();
    for (const region of Array.from(doc.querySelectorAll("[dp-key]"))) {
      if (!options(region).keys.some((k) => wanted.has(k))) continue;
      track(region);
      refetch(region);
    }
  }

  // --- The user's region --------------------------------------------------

  function guarded(region) {
    const active = doc.activeElement;
    if (active && active !== doc.body && region.contains(active)) return true;
    for (const field of region.querySelectorAll("input, textarea, select")) {
      if (changed(field)) return true;
    }
    return false;
  }

  function changed(field) {
    if (field.tagName === "SELECT") {
      return Array.from(field.options).some((o) => o.selected !== o.defaultSelected);
    }
    if (field.type === "checkbox" || field.type === "radio") return field.checked !== field.defaultChecked;
    if (field.type === "file") return Boolean(field.files?.length);
    return field.value !== field.defaultValue;
  }

  function retry(region) {
    const st = regions.get(region);
    if (st?.waiting) refetch(region);
  }

  doc.addEventListener("focusout", (event) => {
    const left = event.target;
    const to = event.relatedTarget;
    for (const region of tracked()) {
      if (!region.contains(left) || (to && region.contains(to))) continue;
      // After the focus moved, so `activeElement` is the new one.
      g.setTimeout(() => retry(region), 0);
    }
  });
  doc.addEventListener("reset", (event) => {
    for (const region of tracked()) {
      if (region.contains(event.target)) g.setTimeout(() => retry(region), 0);
    }
  });

  // --- dp-swap's lifecycle -------------------------------------------------

  // Capture: before dp-morph's listener and before any listener the page
  // adds, so a cancel here is seen by all of them.
  doc.addEventListener(
    "dp:beforeRequest",
    (event) => {
      const spec = event.detail?.spec;
      if (!spec || firing === null || spec.source !== firing) return;
      background.add(spec);
      try {
        const url = new URL(spec.url, g.location.href);
        revalidate.add(url.pathname + url.search);
      } catch {
        // Not a URL: dp-swap will fail it.
      }
    },
    true,
  );

  doc.addEventListener("dp:beforeRequest", (event) => {
    const target = event.detail?.spec?.target;
    if (event.defaultPrevented || !target) return;
    busy.set(target, (busy.get(target) ?? 0) + 1);
    target.setAttribute("aria-busy", "true");
  });

  doc.addEventListener("dp:afterRequest", (event) => {
    const target = event.detail?.spec?.target;
    const count = target ? busy.get(target) : undefined;
    if (!count) return;
    if (count > 1) {
      busy.set(target, count - 1);
      return;
    }
    busy.delete(target);
    target.removeAttribute("aria-busy");
  });

  doc.addEventListener(
    "dp:beforeSwap",
    (event) => {
      const { spec, content } = event.detail ?? {};
      if (event.defaultPrevented || !spec || !content) return;
      const region = regions.has(spec.source) ? spec.source : null;
      const target = event.target;
      if (background.has(spec) && (guarded(target) || (region && guarded(region)))) {
        event.preventDefault();
        if (region) {
          const st = regions.get(region);
          st.stale = true;
          st.waiting = true;
        }
        return;
      }
      if (!region || !["innerHTML", "morph"].includes(spec.swap?.style)) return;
      if (same(target, content)) {
        event.preventDefault();
        loaded(region);
      }
    },
    true,
  );

  doc.addEventListener("dp:afterSwap", (event) => {
    const spec = event.detail?.spec;
    if (spec && regions.has(spec.source)) loaded(spec.source);
    const root = event.target;
    if (root && "querySelectorAll" in root) track(root);
    // A swap can bring regions with other keys, or a page with no stream.
    g.setTimeout(live, 0);
  });

  function loaded(region) {
    const st = regions.get(region);
    if (!st) return;
    st.at = Date.now();
    st.stale = false;
    st.waiting = false;
    schedule();
  }

  // Whitespace between tags is not content: `dp-select="#id > *"` drops it.
  function same(target, content) {
    const box = doc.createElement("div");
    box.appendChild(content.cloneNode(true));
    const squeeze = (html) => html.replace(/>\s+</g, "><").trim();
    return squeeze(box.innerHTML) === squeeze(target.innerHTML);
  }

  doc.addEventListener("dp:invalidate", (event) => {
    const keys = event.detail?.keys ?? [];
    invalidate(keys);
    // A write of this tab: tell the others. A key from another tab or from
    // the stream is not sent again, so two tabs never echo.
    if (!event.detail?.from) tell(keys);
  });
  doc.addEventListener("visibilitychange", () => {
    if (doc.visibilityState !== "hidden") {
      // Invalidated while hidden: the region waited for this.
      for (const region of tracked()) {
        const st = regions.get(region);
        if (st.stale && st.visible) refetch(region);
      }
      wake("focus");
    }
    schedule();
  });

  // Keys that came from elsewhere, as the page's own `dp:invalidate`.
  function arrived(keys, from) {
    if (!keys.length) return;
    doc.dispatchEvent(new CustomEvent("dp:invalidate", { detail: { keys, from } }));
  }

  // --- Other tabs ---------------------------------------------------------

  let channel = null;
  try {
    if (typeof g.BroadcastChannel === "function") channel = new g.BroadcastChannel("dp-query");
  } catch {
    // An opaque origin may refuse it; the other tabs then learn on focus.
  }
  if (channel) {
    channel.onmessage = (event) => {
      const keys = event.data?.keys;
      if (Array.isArray(keys)) arrived(keys.filter((k) => typeof k === "string"), "tab");
    };
  }

  function tell(keys) {
    const names = keys.filter((k) => typeof k === "string");
    if (channel && names.length) channel.postMessage({ keys: names });
  }

  // --- Push (dp-live) -----------------------------------------------------

  // The open stream: its URL, the element that asked, and the last frame.
  let stream = null;
  let lastId = "";

  // `posts` is the topic `posts/*`, `posts:42` is `posts/42`. A key that
  // is no topic (a `/` in the name, a row named `*`) is not followed.
  function topic(key) {
    const at = key.indexOf(":");
    const name = at < 0 ? key : key.slice(0, at);
    const id = at < 0 ? "*" : key.slice(at + 1);
    if (!name || !id || name.includes("/") || (at >= 0 && id === "*")) return null;
    return `${name}/${id}`;
  }

  function liveKeys(root) {
    const found = Array.from(root.querySelectorAll("[dp-key]"));
    if (root.matches("[dp-key]")) found.unshift(root);
    return found.flatMap((region) => options(region).keys);
  }

  // The topics, each once, and no row of a collection the page follows
  // whole: the wildcard already brings it.
  function topics(keys) {
    const all = new Set(keys.map(topic).filter(Boolean));
    return Array.from(all)
      .filter((t) => t.endsWith("/*") || !all.has(`${t.slice(0, t.indexOf("/"))}/*`))
      .sort();
  }

  // An event's keys. A collection's event names the row in its data
  // (`id=42`, as the broker's default frame writes it).
  function eventKeys(name, data) {
    const slash = name.indexOf("/");
    if (slash < 0) return [];
    const collection = name.slice(0, slash);
    const id = name.slice(slash + 1);
    if (id !== "*") return [`${collection}:${id}`];
    const row = /^id=(.+)$/m.exec(String(data ?? ""));
    return row ? [collection, `${collection}:${row[1]}`] : [collection];
  }

  // Opens, keeps or closes the stream to match the page.
  function live() {
    const root = doc.querySelector("[dp-live]");
    const base = root?.getAttribute("dp-live");
    const wanted = root && base ? topics(liveKeys(root)) : [];
    let url = null;
    if (wanted.length) {
      try {
        const u = new URL(base, g.location.href);
        u.searchParams.set("topics", wanted.join(","));
        url = u.href;
      } catch {
        url = null;
      }
    }
    if (stream?.url === url) return;
    // A stream that replaces one says which frame it read last, so the
    // server can say `lagged` when one was missed in between.
    const last = stream && lastId ? `&last=${encodeURIComponent(lastId)}` : "";
    stream?.source?.close();
    stream = null;
    lastId = "";
    if (!url) return;
    const asked = url + last;
    let source;
    try {
      source = config.eventSource(asked);
    } catch {
      return;
    }
    const own = { url, source, root };
    stream = own;
    const heard = (event) => {
      if (event.lastEventId) lastId = event.lastEventId;
      arrived(eventKeys(event.type, event.data), "live");
    };
    for (const name of wanted) source.addEventListener(name, heard);
    source.addEventListener("lagged", () => {
      if (stream === own) arrived(liveKeys(own.root), "live");
    });
    // A refused stream (403, 400) closes for good: the browser does not
    // retry it, and `live` opens a new one only for other topics.
  }
  g.addEventListener("online", () => wake("reconnect"));

  // --- One GET per URL ----------------------------------------------------

  function shared(url, init = {}) {
    const method = String(init.method ?? "GET").toUpperCase();
    if (method !== "GET") return config.fetch(url, init);
    const path = String(url);
    const key = `${path}\n${JSON.stringify(init.headers ?? {})}`;
    let flight = flights.get(key);
    if (!flight) {
      const controller = new AbortController();
      const fresh = revalidate.delete(path);
      const request = { ...init, signal: controller.signal };
      if (fresh) request.cache = "no-cache";
      flight = { promise: config.fetch(url, request), controller, users: 0 };
      const own = flight;
      flights.set(key, own);
      const done = () => {
        if (flights.get(key) === own) flights.delete(key);
      };
      own.promise.then(done, done);
    }
    const own = flight;
    own.users += 1;
    const signal = init.signal;
    return new Promise((resolve, reject) => {
      // The shared request stops only when every caller has left it.
      const leave = () => {
        own.users -= 1;
        if (own.users === 0) own.controller.abort(signal.reason);
        reject(signal.reason ?? new DOMException("Aborted", "AbortError"));
      };
      if (signal?.aborted) return leave();
      signal?.addEventListener("abort", leave, { once: true });
      own.promise.then(
        (response) => {
          signal?.removeEventListener("abort", leave);
          resolve(response.clone());
        },
        (error) => {
          signal?.removeEventListener("abort", leave);
          reject(error);
        },
      );
    });
  }

  function start() {
    const swap = g.dpswap;
    if (!swap?.config) return;
    const own = swap.config.fetch;
    // dp-swap's default calls the global fetch; a page that set its own
    // keeps it, under the sharing.
    if (own) config.fetch = own;
    swap.config.fetch = shared;
    track(doc);
    live();
  }

  // dp-swap starts on DOMContentLoaded when the page is still loading.
  if (doc.readyState === "loading") doc.addEventListener("DOMContentLoaded", start, { once: true });
  else start();

  g.dpquery = { config, options, track, invalidate, refetch, live };
})();
