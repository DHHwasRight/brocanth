#!/usr/bin/env bash
# `mise run bless-shared [-- --commit]`: writes again the outputs that
# follow from the whole module registry, on the checkout it runs in.
#
# These files change when any module changes or joins the registry, so
# two module branches that bless them conflict. The module gate
# (scripts/gate.sh) does not check them. The integration suite
# (scripts/integration.sh) runs this script first, on main, and the
# watcher (scripts/integrate-watch.sh) offers the result as a follow-up
# commit on main.
#
# The command is the CLI's bless:
#
#   BROCANTH_BLESS=1 cargo test -p brocanth-cli --bin brocanth -- generator_writes docs_check
#
# It writes:
#
#   crates/brocanth-cli/tests/golden/*      the CLI goldens; `everything.txt`
#                                           holds every module, and each
#                                           golden's `**Absent:**` line, digest
#                                           and Cargo.toml receipt list the
#                                           modules it lacks
#   crates/brocanth-cli/tests/upgrade/*     the `brocanth upgrade` goldens
#   crates/brocanth-cli/tests/revisions.toml
#                                           the revision and fingerprint of the
#                                           core and of the CLI's own modules
#   docs/modules/*.md                       the generated rows and table of each
#                                           module page (docs_check)
#
# A bless does not hide a real fault: a module whose output changed at the
# same revision, or a module with no page in docs/modules/, still fails,
# and then this script fails.
#
# Not here, because no test writes them: the tables of
# docs/module-catalog.md and docs/module-candidates.md. They are prose;
# resolve a conflict there by hand.
#
# With --commit, the changed files are committed on HEAD as
# "test: bless the shared outputs after <sha>", by explicit path. The
# script never pushes.
set -uo pipefail

cd "${BROCANTH_ROOT:-$(dirname "$0")/..}" || exit 2

commit=0
for arg in "$@"; do
  case "$arg" in
    --commit) commit=1 ;;
    *)
      echo "bless-shared: unknown option $arg" >&2
      echo "help: use --commit or nothing" >&2
      exit 2
      ;;
  esac
done

paths=(crates/brocanth-cli/tests/golden crates/brocanth-cli/tests/upgrade
  crates/brocanth-cli/tests/revisions.toml docs/modules)

if [ "$commit" = 1 ] && [ -n "$(git status --porcelain -- "${paths[@]}")" ]; then
  echo "bless-shared: the shared outputs have changes that are not committed" >&2
  echo "help: commit or discard them first; --commit commits only what the bless writes" >&2
  exit 2
fi

BROCANTH_BLESS=1 cargo test -p brocanth-cli --bin brocanth --locked -- generator_writes docs_check
rc=$?

changed=$(git status --porcelain -- "${paths[@]}")
if [ -z "$changed" ]; then
  echo "bless-shared: the shared outputs are current"
  exit "$rc"
fi
echo "bless-shared: the bless changed these files:"
git status --short -- "${paths[@]}" | sed 's/^/  /'
git --no-pager diff --stat -- "${paths[@]}" | tail -1
if [ "$rc" -ne 0 ]; then
  echo "bless-shared: the bless failed; nothing is committed" >&2
  echo "help: read the test output above; a fingerprint that changed at the same revision needs a bump in its module" >&2
  exit "$rc"
fi
if [ "$commit" = 1 ]; then
  head=$(git rev-parse --short HEAD)
  git add -- "${paths[@]}" &&
    git commit -q -m "test: bless the shared outputs after $head" \
      -m "scripts/bless-shared.sh wrote again the CLI goldens, the upgrade goldens, the CLI's revisions.toml and the generated tables of docs/modules/ (docs/tooling.md, \"Two suites\")." -- "${paths[@]}" ||
    exit 1
  echo "bless-shared: committed $(git rev-parse --short HEAD) on $head"
fi
exit 0
