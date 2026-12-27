#!/usr/bin/env bash
# `mise run clean-stale [-- --dry-run] [<profile dir>...]`: deletes the
# build units that no cargo run used since the last call, then marks every
# unit again. The default profile dirs are `target/debug` and the seed of
# the generated projects, `target/generated/debug`.
#
# Cargo never deletes a unit. A new feature set, a new Cargo.lock or a
# new toolchain gives a unit a new hash, and the old copy stays. On
# 2026-12-27, 7 of the 19 GB of `target/debug/deps` were second copies of
# one crate.
#
# How it knows what was used: cargo reads the fingerprint files of each
# unit it considers (`.fingerprint/<unit>-<hash>/`), fresh or not. On
# APFS, a read sets the access time only when it is older than the
# modification time. So this script sets the access time of every
# fingerprint file to 2000-01-01 (the mark). A unit that cargo looks at
# afterwards gets the time of that read; a unit nobody looked at keeps
# 2000-01-01. The next call deletes the units that kept it and whose
# fingerprint was not written since the mark either: the
# fingerprint, `build/<unit>-<hash>`, and every `deps/` and `examples/`
# file of that hash. A unit made after the mark is new, so it stays.
#
# The window is the time between two calls. Run it after `mise run ci`
# (the gate touches what the gate needs), or once a day. The first call
# only marks. `scripts/generated.sh` copies the access times of its
# worker clones back into the seed, so a unit that only a clone used
# stays too.
#
# It also deletes the entries of `target/tmp` (CARGO_TARGET_TMPDIR) that
# were not modified since the mark: data that tests left behind.
#
# Do not run it while cargo builds in the same target directory.
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
dry=0
dirs=()
for arg in "$@"; do
  case $arg in
    --dry-run) dry=1 ;;
    -h | --help) sed -n '2,30p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    -*) echo "clean-stale: unknown option $arg" >&2
        echo "  help: the options are --dry-run and --help" >&2; exit 2 ;;
    *) dirs+=("$arg") ;;
  esac
done
[ ${#dirs[@]} -gt 0 ] || dirs=("$root/target/debug" "$root/target/generated/debug")

# The mark, and the first day after it: a used file has an access time
# after that day.
mark=200001010000
after=2000-01-02

kib() { du -sk "$1" 2>/dev/null | awk '{ print $1 }'; }
gb() { awk -v k="$1" 'BEGIN { printf "%.1f GB", k / 1048576 }'; }

for dir in "${dirs[@]}"; do
  [ -d "$dir/.fingerprint" ] || continue
  stamp="$dir/.clean-stale-mark"
  before=$(kib "$dir")
  if [ ! -f "$stamp" ]; then
    echo "clean-stale: $dir: $(gb "$before"), no mark yet: marking only"
  else
    used=$(mktemp)
    # Read since the mark, or written since it: cargo rewrites the
    # fingerprint of a unit it rebuilds, and a write leaves the access
    # time alone.
    find "$dir/.fingerprint" -mindepth 2 -type f \( -newerat "$after" -o -newer "$stamp" \) \
      | sed -E 's#^.*/\.fingerprint/([^/]+)/.*$#\1#' | sort -u > "$used"
    stale=$(mktemp)
    ls "$dir/.fingerprint" | sort | comm -23 - "$used" > "$stale"
    units=$(wc -l < "$stale" | tr -d ' ')
    if [ "$dry" -eq 1 ]; then
      sed 's/^/  stale: /' "$stale"
    else
      # One pass over each directory: a file belongs to a unit when its
      # name holds the unit's hash, `<name>-<hash>` or `<name>-<hash>.<ext>`.
      for sub in .fingerprint build deps examples; do
        [ -d "$dir/$sub" ] || continue
        ls "$dir/$sub" | awk -v d="$dir/$sub/" '
          NR == FNR { n = split($0, p, "-"); stale[p[n]] = 1; next }
          match($0, /-[0-9a-f]{16}(\.|$)/) {
            h = substr($0, RSTART + 1, 16)
            if (h in stale) print d $0
          }' "$stale" - | tr '\n' '\0' | xargs -0 rm -rf
      done
    fi
    rm -f "$used" "$stale"
    tmp="$(dirname "$dir")/tmp"
    if [ "$dry" -eq 0 ] && [ -d "$tmp" ]; then
      find "$tmp" -mindepth 1 -maxdepth 1 ! -newer "$stamp" -exec rm -rf {} +
    fi
    if [ "$dry" -eq 1 ]; then
      echo "clean-stale: $dir: $units units unused since $(date -r "$stamp" '+%F %R') (dry run, nothing deleted)"
      continue
    fi
    echo "clean-stale: $dir: $units units unused since $(date -r "$stamp" '+%F %R'): $(gb "$before") -> $(gb "$(kib "$dir")")"
  fi
  [ "$dry" -eq 1 ] && continue
  find "$dir/.fingerprint" -mindepth 2 -type f -exec touch -a -t "$mark" {} +
  touch "$stamp"
done
