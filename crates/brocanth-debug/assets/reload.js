// Live reload, development only (brocanth-debug, `LiveReload`).
//
// The page carries the boot id of the server that drew it, in `data-boot`.
// /_dev/reload sends the boot id of the server that answers now. When the
// two differ, a new server runs, so the page reloads. The browser
// reconnects by itself while the server restarts.
(function () {
  var script = document.currentScript;
  if (!script || window.brocanthLiveReload) {
    return;
  }
  window.brocanthLiveReload = true;
  var boot = script.getAttribute("data-boot");

  function connect() {
    var events = new EventSource("/_dev/reload");
    events.addEventListener("boot", function (event) {
      if (event.data !== boot) {
        events.close();
        location.reload();
      }
    });
    events.onerror = function () {
      // A browser that gives up on a refused connection closes the
      // source: open a new one. Otherwise the browser retries by itself.
      if (events.readyState === EventSource.CLOSED) {
        setTimeout(connect, 500);
      }
    };
  }

  connect();
})();
