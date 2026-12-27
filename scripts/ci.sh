#!/usr/bin/env bash
# `mise run ci` and `mise run ci-full`: every gate a merge needs, on the
# laptop. A merge is gated here; GitHub Actions runs the same tasks again
# on each push, after the fact.
#
#   scripts/ci.sh              fmt, lint, test, scaffold, database
#   scripts/ci.sh --full       the same, then generated, embedded and, on a
#                              Mac, linux (the tests in a Linux container)
#   scripts/ci.sh --fail-fast  stop at the first gate that fails
#
# Each gate is a mise task (mise.toml), the one the CI job of the same
# name runs. The gates run one after another: they share the cores and
# the target directory. At the end a table gives each gate, its result and
# its time; the exit code is 1 when one gate failed.
set -uo pipefail

cd "$(dirname "$0")/.." || exit 2

gates=(fmt lint test scaffold database)
fail_fast=0
for arg in "$@"; do
  case "$arg" in
    --full)
      gates+=(generated embedded)
      # On Linux the test gate already ran on Linux.
      [ "$(uname)" = Darwin ] && gates+=(linux)
      ;;
    --fail-fast) fail_fast=1 ;;
    *)
      echo "ci: unknown option $arg" >&2
      echo "help: use --full, --fail-fast or neither" >&2
      exit 2
      ;;
  esac
done

# nextest's CI profile: every test runs, a hung test stops.
export NEXTEST_PROFILE=ci

results=()
failed=0
for gate in "${gates[@]}"; do
  echo "==> ci: $gate" >&2
  start=$(date +%s)
  if mise run "$gate"; then
    result=ok
  else
    result=FAILED
    failed=1
  fi
  results+=("$gate $result $(($(date +%s) - start))")
  [ "$failed" = 1 ] && [ "$fail_fast" = 1 ] && break
done
for gate in "${gates[@]:${#results[@]}}"; do
  results+=("$gate skipped 0")
done

echo
printf '%-10s %-7s %8s\n' gate result time
for row in "${results[@]}"; do
  read -r gate result secs <<<"$row"
  printf '%-10s %-7s %5dm%02ds\n' "$gate" "$result" $((secs / 60)) $((secs % 60))
done
exit "$failed"
