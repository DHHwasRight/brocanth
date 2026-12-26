# brocanth-debug

A panel at the bottom of each HTML page, in development only:

- the request: verb, path, status, and the time from the first request
  hook to the response hooks;
- the SQL statements the ORM issued for it, grouped by shape with a count,
  so an N+1 shows as one shape issued many times (feature `model`);
- the hooks in each chain, in the order they run, and the hooks the
  module files turned off;
- the settings in effect, every layer, with secrets masked.

And live reload: each open page reloads after the server restarts.
`/_dev/reload` sends the process's boot id over server-sent events, and
`/_dev/reload.js`, loaded by each HTML page, reloads the page when the id
changes. Only when the environment is `development`
(`ReloadConfig::environment`), the rule the mail preview follows.

In a release build (`debug_assertions` off) the plugin installs no hook and
registers no probe: the panel cannot appear. `brocanth check --deploy`
refuses the module as well.

A generated project gets them with `brocanth add debug debug-toolbar
debug-reload` (`docs/modules/debug-toolbar.md`, `docs/modules/debug-reload.md`).
