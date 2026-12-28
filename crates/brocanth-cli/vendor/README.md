# Vendored, not fetched

`dpswap.min.js` is a build artefact of <https://github.com/brocanth/htmx>,
copied here at commit `ccfb024` (release 0.2.0, branch
`feat/tanstack-bundle` from `main` at `a95d3e3`) and embedded in the
`brocanth` binary with `include_str!`. 0.2.0 is the release
`docs/tanstack.md` phase 2 asked for: a `dp-get` on a form sends its
fields, a cancelable `dp:oobSwap`, the last request to a target wins, and
a prefetched page has an age (`prefetchTtl`). Built from `main`, it also
carries what `main` held beside the build vendored before (`54049d1`):
`partialDir`, `base`, `<meta name="dp-config">`, and a core bundle without
islands.

Vendored rather than fetched, for the reason the rest of this tool is built
the way it is: `brocanth create --with rsx,rsx-htmx` has to work on a machine with
no network and no node, and a scaffold that sometimes produces a project
missing a file is worse than one that is a few kilobytes larger.

To update it: build `dist/dpswap.min.js` in that checkout, copy it here, and
change the commit above. Nothing reads the commit — it is for whoever asks
which version this is.
