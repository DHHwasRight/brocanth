#!/usr/bin/env bash
# `mise run generated`: builds and tests the generated projects. That is
# each crate test that calls `brocanth_scaffold::testing::build`, and each
# golden shape of the CLI.
#
# Every test runs. A failure is collected, not fatal, so one broken crate
# does not hide the next. The task fails at the end if any test failed.
#
# The builds share one warm target directory, the seed: `target/generated`.
#
# On macOS the tests run on `BROCANTH_GENERATED_JOBS` workers (default: 4).
# Cargo locks a target directory, and two builds in one take turns, so each
# worker has its own. Worker 1 builds in the seed itself. Each other worker
# builds in a copy-on-write clone of the seed (APFS `clonefile`), taken
# before any build starts: a clone takes seconds and no disk until a build
# rewrites a file. The cores are shared out: each worker gets
# CARGO_BUILD_JOBS (default: the core count) divided by the worker count.
#
# The seed stays warm: what did not change stays built, and worker 1 keeps
# what it rebuilt. The clones are deleted at the end, with what they
# rebuilt. Merging them back into the seed is not safe: two target
# directories mixed file by file gave cargo a fingerprint without its
# `.rmeta`. `BROCANTH_SHAPES_KEEP=1` keeps the clones to debug.
#
# Elsewhere (Linux, CI) a clone is a full copy, so the tests run one after
# another in the seed itself, and the golden shapes build on
# `BROCANTH_SHAPES_JOBS` workers (default: 2) inside the test.
set -u
root=$PWD
seed="$root/target/generated"
golden=the_golden_shapes_build_and_pass_their_own_tests
export BROCANTH_BUILD=1
mkdir -p "$seed"

# `crate:test` for each test file that builds a project.
tests=""
for file in $(grep -l 'testing::build' crates/*/tests/*.rs); do
  tests="$tests $(echo "$file" | cut -d/ -f2):$(basename "$file" .rs)"
done

# Prints each failed test and its output, then fails. Takes the failed
# tests and the directory of their logs (empty: the logs went to the
# terminal).
report() {
  [ -z "$1" ] && exit 0
  if [ -n "$2" ]; then
    for item in $1; do
      printf '\n===== %s =====\n' "$item" >&2
      cat "$2/$item.log" >&2
    done
  fi
  echo "generated: these tests failed:" >&2
  for item in $1; do echo "  $item" >&2; done
  exit 1
}

if [ "$(uname)" != Darwin ]; then
  export BROCANTH_BUILD_TARGET="$seed"
  failed=""
  for item in $tests; do
    cargo test -p "${item%%:*}" --test "${item#*:}" || failed="$failed $item"
  done
  cargo test -p brocanth-cli --bin brocanth -- --ignored "$golden" \
    || failed="$failed brocanth-cli:$golden"
  report "$failed" ""
fi

cores=$(sysctl -n hw.ncpu)
workers=${BROCANTH_GENERATED_JOBS:-4}
jobs=$(( ${CARGO_BUILD_JOBS:-$cores} / workers ))
[ "$jobs" -ge 1 ] || jobs=1

# The test binaries first, with every core. One package at a time, as the
# workers ask for them: built together, cargo unifies their features and
# builds other variants. A binary that does not build fails again on its
# worker, which shows the error.
echo "generated: building the test binaries"
for item in $tests; do
  cargo test --no-run -q -p "${item%%:*}" --test "${item#*:}" 2>/dev/null
done
cargo test --no-run -q -p brocanth-cli --bin brocanth 2>/dev/null
shapes=$(env BROCANTH_SHAPES_LIST=1 cargo test -q -p brocanth-cli --bin brocanth \
  -- --ignored --nocapture "$golden" 2>/dev/null | sed -n 's/^shape /shape:/p')
# No list: the CLI test does not build. It runs whole, to show the error.
[ -n "$shapes" ] || shapes="shapes"

# The slowest tests first, by the times of the last run, so a long test
# does not start last while the other workers sit idle. A test with no time
# goes first.
times="$root/target/generated-times"
order=$(for item in $tests $shapes; do
  t=$(awk -v i="$item" '$2 == i { print $1 }' "$times" 2>/dev/null)
  echo "${t:-100000} $item"
done | sort -rn | cut -d' ' -f2)

run="$root/target/generated-run"
rm -rf "$run"
mkdir -p "$run/claims" "$run/logs" "$run/failed"
if [ -z "${BROCANTH_SHAPES_KEEP:-}" ]; then
  trap 'rm -rf "$run"' EXIT
fi
# Every clone is taken before worker 1 writes to the seed.
for w in $(seq 2 "$workers"); do cp -c -R "$seed" "$run/$w" & done
wait
echo "generated: $(echo "$order" | wc -w | tr -d ' ') tests on $workers workers, $jobs build jobs each"

# Runs the tests in order. Each worker takes the next test no other worker
# took: `mkdir` claims it, and fails when the claim exists.
worker() {
  local w=$1 item start rc secs target="$run/$1"
  [ "$w" -eq 1 ] && target=$seed
  for item in $order; do
    mkdir "$run/claims/$item" 2>/dev/null || continue
    start=$(date +%s)
    case $item in
      shapes)
        env BROCANTH_BUILD_TARGET="$target" CARGO_BUILD_JOBS="$jobs" BROCANTH_SHAPES_JOBS=1 \
          cargo test -p brocanth-cli --bin brocanth -- --ignored "$golden" ;;
      shape:*)
        env BROCANTH_BUILD_TARGET="$target" CARGO_BUILD_JOBS="$jobs" \
          BROCANTH_SHAPES="${item#shape:}" BROCANTH_SHAPES_JOBS=1 \
          cargo test -p brocanth-cli --bin brocanth -- --ignored "$golden" ;;
      *)
        env BROCANTH_BUILD_TARGET="$target" CARGO_BUILD_JOBS="$jobs" \
          cargo test -p "${item%%:*}" --test "${item#*:}" ;;
    esac > "$run/logs/$item.log" 2>&1
    rc=$?
    secs=$(( $(date +%s) - start ))
    echo "$secs $item" >> "$run/times"
    if [ "$rc" -eq 0 ]; then
      printf 'ok    %4ss  %s\n' "$secs" "$item"
    else
      printf 'FAIL  %4ss  %s\n' "$secs" "$item"
      touch "$run/failed/$item"
    fi
  done
}
for w in $(seq 1 "$workers"); do worker "$w" & done
wait

# This run's times, and the older ones of the tests it did not run.
touch "$times"
awk 'NR == FNR { seen[$2] = 1; print; next } !($2 in seen)' "$run/times" "$times" > "$times.new"
mv "$times.new" "$times"

report "$(ls "$run/failed")" "$run/logs"
